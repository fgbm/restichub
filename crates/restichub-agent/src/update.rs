use std::{fs, path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use prost::Message as _;
use restichub_common::{BUILD_VERSION, package::parse};
use restichub_proto::{
    agent::v1::{
        AgentMessage, AgentUpdateOutcome as Outcome, AgentUpdateRequest, AgentUpdateResult,
        SignedAgentUpdate, agent_message,
    },
    signing::{AGENT_UPDATE_CONTEXT, KeyRing},
};
use sha2::{Digest as _, Sha256};
use time::OffsetDateTime;
use tokio::sync::mpsc;

use crate::{
    identity::StoredIdentity,
    jobs::Jobs,
    paths,
    restic_control_plane::ControlPlane,
    service::{HostService, ServiceManager},
};

mod helper;
pub(crate) use helper::{install, uninstall};

pub(crate) const PENDING: &str = "agent-update.pending";
pub(crate) const LAST: &str = "last-agent-update.bin";
pub(crate) const RESULT: &str = "agent-update-result.bin";

fn release_key() -> Result<VerifyingKey> {
    let encoded = option_env!("RESTICHUB_UPDATE_PUBLIC_KEY").context("no agent update key")?;
    let bytes = STANDARD.decode(encoded)?;
    Ok(VerifyingKey::from_bytes(bytes.as_slice().try_into()?)?)
}

pub(crate) fn available() -> bool {
    release_key().is_ok()
        && helper::executable().is_file()
        && !crate::program_repair::manual_start().unwrap_or(true)
}

pub(crate) fn pending() -> bool {
    paths::config_dir()
        .join(PENDING)
        .try_exists()
        .unwrap_or(true)
}

fn verify(
    signed: &SignedAgentUpdate,
    ring: &KeyRing,
    agent: &str,
    tenant: &str,
    now: i64,
) -> Result<AgentUpdateRequest> {
    let key = ring
        .get(&signed.signer_key_id)
        .context("unknown update request key")?;
    let input = [AGENT_UPDATE_CONTEXT, &signed.request].concat();
    key.verify_strict(&input, &Signature::from_slice(&signed.signature)?)?;
    let request = AgentUpdateRequest::decode(signed.request.as_slice())?;
    ensure!(
        request.agent_id == agent
            && request.tenant_id == tenant
            && !agent.is_empty()
            && !tenant.is_empty(),
        "wrong update address"
    );
    ensure!(
        (now - 120_000..=now + 30_000).contains(&request.issued_at_ms),
        "invalid update time"
    );
    ensure!(
        request.version.len() <= 128 && request.request_id.len() == 36,
        "invalid update request"
    );
    Ok(request)
}

fn now_ms() -> i64 {
    let now = OffsetDateTime::now_utc();
    now.unix_timestamp() * 1000 + i64::from(now.millisecond())
}

fn reserve(dir: &Path, request: &AgentUpdateRequest) -> Result<()> {
    let path = dir.join(LAST);
    if path.try_exists()? {
        let last = AgentUpdateRequest::decode(fs::read(&path)?.as_slice())?;
        ensure!(
            last.issued_at_ms < request.issued_at_ms && last.request_id != request.request_id,
            "replayed agent update"
        );
    }
    paths::replace_file(&path, &request.encode_to_vec())
}

pub(crate) async fn accept(
    dir: &Path,
    identity: &StoredIdentity,
    ring: &KeyRing,
    signed: &SignedAgentUpdate,
    jobs: &Jobs,
    tx: &mpsc::Sender<AgentMessage>,
) -> Result<()> {
    let request = verify(
        signed,
        ring,
        &identity.agent_id,
        &identity.tenant_id,
        now_ms(),
    )?;
    reserve(dir, &request)?;
    let outcome = if jobs.has_running_job() || pending() {
        Outcome::Busy
    } else {
        match start(dir, signed, &request) {
            Ok(()) => return Ok(()),
            Err(error) => {
                tracing::warn!(%error,"cannot start the agent update");
                Outcome::Failed
            }
        }
    };
    let result = AgentUpdateResult {
        request_id: request.request_id,
        outcome: outcome as i32,
    };
    send(tx, result).await
}

fn start(dir: &Path, signed: &SignedAgentUpdate, request: &AgentUpdateRequest) -> Result<()> {
    ensure!(
        dir == paths::config_dir() && available(),
        "agent updates are unavailable"
    );
    newer(&request.version, BUILD_VERSION)?;
    // The helper refuses such a directory too, but then the request blocks the jobs (AC-AG-16).
    paths::check_identity_dir(dir)?;
    let path = dir.join(PENDING);
    paths::replace_file(&path, &signed.encode_to_vec())?;
    if let Err(error) = helper::start() {
        fs::remove_file(path)?;
        return Err(error);
    }
    Ok(())
}

fn newer(target: &str, current: &str) -> Result<()> {
    ensure!(
        parse(target).context("invalid target version")?
            > parse(current).context("invalid installed version")?,
        "the update needs a newer release"
    );
    Ok(())
}

async fn send(tx: &mpsc::Sender<AgentMessage>, result: AgentUpdateResult) -> Result<()> {
    tx.send(AgentMessage {
        payload: Some(agent_message::Payload::UpdateResult(result)),
    })
    .await
    .context("cannot send the update result")
}

pub(crate) async fn report(dir: &Path, tx: &mpsc::Sender<AgentMessage>, last: &mut Option<String>) {
    if let Ok(bytes) = fs::read(dir.join(RESULT))
        && let Ok(result) = AgentUpdateResult::decode(bytes.as_slice())
        && last.as_ref() != Some(&result.request_id)
    {
        let id = result.request_id.clone();
        if send(tx, result).await.is_ok() {
            *last = Some(id);
        }
    }
}

fn artifact() -> String {
    format!(
        "agent-update-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

fn check_image(key: &VerifyingKey, version: &str, image: &[u8], signature: &[u8]) -> Result<()> {
    let digest = crate::restic_release::hex(&Sha256::digest(image));
    let manifest = format!("restichub-update-v1\n{version}\n{}\n{digest}\n", artifact());
    key.verify_strict(manifest.as_bytes(), &Signature::from_slice(signature)?)?;
    Ok(())
}

async fn download(identity: &StoredIdentity, version: &str) -> Result<Vec<u8>> {
    let client = ControlPlane::for_identity(identity)?;
    let name = artifact();
    let signature = client.download(&format!("{name}.sig"), 64).await?;
    let image = client.download(&name, 64 * 1024 * 1024).await?;
    check_image(&release_key()?, version, &image, &signature)?;
    Ok(image)
}

pub fn apply() -> Result<()> {
    let dir = paths::config_dir();
    let pending = dir.join(PENDING);
    if !pending.try_exists()? {
        return Ok(());
    }
    let root = helper::directory();
    let lock = fs::File::create(root.join("apply.lock"))?;
    lock.try_lock()?;
    // An unsafe directory can lead the removal below to another file, so the request stays then.
    paths::check_identity_dir(&dir)?;
    let previous = root.join("previous.bin");
    let applied = apply_request(&dir, &pending, &previous);
    if applied.is_err() {
        drop_unstarted(&pending, &previous)?;
    }
    applied
}

/// The agent refuses every job while the request exists, so a request that changed no file must
/// not stay (AC-AG-16). With a previous image, the next start of the helper restores the agent.
fn drop_unstarted(pending: &Path, previous: &Path) -> Result<()> {
    if !previous.try_exists()? && pending.try_exists()? {
        fs::remove_file(pending)?;
    }
    Ok(())
}

fn apply_request(dir: &Path, pending: &Path, previous: &Path) -> Result<()> {
    let signed = SignedAgentUpdate::decode(fs::read(pending)?.as_slice())?;
    let request = AgentUpdateRequest::decode(signed.request.as_slice())?;
    let outcome = transaction(
        previous,
        &paths::agent_exe(),
        &HostService,
        || prepare(dir, &signed),
        || {
            ensure!(
                version(&paths::agent_exe())? == request.version,
                "unexpected agent version"
            );
            Ok(())
        },
        dir,
        Duration::from_secs(300),
    )?;
    let result = AgentUpdateResult {
        request_id: request.request_id,
        outcome: outcome as i32,
    };
    paths::replace_file(&dir.join(RESULT), &result.encode_to_vec())?;
    fs::remove_file(pending)?;
    paths::sync_dir(dir)
}

fn prepare(dir: &Path, signed: &SignedAgentUpdate) -> Result<Vec<u8>> {
    let identity = StoredIdentity::load(dir)?;
    let keys = crate::keys::KeyState::load(&identity, dir)?;
    let request = verify(
        signed,
        keys.ring(),
        &identity.agent_id,
        &identity.tenant_id,
        now_ms(),
    )?;
    ensure!(
        !crate::program_repair::manual_start()?,
        "the host needs a restart"
    );
    let exe = paths::agent_exe();
    crate::service::check_install_location(&crate::restic_store::Layout::host().binary_path())?;
    let image = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(600),
                download(&identity, &request.version),
            )
            .await?
        })?;
    let current = version(&exe)?;
    newer(&request.version, &current)?;
    Ok(image)
}

fn transaction(
    previous: &Path,
    exe: &Path,
    service: &dyn ServiceManager,
    prepare: impl FnOnce() -> Result<Vec<u8>>,
    check: impl FnOnce() -> Result<()>,
    dir: &Path,
    timeout: Duration,
) -> Result<Outcome> {
    let swap = |image: &[u8]| -> Result<()> {
        service.stop()?;
        crate::self_install::write_file(image, exe)?;
        paths::sync_dir(exe.parent().context("missing program directory")?)
    };
    let install = || -> Result<()> {
        let image = prepare()?;
        paths::replace_file(previous, &fs::read(exe)?)?;
        swap(&image)?;
        check()?;
        let since = OffsetDateTime::now_utc();
        service.restart()?;
        ensure!(
            matches!(
                crate::connection::wait_for_connection(dir, since, timeout, Duration::from_secs(1)),
                crate::connection::Wait::Connected(_)
            ),
            "the new agent did not connect"
        );
        Ok(())
    };
    let rollback = || -> Result<Outcome> {
        swap(&fs::read(previous)?)?;
        service.restart()?;
        Ok(Outcome::RolledBack)
    };
    // A previous image on disk means that a restart interrupted the transaction (ADR-0059).
    let outcome = if previous.try_exists()? {
        rollback()?
    } else {
        match install() {
            Ok(()) => Outcome::Installed,
            Err(error) => {
                eprintln!("agent update failed: {error:#}");
                if !previous.try_exists()? {
                    return Ok(Outcome::Failed);
                }
                rollback()?
            }
        }
    };
    fs::remove_file(previous)?;
    paths::sync_dir(previous.parent().context("missing update directory")?)?;
    Ok(outcome)
}

fn version(exe: &Path) -> Result<String> {
    let output = std::process::Command::new(exe).arg("--version").output()?;
    ensure!(output.status.success(), "cannot read the agent version");
    let line = std::str::from_utf8(&output.stdout)?;
    Ok(line
        .strip_prefix("restichub-agent ")
        .and_then(|v| v.split_whitespace().next())
        .context("invalid agent version")?
        .to_owned())
}

#[cfg(test)]
mod tests;

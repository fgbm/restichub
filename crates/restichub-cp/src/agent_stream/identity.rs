//! Who is on the other side of a stream: the client certificate against the registry row (ADR-0026).

use std::net::SocketAddr;
use std::sync::Arc;

use restichub_db::agents as agent_repo;
use restichub_db::audit::{self, Actor, AuditAction, AuditEvent};
use restichub_db::{AgentId, AgentStatus, Database, TenantId};
use rustls_pki_types::CertificateDer;
use tonic::Status;
use uuid::Uuid;
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

use crate::rotation::PresentedCertificate;

const SAN_PREFIX: &str = "restichub://tenant/";

const SAN_MIDDLE: &str = "/agent/";

/// The connection information of one stream: the socket peer and the client certificate chain.
///
/// The listener builds it from the TLS session and inserts it as a request extension, so the handler
/// reads the peer address and the certificates without tonic's own TLS path.
#[derive(Debug, Clone)]
pub struct PeerInfo {
    pub remote: Option<SocketAddr>,
    pub certs: Option<Arc<Vec<CertificateDer<'static>>>>,
}

/// The identity of a connected agent, taken from the client certificate.
#[derive(Debug, Clone)]
pub(super) struct PeerIdentity {
    pub(super) tenant: TenantId,
    pub(super) agent: AgentId,
    /// The certificate serial without a leading zero, as the registry guard compares it.
    pub(super) serial: Vec<u8>,
    /// The certificate of the TLS handshake of this stream. A confirmed rotation
    /// replaces it, so the open stream can rotate again.
    pub(super) presented: PresentedCertificate,
    /// The certificate of the last rotation that waits for its confirmation.
    pub(super) issued: Option<PresentedCertificate>,
}

impl PeerIdentity {
    pub(super) fn serial_hex(&self) -> String {
        hex(&self.serial)
    }
}

/// Parses the SAN URI and the serial of the client certificate (ADR-0026, section Identity).
///
/// The chain already validated against the installation root CA during the TLS handshake.
pub(super) fn peer_identity(der: &[u8]) -> Result<PeerIdentity, Status> {
    let (_, cert) = X509Certificate::from_der(der)
        .map_err(|_| Status::unauthenticated("the client certificate is not valid"))?;
    let san = cert
        .subject_alternative_name()
        .ok()
        .flatten()
        .ok_or_else(|| {
            Status::unauthenticated("the client certificate holds no subject alternative name")
        })?;
    let uri = san
        .value
        .general_names
        .iter()
        .find_map(|name| match name {
            GeneralName::URI(uri) => Some(*uri),
            _ => None,
        })
        .ok_or_else(|| Status::unauthenticated("the client certificate holds no identity URI"))?;
    let (tenant, agent) = parse_identity_uri(uri)
        .ok_or_else(|| Status::unauthenticated("the identity URI is not valid"))?;
    let serial = normalise_serial(cert.raw_serial()).to_vec();
    let presented = PresentedCertificate {
        serial: serial.clone(),
        public_key: cert.public_key().subject_public_key.data.to_vec(),
        not_before: cert.validity().not_before.to_datetime(),
        not_after: cert.validity().not_after.to_datetime(),
    };
    Ok(PeerIdentity {
        tenant,
        agent,
        serial,
        presented,
        issued: None,
    })
}

/// Parses `restichub://tenant/<tenant>/agent/<agent>` (ADR-0026).
fn parse_identity_uri(uri: &str) -> Option<(TenantId, AgentId)> {
    let rest = uri.strip_prefix(SAN_PREFIX)?;
    let (tenant, agent) = rest.split_once(SAN_MIDDLE)?;
    let tenant = Uuid::parse_str(tenant).ok()?;
    let agent = Uuid::parse_str(agent).ok()?;
    Some((TenantId::from_uuid(tenant), AgentId::from_uuid(agent)))
}

/// Checks the registry row of an agent at every stream open (ADR-0026, section Revocation).
///
/// The row must exist in the tenant of the identity URI, be active, list the certificate serial and
/// not be expired. An unknown or revoked agent is refused. A certificate that a rotation issued
/// and the agent did not confirm yet is accepted too: the agent proves with it that it stored the
/// new key, so the check makes it the enrolled one and the old serial is refused from then on
/// (FR-ID-03).
pub(super) async fn check_registry(
    db: &Database,
    identity: &PeerIdentity,
    now: time::OffsetDateTime,
) -> Result<(), Status> {
    let unavailable = |error: restichub_db::DbError| {
        tracing::warn!(
            tenant = %identity.tenant,
            agent = %identity.agent,
            cause = ?error,
            "the agent registry is not available"
        );
        Status::unavailable("the agent registry is not available")
    };
    let mut tx = db
        .begin_tenant(identity.tenant)
        .await
        .map_err(unavailable)?;
    let agent = agent_repo::get_for_update(&mut tx, identity.agent)
        .await
        .map_err(unavailable)?;
    let Some(agent) = agent else {
        return Err(Status::permission_denied("the agent is not enrolled"));
    };
    if agent.status != AgentStatus::Active {
        return Err(Status::permission_denied("the agent is revoked"));
    }
    if normalise_serial(&agent.certificate_serial) == identity.serial.as_slice() {
        if agent.certificate_expires_at <= now {
            return Err(Status::permission_denied(
                "the agent certificate is expired",
            ));
        }
    } else {
        let pending = agent
            .pending_certificate_serial
            .as_deref()
            .is_some_and(|serial| normalise_serial(serial) == identity.serial.as_slice());
        let promoted = pending
            && agent_repo::promote_pending_certificate(
                &mut tx,
                identity.agent,
                &identity.serial,
                now,
            )
            .await
            .map_err(unavailable)?;
        if !promoted {
            if report_superseded_use(&mut tx, identity, &agent, now).await {
                let _ = tx.commit().await;
            }
            return Err(Status::permission_denied(
                "the certificate serial is not the enrolled one",
            ));
        }
    }
    tx.commit().await.map_err(unavailable)?;
    Ok(())
}

/// How long one superseded-certificate event silences the next one for the same agent.
const SUPERSEDED_EVENT_QUIET: time::Duration = time::Duration::hours(1);

/// Records a connection that presented the serial the last rotation replaced (T17).
///
/// The honest agent drops the old certificate after the confirmation, so this connection means a
/// copy of the old key or an agent that lost its new identity. The refusal stays; the audit event
/// and the Hosts mark tell the operator. `true` when the transaction holds a change to commit.
async fn report_superseded_use(
    tx: &mut restichub_db::TenantTx<'_>,
    identity: &PeerIdentity,
    agent: &agent_repo::Agent,
    now: time::OffsetDateTime,
) -> bool {
    let marked = agent_repo::mark_superseded_certificate_used(
        tx,
        identity.agent,
        &identity.serial,
        now,
        now - SUPERSEDED_EVENT_QUIET,
    )
    .await;
    if !matches!(marked, Ok(true)) {
        return false;
    }
    let mut event = AuditEvent::new(AuditAction::AgentSupersededCertificateUsed, "agent");
    event.actor = Actor::Agent(identity.agent.as_uuid());
    event.object_id = Some(identity.agent.as_uuid());
    event.diff = Some(audit::diff(
        None,
        Some(&serde_json::json!({
            "presented_certificate_serial": identity.serial_hex(),
            "enrolled_certificate_serial": hex(&agent.certificate_serial),
        })),
        &[],
    ));
    if let Err(error) = audit::insert(tx, &event).await {
        tracing::warn!(agent = %identity.agent, cause = ?error, "cannot write the superseded certificate event");
        return false;
    }
    tracing::warn!(agent = %identity.agent, "a superseded agent certificate was presented");
    true
}

/// Writes the first `last_seen_at` under the registry guard.
///
/// The single statement re-checks the status, the serial and the expiry. Only a row that the guard
/// refuses answers `permission_denied`, which the agent takes as a revoked identity (FR-ID-04). A
/// database error answers `unavailable`, which the agent retries with backoff.
pub(super) async fn touch_connected(
    db: &Database,
    identity: &PeerIdentity,
    now: time::OffsetDateTime,
) -> Result<(), Status> {
    let touched = touch_last_seen(
        db,
        identity.tenant,
        identity.agent,
        &identity.serial_hex(),
        now,
    )
    .await;
    touch_status(identity.tenant, identity.agent, touched)
}

fn touch_status(
    tenant: TenantId,
    agent: AgentId,
    touched: Result<bool, restichub_db::DbError>,
) -> Result<(), Status> {
    match touched {
        Ok(true) => Ok(()),
        Ok(false) => Err(Status::permission_denied("the agent is revoked or expired")),
        Err(error) => {
            tracing::warn!(%tenant, %agent, cause = ?error, "the agent registry is not available");
            Err(Status::unavailable("the agent registry is not available"))
        }
    }
}

async fn touch_last_seen(
    db: &Database,
    tenant: TenantId,
    agent: AgentId,
    serial_hex: &str,
    now: time::OffsetDateTime,
) -> Result<bool, restichub_db::DbError> {
    let mut tx = db.begin_tenant(tenant).await?;
    let touched = agent_repo::touch_last_seen_guarded(&mut tx, agent, serial_hex, now).await?;
    if touched {
        tx.commit().await?;
    }
    Ok(touched)
}

/// Removes the leading zero bytes of a DER integer, so the stored serial and the certificate serial
/// compare equal.
pub(super) fn normalise_serial(serial: &[u8]) -> &[u8] {
    let start = serial
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(serial.len());
    &serial[start..]
}

/// Lower-case hexadecimal, as the registry guard compares the serial.
pub(super) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{
        PeerIdentity, check_registry, hex, normalise_serial, parse_identity_uri, touch_last_seen,
        touch_status,
    };
    use restichub_db::{AgentId, Database, DatabaseConfig, TenantId};
    use uuid::Uuid;

    #[tokio::test]
    async fn fr_id_04_a_database_failure_is_not_a_revoke_answer() {
        let config = DatabaseConfig {
            url: "postgres://restichub@127.0.0.1:1/restichub".to_owned(),
            max_connections: 1,
            acquire_timeout: std::time::Duration::from_millis(100),
            statement_timeout: None,
        };
        let db = Database::connect_lazy(&config, None).expect("the lazy pool");

        let (tenant, agent) = (TenantId::new(), AgentId::new());
        let now = time::OffsetDateTime::now_utc();

        let touched = touch_last_seen(&db, tenant, agent, "01", now).await;
        let status = touch_status(tenant, agent, touched).expect_err("the database is down");
        assert_eq!(status.code(), tonic::Code::Unavailable);

        let status = touch_status(tenant, agent, Ok(false)).expect_err("the guard refused");
        assert_eq!(status.code(), tonic::Code::PermissionDenied);
        assert!(touch_status(tenant, agent, Ok(true)).is_ok());

        let now = time::OffsetDateTime::now_utc();
        let identity = PeerIdentity {
            tenant,
            agent,
            serial: vec![1],
            presented: crate::rotation::PresentedCertificate {
                serial: vec![1],
                public_key: Vec::new(),
                not_before: now,
                not_after: now,
            },
            issued: None,
        };
        let status = check_registry(&db, &identity, now)
            .await
            .expect_err("the database is down");
        assert_eq!(status.code(), tonic::Code::Unavailable);
    }

    #[test]
    fn the_identity_uri_binds_the_tenant_and_the_agent() {
        let tenant = Uuid::from_u128(0x0189_1234_5678_9abc_def0_1122_3344_5566);
        let agent = Uuid::from_u128(0x0189_aaaa_bbbb_cccc_dddd_eeee_ffff_0000);
        let uri = format!("restichub://tenant/{tenant}/agent/{agent}");
        let parsed = parse_identity_uri(&uri).expect("the URI must parse");
        assert_eq!(parsed.0.as_uuid(), tenant);
        assert_eq!(parsed.1.as_uuid(), agent);
        assert!(parse_identity_uri("restichub://tenant/not-a-uuid/agent/x").is_none());
    }

    #[test]
    fn a_leading_zero_byte_does_not_change_the_serial() {
        assert_eq!(normalise_serial(&[0, 1, 2, 3]), &[1, 2, 3]);
        assert_eq!(normalise_serial(&[1, 2, 3]), &[1, 2, 3]);
        assert!(normalise_serial(&[]).is_empty());
        assert_eq!(hex(&[0x0a, 0xff]), "0aff");
    }
}

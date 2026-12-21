//! The repository access and the secrets that go out with a job (ADR-0023).

use restichub_db::repositories::Repository;
use restichub_db::{AgentId, BackendKind, JobId, SecretId};
use restichub_proto::agent::v1::{
    LocalCredentials, RepositoryAccess, RestCredentials, S3Credentials,
    repository_access::BackendCredentials,
};
use restichub_secrets::{KekProvider, SecretString};
use uuid::Uuid;

use crate::delivery::{DeliveryError, SecretReader};
use crate::repositories::stored_location;

/// Builds the repository access of the job and records each secret delivery (FR-PR-05, AC-RP-03).
pub(crate) async fn repository_access(
    tx: &mut restichub_db::TenantTx<'_>,
    provider: &dyn KekProvider,
    repository: &Repository,
    agent_id: AgentId,
    job_id: JobId,
) -> Result<RepositoryAccess, DeliveryError> {
    let reader = SecretReader::new(provider);
    let agent = agent_id.as_uuid();
    let job = job_id.as_uuid();
    let repository_uuid = repository.id.as_uuid();
    let password = read_secret(
        tx,
        &reader,
        Some(repository.password_secret_id),
        agent,
        job,
        repository_uuid,
    )
    .await?
    .unwrap_or_default();
    let mut access = RepositoryAccess {
        repository_id: repository.id.to_string(),
        location: stored_location(repository),
        password,
        backend_credentials: None,
    };
    match repository.backend {
        BackendKind::S3 => {
            let access_key = read_secret(
                tx,
                &reader,
                repository.s3_access_key_secret_id,
                agent,
                job,
                repository_uuid,
            )
            .await?
            .unwrap_or_default();
            let secret_key = read_secret(
                tx,
                &reader,
                repository.s3_secret_key_secret_id,
                agent,
                job,
                repository_uuid,
            )
            .await?
            .unwrap_or_default();
            access.backend_credentials = Some(BackendCredentials::S3(S3Credentials {
                access_key_id: access_key,
                secret_access_key: secret_key,
                session_token: String::new(),
                region: repository.s3_region.clone().unwrap_or_default(),
            }));
        }
        BackendKind::Rest => {
            let rest_password = read_secret(
                tx,
                &reader,
                repository.rest_password_secret_id,
                agent,
                job,
                repository_uuid,
            )
            .await?
            .unwrap_or_default();
            access.backend_credentials = Some(BackendCredentials::Rest(RestCredentials {
                username: repository.rest_username.clone().unwrap_or_default(),
                password: rest_password,
            }));
        }
        BackendKind::Local => {
            access.backend_credentials = Some(BackendCredentials::Local(LocalCredentials {}));
        }
    }
    Ok(access)
}

/// The secrets that [`repository_access`] reads for the repository, in the order of the reads.
pub(crate) fn delivered_secrets(repository: &Repository) -> Vec<SecretId> {
    let mut secrets = vec![repository.password_secret_id];
    match repository.backend {
        BackendKind::S3 => {
            secrets.extend(repository.s3_access_key_secret_id);
            secrets.extend(repository.s3_secret_key_secret_id);
        }
        BackendKind::Rest => secrets.extend(repository.rest_password_secret_id),
        BackendKind::Local => {}
    }
    secrets
}

/// Reads one secret value for delivery, or `None` when the repository binds no such secret.
async fn read_secret(
    tx: &mut restichub_db::TenantTx<'_>,
    reader: &SecretReader<'_>,
    secret: Option<SecretId>,
    agent: Uuid,
    job: Uuid,
    repository: Uuid,
) -> Result<Option<String>, DeliveryError> {
    let Some(secret) = secret else {
        return Ok(None);
    };
    let value: SecretString = reader
        .read_for_delivery(tx, secret, agent, job, repository)
        .await?;
    Ok(Some(value.expose_secret().to_owned()))
}

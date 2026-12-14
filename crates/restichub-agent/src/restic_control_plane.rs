//! The restic release that the control plane offers to a host (ADR-0057).
//!
//! The control plane is not trusted with the files: the list of the release must carry the
//! signature of the restic project, and the release must not be older than the one that this build
//! pins (T20).

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use hyper::header;
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::enroll::{Origin, trusted_roots};
use crate::http_get::HttpsClient;
use crate::identity::StoredIdentity;
use crate::openpgp::{self, PublicKey};
use crate::restic_release::{
    MAX_ARCHIVE_BYTES, MAX_SIGNATURE_BYTES, MAX_SUMS_BYTES, Platform, ReleaseFiles, is_older,
    pinned_version,
};

/// How long a command waits for a control plane that serves other downloads (FR-IN-12).
const BUSY_BUDGET: Duration = Duration::from_secs(10 * 60);
const DEFAULT_WAIT: u64 = 10;
const MAX_WAIT: u64 = 60;

pub struct ControlPlane {
    origin: String,
    client: HttpsClient,
    minimum: String,
}

impl ControlPlane {
    /// The address and the trust of the enrollment, for a host that has no identity yet.
    ///
    /// # Errors
    ///
    /// Returns an error when the URL is not valid or no trusted root exists.
    pub fn for_enrollment(url: &str, ca_file: Option<&Path>) -> Result<Self> {
        let client = HttpsClient::direct(
            client_config()
                .with_root_certificates(trusted_roots(ca_file)?)
                .with_no_client_auth(),
        );
        Self::new(url, client, pinned_version())
    }

    /// The agent listener with the pinned root CA and the agent certificate (ADR-0033).
    ///
    /// # Errors
    ///
    /// Returns an error when the identity holds no endpoint or no usable certificate.
    pub fn for_identity(identity: &StoredIdentity) -> Result<Self> {
        let endpoint = identity
            .grpc_endpoint
            .as_deref()
            .context("the identity holds no address of the agent listener")?;
        let (root, issuers) = identity
            .ca_chain_der
            .split_last()
            .context("the identity holds no root CA")?;
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(root.clone()))
            .context("the root CA of the identity is not valid")?;
        let chain = std::iter::once(&identity.certificate_der)
            .chain(issuers)
            .map(|der| CertificateDer::from(der.clone()))
            .collect();
        let key = crate::pem::decode_all(&identity.key_pem)?
            .into_iter()
            .next()
            .context("the identity holds no key")?;
        let tls = client_config()
            .with_root_certificates(roots)
            .with_client_auth_cert(chain, PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)))
            .context("the certificate of the identity is not valid")?;
        Self::new(endpoint, HttpsClient::direct(tls), pinned_version())
    }

    /// `minimum` is the oldest release that the agent accepts.
    ///
    /// # Errors
    ///
    /// Returns an error when the URL is not a valid `https` address of a server.
    pub fn new(url: &str, client: HttpsClient, minimum: &str) -> Result<Self> {
        Ok(Self {
            origin: format!("https://{}", Origin::parse(url)?.authority()),
            client,
            minimum: minimum.to_owned(),
        })
    }

    /// Downloads the release for `platform`. The list is verified before the archive is fetched.
    ///
    /// # Errors
    ///
    /// Returns an error when a download fails, when `key` did not sign the list, or when the
    /// release is older than the minimum.
    pub async fn fetch(&self, platform: Platform, key: &PublicKey) -> Result<ReleaseFiles> {
        self.fetch_release(platform, key)
            .await
            .with_context(|| format!("cannot get restic from the control plane {}", self.origin))
    }

    async fn fetch_release(&self, platform: Platform, key: &PublicKey) -> Result<ReleaseFiles> {
        let signature = self.get("SHA256SUMS.asc", MAX_SIGNATURE_BYTES).await?;
        let sums_signature = String::from_utf8(signature).context("SHA256SUMS.asc is not text")?;
        let sums = self.get("SHA256SUMS", MAX_SUMS_BYTES).await?;
        openpgp::verify_detached(key, &sums, &sums_signature)
            .context("the signature of SHA256SUMS is not valid")?;
        let list = std::str::from_utf8(&sums).context("SHA256SUMS is not text")?;
        let (archive_name, version) = platform.archive_in(list)?;
        if is_older(&version, &self.minimum)? {
            bail!(
                "restic {version} is older than {}, which this agent needs; update the control plane",
                self.minimum
            );
        }
        let archive = self.get(&archive_name, MAX_ARCHIVE_BYTES).await?;
        Ok(ReleaseFiles {
            archive_name,
            archive,
            sums,
            sums_signature,
        })
    }

    async fn get(&self, file: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let url = format!("{}/download/restic/{file}", self.origin);
        self.fetch_file(
            &url,
            file,
            max_bytes,
            "; update the control plane or give --restic-source github",
        )
        .await
    }

    pub(crate) async fn download(&self, file: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let url = format!("{}/download/{file}", self.origin);
        self.fetch_file(&url, file, max_bytes, "").await
    }

    async fn fetch_file(
        &self,
        url: &str,
        file: &str,
        max_bytes: usize,
        hint: &str,
    ) -> Result<Vec<u8>> {
        let deadline = Instant::now() + BUSY_BUDGET;
        loop {
            let response = self
                .client
                .get(url, "application/octet-stream", max_bytes)
                .await
                .with_context(|| format!("cannot download {file}"))?;
            match response.status {
                200 if !response.body.is_empty() => return Ok(response.body),
                // The agent listener of a control plane without the files answers with an empty body.
                200 | 404 => bail!("the control plane does not offer {file}{hint}"),
                429 | 503 if Instant::now() < deadline => {
                    let wait = response
                        .headers
                        .get(header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(DEFAULT_WAIT)
                        .clamp(1, MAX_WAIT);
                    println!(
                        "the control plane is busy; the download of {file} starts again in {wait} s"
                    );
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
                status => bail!("the download of {file} failed with HTTP {status}"),
            }
        }
    }
}

fn client_config() -> rustls::ConfigBuilder<ClientConfig, rustls::WantsVerifier> {
    // A single crypto provider keeps `ClientConfig::builder` deterministic.
    let _ = rustls::crypto::ring::default_provider().install_default();
    ClientConfig::builder()
}

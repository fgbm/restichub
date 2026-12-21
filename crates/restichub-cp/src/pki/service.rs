//! The creation, the load and the rotation of the installation certificate authorities.

use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use restichub_db::ca::{self, NewCaKey};
use restichub_db::{CaRole, Database, PLATFORM_TENANT_ID, TenantTx};
use restichub_secrets::{KekProvider, wrap_ca_key};
use rustls_pki_types::CertificateDer;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::store::{CaStore, IssuedCertificate, IssuedServerCertificate, leaf_not_after};
use super::{
    CaError, ISSUING_CA_LIFETIME, ISSUING_CA_RENEWAL_WINDOW, ISSUING_PATH_LEN, ROOT_CA_LIFETIME,
    ROOT_PATH_LEN, SERVER_CERT_LIFETIME, distinguished_name, key_pair_from_der, random_serial,
};

/// The advisory lock scope that serializes the creation and the rotation of the installation CA.
const CA_LOCK: &str = "restichub.ca_init:";

/// The certificate authority of the installation.
#[derive(Debug, Clone)]
pub struct CaService {
    provider: Arc<dyn KekProvider>,
}

impl CaService {
    pub fn new(provider: Arc<dyn KekProvider>) -> Self {
        Self { provider }
    }

    /// Reads the certificate authorities of the platform tenant.
    ///
    /// Each row is checked (key, role, chain) and the validity comes from the certificates.
    /// `None` when the installation has no CA yet.
    pub async fn load(&self, db: &Database) -> Result<Option<CaStore>, CaError> {
        let mut tx = db.begin_tenant(PLATFORM_TENANT_ID).await?;
        let rows = ca::list(&mut tx).await?;
        tx.commit().await?;
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(CaStore::from_rows(rows, self.provider.as_ref())?))
    }

    /// Creates the CA on the first start and keeps it healthy on every later start.
    ///
    /// An advisory lock serializes two starts, so exactly one start creates the CA. Under the lock
    /// the function refuses an expired root, creates an issuing CA when none exists, and rotates
    /// the issuing CA when less than [`ISSUING_CA_RENEWAL_WINDOW`] remains.
    pub async fn ensure_initialized(&self, db: &Database) -> Result<CaStore, CaError> {
        let mut tx = db.begin_tenant(PLATFORM_TENANT_ID).await?;
        tx.lock(CA_LOCK).await?;
        let rows = ca::list(&mut tx).await?;
        if rows.is_empty() {
            let (root, issuing) = self.generate_installation()?;
            self.insert(&mut tx, &root).await?;
            self.insert(&mut tx, &issuing).await?;
            tx.commit().await?;
        } else {
            let store = CaStore::from_rows(rows, self.provider.as_ref())?;
            let now = OffsetDateTime::now_utc();
            if store.root().not_after <= now {
                return Err(CaError::RootExpired {
                    not_after: store.root().not_after,
                });
            }
            let renew = match store.current_issuing() {
                None => true,
                Some(ca) => ca.not_after - now < ISSUING_CA_RENEWAL_WINDOW,
            };
            if renew {
                let pending = self.new_issuing_ca(&store, now)?;
                self.insert(&mut tx, &pending).await?;
            }
            tx.commit().await?;
        }
        self.load(db).await?.ok_or(CaError::Missing)
    }

    /// Signs a certificate signing request into an agent certificate with the current issuing CA.
    pub fn issue_agent_certificate(
        &self,
        store: &CaStore,
        tenant: Uuid,
        agent: Uuid,
        csr_der: &[u8],
    ) -> Result<IssuedCertificate, CaError> {
        store.issue_agent_certificate(tenant, agent, csr_der)
    }

    /// Issues the control plane server certificate for the agent listener (ADR-0026).
    ///
    /// The subject alternative names come from the configuration; a name is a DNS name or an IP
    /// address. The key usage is `serverAuth`, and the certificate never outlives its issuer.
    pub fn issue_server_certificate(
        &self,
        store: &CaStore,
        sans: &[String],
    ) -> Result<IssuedServerCertificate, CaError> {
        let issuing = store.current_issuing().ok_or(CaError::NoIssuingCa)?;
        let issuer = store.current_issuer().ok_or(CaError::NoIssuingCa)?;

        let now = OffsetDateTime::now_utc();
        let mut params = CertificateParams::new(sans.to_vec()).map_err(CaError::Certificate)?;
        params.distinguished_name = distinguished_name("ResticHub Control Plane");
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        params.serial_number = Some(random_serial()?);
        params.not_before = now;
        params.not_after = leaf_not_after(now, SERVER_CERT_LIFETIME, issuing.not_after);

        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(CaError::Certificate)?;
        let cert = params
            .signed_by(&key, issuer)
            .map_err(CaError::Certificate)?;
        Ok(IssuedServerCertificate {
            cert_der: cert.der().to_vec(),
            chain_der: vec![issuing.cert_der.clone(), store.root.cert_der.clone()],
            key_der: Zeroizing::new(key.serialize_der()),
        })
    }

    /// Signs a new issuing CA with the root and stores it.
    ///
    /// The older issuing CA stays in the store and stays valid until its certificate expires; the
    /// control plane accepts both during the overlap (ADR-0026). Under the lock the function
    /// re-reads the rows: when another start already rotated, it returns that newer CA instead of
    /// creating a second one. The trigger of a rotation is out of scope.
    pub async fn rotate_issuing_ca(
        &self,
        db: &Database,
        store: &CaStore,
    ) -> Result<CaStore, CaError> {
        let mut tx = db.begin_tenant(PLATFORM_TENANT_ID).await?;
        tx.lock(CA_LOCK).await?;
        let fresh = CaStore::from_rows(ca::list(&mut tx).await?, self.provider.as_ref())?;
        let already_rotated = match (fresh.current_issuing(), store.current_issuing()) {
            (Some(fresh_ca), Some(store_ca)) => fresh_ca.id != store_ca.id,
            _ => true,
        };
        if already_rotated {
            tx.commit().await?;
            return Ok(fresh);
        }
        let pending = self.new_issuing_ca(&fresh, OffsetDateTime::now_utc())?;
        self.insert(&mut tx, &pending).await?;
        tx.commit().await?;
        self.load(db).await?.ok_or(CaError::Missing)
    }

    fn generate_installation(&self) -> Result<(PendingCa, PendingCa), CaError> {
        let now = OffsetDateTime::now_utc();
        let root = new_ca(
            CaRole::Root,
            ROOT_CA_COMMON_NAME,
            ROOT_CA_LIFETIME,
            None,
            now,
        )?;
        let root_issuer = root.issuer()?;
        let issuing = new_ca(
            CaRole::Issuing,
            ISSUING_CA_COMMON_NAME,
            ISSUING_CA_LIFETIME,
            Some(&root_issuer),
            now,
        )?;
        Ok((root, issuing))
    }

    fn new_issuing_ca(&self, store: &CaStore, now: OffsetDateTime) -> Result<PendingCa, CaError> {
        let root_issuer = store.root().issuer(self.provider.as_ref())?;
        new_ca(
            CaRole::Issuing,
            ISSUING_CA_COMMON_NAME,
            ISSUING_CA_LIFETIME,
            Some(&root_issuer),
            now,
        )
    }

    async fn insert(&self, tx: &mut TenantTx<'_>, pending: &PendingCa) -> Result<(), CaError> {
        let wrapped = wrap_ca_key(
            self.provider.current(),
            PLATFORM_TENANT_ID.as_uuid(),
            pending.role.as_str(),
            &pending.key_der,
        )?;
        let new = NewCaKey {
            id: pending.id,
            role: pending.role,
            kek_id: wrapped.kek_id.as_str(),
            nonce: &wrapped.nonce,
            wrapped_key: &wrapped.ciphertext,
            cert_der: &pending.cert_der,
            not_before: pending.not_before,
            not_after: pending.not_after,
        };
        ca::insert(tx, &new).await?;
        Ok(())
    }
}

const ROOT_CA_COMMON_NAME: &str = "ResticHub Installation Root CA";

const ISSUING_CA_COMMON_NAME: &str = "ResticHub Installation Issuing CA";

/// A certificate authority that is generated but not yet stored. The type holds the plaintext key
/// in a zeroizing buffer only, so it derives no `Debug`.
struct PendingCa {
    id: Uuid,
    role: CaRole,
    cert_der: Vec<u8>,
    key_der: Zeroizing<Vec<u8>>,
    not_before: OffsetDateTime,
    not_after: OffsetDateTime,
}

impl PendingCa {
    fn key_pair(&self) -> Result<KeyPair, CaError> {
        key_pair_from_der(&self.key_der)
    }

    pub(super) fn issuer(&self) -> Result<Issuer<'static, KeyPair>, CaError> {
        let cert = CertificateDer::from(self.cert_der.clone());
        Issuer::from_ca_cert_der(&cert, self.key_pair()?).map_err(CaError::Certificate)
    }
}

fn new_ca(
    role: CaRole,
    common_name: &str,
    lifetime: Duration,
    issuer: Option<&Issuer<'_, KeyPair>>,
    now: OffsetDateTime,
) -> Result<PendingCa, CaError> {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(CaError::Certificate)?;
    let path_len = match role {
        CaRole::Root => ROOT_PATH_LEN,
        CaRole::Issuing => ISSUING_PATH_LEN,
    };
    let mut params = CertificateParams::default();
    params.distinguished_name = distinguished_name(common_name);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(path_len));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    params.use_authority_key_identifier_extension = true;
    params.serial_number = Some(random_serial()?);
    params.not_before = now;
    params.not_after = now + lifetime;

    let cert = match issuer {
        Some(issuer) => params
            .signed_by(&key, issuer)
            .map_err(CaError::Certificate)?,
        None => params.self_signed(&key).map_err(CaError::Certificate)?,
    };
    Ok(PendingCa {
        id: Uuid::now_v7(),
        role,
        cert_der: cert.der().to_vec(),
        key_der: Zeroizing::new(key.serialize_der()),
        not_before: now,
        not_after: now + lifetime,
    })
}

//! The loaded certificate authorities and the certificates that they sign.

use rcgen::string::Ia5String;
use rcgen::{
    CertificateParams, CertificateSigningRequestParams, ExtendedKeyUsagePurpose, IsCa, Issuer,
    KeyPair, KeyUsagePurpose, PublicKeyData, SanType,
};
use restichub_db::ca::CaKeyRow;
use restichub_db::{CaRole, PLATFORM_TENANT_ID};
use restichub_secrets::{KekId, KekProvider, WrappedCaKey, unwrap_ca_key};
use rustls_pki_types::{CertificateDer, CertificateSigningRequestDer};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::csr::{validate_csr, validate_spki_p256};
use super::{
    AGENT_CERT_LIFETIME, CaError, ISSUING_PATH_LEN, ROOT_PATH_LEN, agent_san_uri,
    distinguished_name, key_pair_from_der, parse_certificate, random_serial,
};

/// An issued certificate and its chain. The type holds no private key, so a `Debug` is safe.
#[derive(Debug, Clone)]
pub struct IssuedCertificate {
    pub cert_der: Vec<u8>,
    pub chain_der: Vec<Vec<u8>>,
    /// Random; the registry row stores the same bytes.
    pub serial: Vec<u8>,
    /// Taken from the issued certificate.
    pub not_after: OffsetDateTime,
}

/// The control plane server certificate with its private key.
pub struct IssuedServerCertificate {
    pub cert_der: Vec<u8>,
    pub chain_der: Vec<Vec<u8>>,
    /// The server's PKCS#8 material, zeroized on drop.
    pub key_der: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for IssuedServerCertificate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IssuedServerCertificate")
            .field("cert_der", &self.cert_der)
            .field("chain_der", &self.chain_der)
            .field("key_der", &"<redacted>")
            .finish()
    }
}

/// One loaded certificate authority. The type holds the wrapped private key and the certificate.
#[derive(Debug)]
pub struct LoadedCa {
    pub id: Uuid,
    pub role: CaRole,
    pub cert_der: Vec<u8>,
    /// Taken from the certificate, not from the stored columns.
    pub not_before: OffsetDateTime,
    /// Taken from the certificate, not from the stored columns.
    pub not_after: OffsetDateTime,
    wrapped: WrappedCaKey,
}

impl LoadedCa {
    /// Parses the certificate, unwraps the key and checks that the two agree.
    ///
    /// The returned [`KeyPair`] is the unwrapped key; the caller keeps it only for the current
    /// issuing CA.
    fn from_row(row: CaKeyRow, provider: &dyn KekProvider) -> Result<(Self, KeyPair), CaError> {
        let cert = parse_certificate(&row.cert_der, row.id)?;
        let not_before = cert.validity().not_before.to_datetime();
        let not_after = cert.validity().not_after.to_datetime();

        let wrapped = WrappedCaKey {
            kek_id: KekId::parse(&row.kek_id)?,
            nonce: row
                .nonce
                .as_slice()
                .try_into()
                .map_err(|source| CaError::BadNonce { id: row.id, source })?,
            ciphertext: row.wrapped_key,
        };
        let key = key_pair_from_der(&unwrap_ca_key(
            provider,
            PLATFORM_TENANT_ID.as_uuid(),
            row.role.as_str(),
            &wrapped,
        )?)?;
        if key.der_bytes() != cert.public_key().subject_public_key.as_ref() {
            return Err(CaError::KeyMismatch { id: row.id });
        }

        let basic = cert
            .basic_constraints()
            .map_err(|source| CaError::BadStoredCaExtension { id: row.id, source })?;
        let (is_ca, path_len) = match basic {
            Some(extension) => (extension.value.ca, extension.value.path_len_constraint),
            None => (false, None),
        };
        let role_ok = match row.role {
            CaRole::Root => is_ca && path_len.unwrap_or(0) >= u32::from(ROOT_PATH_LEN),
            CaRole::Issuing => is_ca && path_len == Some(u32::from(ISSUING_PATH_LEN)),
        };
        if !role_ok {
            return Err(CaError::BadCaRole { id: row.id });
        }

        Ok((
            Self {
                id: row.id,
                role: row.role,
                cert_der: row.cert_der,
                not_before,
                not_after,
                wrapped,
            },
            key,
        ))
    }

    /// Builds the signing authority from the stored key. The rotation uses it for the root CA.
    pub(super) fn issuer(
        &self,
        provider: &dyn KekProvider,
    ) -> Result<Issuer<'static, KeyPair>, CaError> {
        let der = unwrap_ca_key(
            provider,
            PLATFORM_TENANT_ID.as_uuid(),
            self.role.as_str(),
            &self.wrapped,
        )?;
        let key = key_pair_from_der(&der)?;
        let cert = CertificateDer::from(self.cert_der.clone());
        Issuer::from_ca_cert_der(&cert, key).map_err(CaError::Certificate)
    }
}

/// The current issuing CA and the issuer built from it, kept for the process lifetime.
#[derive(Debug)]
struct CurrentCa {
    index: usize,
    issuer: Issuer<'static, KeyPair>,
}

/// The loaded certificate authorities of the installation.
#[derive(Debug)]
pub struct CaStore {
    pub(super) root: LoadedCa,
    /// Sorted by start time. A rotation leaves more than one row.
    issuing: Vec<LoadedCa>,
    current: Option<CurrentCa>,
}

impl CaStore {
    pub(super) fn from_rows(
        rows: Vec<CaKeyRow>,
        provider: &dyn KekProvider,
    ) -> Result<Self, CaError> {
        let mut root: Option<LoadedCa> = None;
        let mut issuing: Vec<(LoadedCa, KeyPair)> = Vec::new();
        for row in rows {
            let (ca, key) = LoadedCa::from_row(row, provider)?;
            match ca.role {
                CaRole::Root => {
                    if root.is_some() {
                        return Err(CaError::MultipleRoot);
                    }
                    // The root key is unwrapped on demand for a rotation, not kept here.
                    drop(key);
                    root = Some(ca);
                }
                CaRole::Issuing => issuing.push((ca, key)),
            }
        }
        let root = root.ok_or(CaError::Missing)?;

        let root_cert = parse_certificate(&root.cert_der, root.id)?;
        root_cert
            .verify_signature(None)
            .map_err(|source| CaError::UntrustedRoot {
                id: root.id,
                source,
            })?;
        for (ca, _) in &issuing {
            let cert = parse_certificate(&ca.cert_der, ca.id)?;
            cert.verify_signature(Some(root_cert.public_key()))
                .map_err(|source| CaError::UntrustedIssuingCa { id: ca.id, source })?;
            if ca.not_before < root.not_before || ca.not_after > root.not_after {
                return Err(CaError::IssuingOutsideRoot { id: ca.id });
            }
        }

        issuing.sort_by_key(|(ca, _)| ca.not_before);
        let now = OffsetDateTime::now_utc();
        let current_index = issuing.iter().rposition(|(ca, _)| ca.not_after > now);
        let mut current = None;
        let mut loaded = Vec::with_capacity(issuing.len());
        for (index, (ca, key)) in issuing.into_iter().enumerate() {
            if Some(index) == current_index {
                let cert = CertificateDer::from(ca.cert_der.clone());
                let issuer = Issuer::from_ca_cert_der(&cert, key).map_err(CaError::Certificate)?;
                current = Some(CurrentCa { index, issuer });
            }
            loaded.push(ca);
        }
        Ok(Self {
            root,
            issuing: loaded,
            current,
        })
    }

    pub fn root(&self) -> &LoadedCa {
        &self.root
    }

    pub fn issuing(&self) -> &[LoadedCa] {
        &self.issuing
    }

    /// The issuing CA with the latest start time that has not expired.
    ///
    /// A rotation adds a newer issuing CA; the older one stays valid until its certificate expires
    /// (ADR-0026).
    pub fn current_issuing(&self) -> Option<&LoadedCa> {
        self.current
            .as_ref()
            .map(|current| &self.issuing[current.index])
    }

    pub(super) fn current_issuer(&self) -> Option<&Issuer<'static, KeyPair>> {
        self.current.as_ref().map(|current| &current.issuer)
    }

    /// Signs a certificate signing request into an agent certificate with the current issuing CA.
    ///
    /// The certificate carries the SAN URI `restichub://tenant/<tenant>/agent/<agent>` and the agent
    /// UUID as the common name. The lifetime is [`AGENT_CERT_LIFETIME`], cut to the issuer when the
    /// issuing CA expires sooner, and the key usage is `clientAuth` (FR-ID-02, FR-ID-03). A request
    /// that asks for a CA certificate, for another subject alternative name or for a key algorithm
    /// that the control plane does not accept is refused. The issuer is in memory, so the call needs
    /// no key material from the database.
    pub fn issue_agent_certificate(
        &self,
        tenant: Uuid,
        agent: Uuid,
        csr_der: &[u8],
    ) -> Result<IssuedCertificate, CaError> {
        self.issue_agent_certificate_at(
            tenant,
            agent,
            csr_der,
            OffsetDateTime::now_utc(),
            AGENT_CERT_LIFETIME,
        )
    }

    /// Like [`Self::issue_agent_certificate`], with the issue time and the lifetime given.
    ///
    /// The rotation over the stream passes the clock of the control plane and the configured
    /// lifetime (FR-ID-03).
    pub fn issue_agent_certificate_at(
        &self,
        tenant: Uuid,
        agent: Uuid,
        csr_der: &[u8],
        now: OffsetDateTime,
        lifetime: Duration,
    ) -> Result<IssuedCertificate, CaError> {
        // A certificate holds whole seconds; the registry row stores the same expiry.
        let now = now.replace_nanosecond(0).unwrap_or(now);
        let expected_uri = agent_san_uri(tenant, agent);
        let csr =
            CertificateSigningRequestParams::from_der(&CertificateSigningRequestDer::from(csr_der))
                .map_err(CaError::BadCsr)?;
        validate_csr(&csr, &expected_uri)?;
        validate_spki_p256(csr_der)?;

        let issuing = self.current_issuing().ok_or(CaError::NoIssuingCa)?;
        let issuer = self.current_issuer().ok_or(CaError::NoIssuingCa)?;
        let san = Ia5String::try_from(expected_uri.clone()).map_err(|source| CaError::BadSan {
            value: expected_uri.clone(),
            source,
        })?;

        let mut params = CertificateParams::default();
        params.distinguished_name = distinguished_name(&agent.to_string());
        params.subject_alt_names = vec![SanType::URI(san)];
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        params.use_authority_key_identifier_extension = true;
        let serial = random_serial()?;
        let serial_bytes = serial.to_bytes();
        params.serial_number = Some(serial);
        params.not_before = leaf_not_before(now, lifetime, issuing.not_before);
        let not_after = leaf_not_after(now, lifetime, issuing.not_after);
        params.not_after = not_after;

        let cert = params
            .signed_by(&csr.public_key, issuer)
            .map_err(CaError::Certificate)?;
        Ok(IssuedCertificate {
            cert_der: cert.der().to_vec(),
            chain_der: vec![issuing.cert_der.clone(), self.root.cert_der.clone()],
            serial: serial_bytes,
            not_after,
        })
    }
}

/// How far an agent certificate starts before the issue time, so an agent with a clock that runs
/// slow still accepts it.
pub const AGENT_CERT_BACKDATE: Duration = Duration::minutes(5);

/// The issue time minus [`AGENT_CERT_BACKDATE`], but not before the issuer starts. A short lifetime
/// shortens the backdate to a quarter of it, so the half of the lifetime stays near the issue time.
fn leaf_not_before(
    now: OffsetDateTime,
    lifetime: Duration,
    issuer_not_before: OffsetDateTime,
) -> OffsetDateTime {
    (now - AGENT_CERT_BACKDATE.min(lifetime / 4)).max(issuer_not_before)
}

/// The earlier of the requested lifetime and the expiry of the issuer, so a leaf never outlives it.
pub(super) fn leaf_not_after(
    now: OffsetDateTime,
    lifetime: Duration,
    issuer_not_after: OffsetDateTime,
) -> OffsetDateTime {
    (now + lifetime).min(issuer_not_after)
}

#[cfg(test)]
mod tests {
    use time::{Duration, OffsetDateTime};

    use super::leaf_not_before;
    use crate::pki::AGENT_CERT_LIFETIME;

    #[test]
    fn fr_id_03_a_leaf_starts_five_minutes_early_but_not_before_the_issuer() {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(100);
        let long_ago = now - Duration::days(30);
        assert_eq!(
            leaf_not_before(now, AGENT_CERT_LIFETIME, long_ago),
            now - Duration::minutes(5)
        );
        let issuer_start = now - Duration::minutes(2);
        assert_eq!(
            leaf_not_before(now, AGENT_CERT_LIFETIME, issuer_start),
            issuer_start
        );
        // A short test lifetime shortens the backdate.
        assert_eq!(
            leaf_not_before(now, Duration::seconds(8), long_ago),
            now - Duration::seconds(2)
        );
    }
}

//! The private certificate authority of the installation (ADR-0026).
//!
//! The installation has a two-level certificate authority. One root CA (10 years, path length 1)
//! signs one issuing CA (2 years, path length 0); the issuing CA signs the agent certificates and
//! the control plane server certificate. The agents trust the root CA.
//!
//! The control plane wraps each CA private key with the key encryption key (KEK) and stores both
//! rows in the platform tenant ([`restichub_db::ca`]). The certificates are stored in clear. The
//! control plane stores no agent private key.
//!
//! Every certificate carries a random 16-byte serial number. The binding of a stored row is checked
//! at load: the public key of the unwrapped private key must equal the key of the certificate, the
//! basic constraints must match the role, and each issuing CA must chain to the root. The validity
//! comes from the certificate, never from the stored columns. A swapped or replaced blob refuses
//! the start (T19).
//!
//! The service keeps one [`Issuer`] for the current issuing CA in memory, so each issue reuses it
//! instead of rebuilding the key. The root key is unwrapped on demand, only for a rotation.
//!
//! The issuing CA rotates with an overlap: [`CaService::rotate_issuing_ca`] signs a new issuing CA
//! with the root and keeps the older one until its certificate expires. [`CaService::ensure_initialized`]
//! rotates at start when the current issuing CA has less than [`ISSUING_CA_RENEWAL_WINDOW`] left,
//! and a leaf never outlives its issuing CA.
//!
//! An issued certificate carries the chain of the issuing CA and then the root CA.
//!
//! # Residual risk
//!
//! `rcgen` and `ring` keep the private key bytes of a [`KeyPair`] in the heap in a buffer that they
//! do not zeroize (`rcgen` zeroizes the serialized PKCS#8 copy on drop, not every working copy).
//! The control plane reduces the exposure: it holds the plaintext only for the current issuing CA,
//! it drops every other copy at load, and [`crate::harden::disable_core_dumps`] refuses a core
//! dump on Linux. A service unit sets `LimitCORE=0` as the second barrier. An attacker who can read
//! the process memory already holds the KEK path. This is the accepted residual risk next to T18.

mod csr;
mod service;
mod store;

use rcgen::{DistinguishedName, DnType, KeyPair, PKCS_ECDSA_P256_SHA256, SerialNumber};
use restichub_secrets::{CryptoError, KekError};
use rustls_pki_types::PrivatePkcs8KeyDer;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use x509_parser::certificate::X509Certificate;
use x509_parser::error::X509Error;
use x509_parser::nom::Err as NomErr;

pub use csr::{csr_public_key, validate_enrollment_csr};
pub use service::CaService;
pub use store::{
    AGENT_CERT_BACKDATE, CaStore, IssuedCertificate, IssuedServerCertificate, LoadedCa,
};

/// How long the installation root CA stays valid (ADR-0026).
pub const ROOT_CA_LIFETIME: Duration = Duration::days(3650);
/// How long an issuing CA stays valid (ADR-0026).
pub const ISSUING_CA_LIFETIME: Duration = Duration::days(730);
/// The default lifetime of an agent certificate (FR-ID-03).
pub const AGENT_CERT_LIFETIME: Duration = Duration::days(30);
/// The lifetime of the control plane server certificate.
pub const SERVER_CERT_LIFETIME: Duration = Duration::days(365);
/// The remaining life below which a start rotates the issuing CA (ADR-0026).
pub const ISSUING_CA_RENEWAL_WINDOW: Duration = Duration::days(60);

/// The path length of the root CA: it signs one issuing CA only (ADR-0026).
const ROOT_PATH_LEN: u8 = 1;
/// The path length of an issuing CA: it signs end-entity certificates only (ADR-0026).
const ISSUING_PATH_LEN: u8 = 0;

/// Builds the identity URI of an agent (ADR-0026, section Identity).
pub fn agent_san_uri(tenant: Uuid, agent: Uuid) -> String {
    format!("restichub://tenant/{tenant}/agent/{agent}")
}

#[derive(Debug, thiserror::Error)]
pub enum CaError {
    #[error(transparent)]
    Database(#[from] restichub_db::DbError),
    #[error(transparent)]
    Kek(#[from] KekError),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("the operating system random number generator failed")]
    Random(#[source] getrandom::Error),
    #[error("the certificate generation failed")]
    Certificate(#[source] rcgen::Error),
    #[error("the certificate signing request is not valid")]
    BadCsr(#[source] rcgen::Error),
    #[error("the certificate signing request asks for a certificate authority certificate")]
    CsrCaFlag,
    #[error(
        "the certificate signing request asks for a subject alternative name that the control plane does not set"
    )]
    CsrExtraSan,
    #[error(
        "the certificate signing request uses a key algorithm that the control plane does not accept"
    )]
    CsrKeyAlgorithm,
    #[error("the installation has no certificate authority yet")]
    Missing,
    #[error("the installation holds more than one root certificate authority")]
    MultipleRoot,
    #[error("the installation has no valid issuing certificate authority")]
    NoIssuingCa,
    #[error(
        "the installation root certificate authority expired at {not_after}; rotate the root CA by the documented procedure"
    )]
    RootExpired { not_after: OffsetDateTime },
    #[error("the stored certificate authority {id} does not hold a valid certificate")]
    BadStoredCa {
        id: Uuid,
        #[source]
        source: NomErr<X509Error>,
    },
    #[error("the stored certificate authority {id} holds an invalid extension")]
    BadStoredCaExtension {
        id: Uuid,
        #[source]
        source: X509Error,
    },
    #[error("the stored key of the certificate authority {id} does not match its certificate")]
    KeyMismatch { id: Uuid },
    #[error("the stored certificate authority {id} does not match its role")]
    BadCaRole { id: Uuid },
    #[error("the stored nonce of the certificate authority {id} is not 96 bits")]
    BadNonce {
        id: Uuid,
        #[source]
        source: std::array::TryFromSliceError,
    },
    #[error("the root certificate authority {id} is not self-signed")]
    UntrustedRoot {
        id: Uuid,
        #[source]
        source: X509Error,
    },
    #[error("the issuing certificate authority {id} does not chain to the root")]
    UntrustedIssuingCa {
        id: Uuid,
        #[source]
        source: X509Error,
    },
    #[error("the issuing certificate authority {id} is not valid inside the validity of the root")]
    IssuingOutsideRoot { id: Uuid },
    #[error("the subject alternative name `{value}` is not valid")]
    BadSan {
        value: String,
        #[source]
        source: rcgen::Error,
    },
}

/// A random 16-byte serial number with the top bit cleared, so the DER integer needs no leading
/// zero and two certificates from the same key get different serials (RFC 5280, section 4.1.2.2).
fn random_serial() -> Result<SerialNumber, CaError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(CaError::Random)?;
    bytes[0] &= 0x7f;
    if bytes.iter().all(|byte| *byte == 0) {
        bytes[15] = 1;
    }
    Ok(SerialNumber::from_slice(&bytes))
}

fn key_pair_from_der(der: &[u8]) -> Result<KeyPair, CaError> {
    KeyPair::from_pkcs8_der_and_sign_algo(&PrivatePkcs8KeyDer::from(der), &PKCS_ECDSA_P256_SHA256)
        .map_err(CaError::Certificate)
}

fn parse_certificate(der: &[u8], id: Uuid) -> Result<X509Certificate<'_>, CaError> {
    x509_parser::parse_x509_certificate(der)
        .map(|(_, cert)| cert)
        .map_err(|source| CaError::BadStoredCa { id, source })
}

fn distinguished_name(common_name: &str) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, common_name);
    name.push(DnType::OrganizationName, "ResticHub");
    name
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{
        AGENT_CERT_LIFETIME, ISSUING_CA_LIFETIME, ROOT_CA_LIFETIME, agent_san_uri, random_serial,
    };

    #[test]
    fn the_agent_san_uri_binds_the_tenant_and_the_agent() {
        let tenant = Uuid::from_u128(0x0189_1234_5678_9abc_def0_1122_3344_5566);
        let agent = Uuid::from_u128(0x0189_aaaa_bbbb_cccc_dddd_eeee_ffff_0000);
        let uri = agent_san_uri(tenant, agent);
        assert_eq!(uri, format!("restichub://tenant/{tenant}/agent/{agent}"));
    }

    #[test]
    fn the_ca_lifetimes_match_the_decision() {
        assert_eq!(ROOT_CA_LIFETIME.whole_days(), 3650);
        assert_eq!(ISSUING_CA_LIFETIME.whole_days(), 730);
        assert_eq!(AGENT_CERT_LIFETIME.whole_days(), 30);
    }

    #[test]
    fn a_random_serial_is_16_bytes_with_the_top_bit_clear() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let serial = random_serial().expect("the generator must work");
            let bytes = serial.to_bytes();
            assert_eq!(bytes.len(), 16);
            assert_eq!(bytes[0] & 0x80, 0, "the top bit must be clear");
            assert!(bytes.iter().any(|byte| *byte != 0), "the serial is zero");
            assert!(seen.insert(bytes), "a serial repeated");
        }
    }
}

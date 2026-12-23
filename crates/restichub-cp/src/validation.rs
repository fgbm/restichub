//! Input validation of the API.
//!
//! The functions trim the value and check the length. A caller stores the returned, trimmed value.
//! A failure gives a [`ValidationError`] that names the field of the request and a reason code.
//! Responses echo no user input.

use time::{Duration, OffsetDateTime};

use restichub_proto::validate::{has_forbidden, split_drive};

use crate::password::{self, PasswordError};

/// Limit in characters.
pub const MAX_USERNAME: usize = 64;
/// Limit in characters.
pub const MAX_DISPLAY_NAME: usize = 128;
/// Limit in characters.
pub const MAX_TENANT_NAME: usize = 63;
/// Limit in characters.
pub const MAX_TOKEN_NAME: usize = 64;
/// Limit in characters of one enrollment token label.
pub const MAX_LABEL: usize = 63;
/// Limit in characters.
pub const MAX_EMAIL: usize = 254;
/// Limit in characters.
pub const MAX_SECRET_NAME: usize = 64;
/// Limit in bytes.
pub const MAX_SECRET_VALUE: usize = 64 * 1024;
/// Limit in characters. The derived secret names stay within [`MAX_SECRET_NAME`].
pub const MAX_REPOSITORY_NAME: usize = 48;
/// Limit in characters of the name of a profile, a plan or an alert channel (FR-PF-01).
pub const MAX_RECORD_NAME: usize = 100;
/// Limit in characters of a backend endpoint.
pub const MAX_ENDPOINT: usize = 2048;
/// Limit in characters of a rest-server user name.
pub const MAX_REST_USERNAME: usize = 255;
/// Limit in characters of an S3 bucket name.
pub const MAX_BUCKET: usize = 63;
/// Limit in characters of an S3 key prefix.
pub const MAX_S3_PREFIX: usize = 1024;
/// Limit in characters of a local path.
pub const MAX_PATH: usize = 4096;
/// Limit in days.
pub const MAX_EXPIRY_DAYS: i64 = 2 * 365;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Empty,
    TooShort,
    TooLong,
    InvalidCharacter,
    Reserved,
    /// A name repeats one of the same request (FR-PF-09).
    Duplicate,
    Unknown,
    InvalidFormat,
    InvalidBody,
    YamlInvalid,
    YamlDuplicateKey,
    YamlUnknownField,
    YamlMissingField,
    YamlLimit,
    YamlVersion,
    NoCompatibleOs,
    InvalidCredentials,
    NotInFuture,
    TooFarInFuture,
    /// The operating system does not support the setting (FR-PF-05).
    Unsupported,
    /// The installed restic version lacks the option (AC-AG-09).
    Incompatible,
    /// Not available on the host (FR-HK-10).
    Unavailable,
    /// A confirmation value does not match the object (FR-SC-06).
    Mismatch,
    /// The host did not turn on the trust mode for server scripts (FR-HK-10).
    ServerScriptsDisabled,
    Removed,
    /// A number or a time range is outside the allowed bounds.
    OutOfRange,
    NotRepositoryHost,
    PlanOnOtherHost,
    /// A local path has the format of another operating system than the host (FR-RP-10).
    PathOnOtherOs,
    /// A required parameter of a plan has no value (FR-PF-11).
    ParameterMissing,
    /// A change would leave plans without a required parameter (FR-PF-11).
    ParameterMissingInPlans,
    /// A value has another kind than the parameter (FR-PF-11).
    ParameterKindMismatch,
    /// A template field or a script variable names a parameter that the profile does not declare
    /// (FR-PF-05, FR-PF-10).
    ParameterNotDeclared,
    /// An optional parameter without a default fills a template field with the empty string
    /// (FR-PF-05, FR-PF-10).
    ParameterNeedsDefault,
    /// A secret parameter cannot expand in a template field (FR-PF-12, FR-AG-06).
    ParameterSecretInTemplate,
    /// A parameter cannot expand in the retention or the check fields (ADR-0047).
    ParameterNotAllowed,
}

impl Reason {
    /// In snake_case; stable.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::TooShort => "too_short",
            Self::TooLong => "too_long",
            Self::InvalidCharacter => "invalid_character",
            Self::Reserved => "reserved",
            Self::Duplicate => "duplicate",
            Self::Unknown => "unknown",
            Self::InvalidFormat => "invalid_format",
            Self::InvalidBody => "invalid_body",
            Self::YamlInvalid => "yaml_invalid",
            Self::YamlDuplicateKey => "yaml_duplicate_key",
            Self::YamlUnknownField => "yaml_unknown_field",
            Self::YamlMissingField => "yaml_missing_field",
            Self::YamlLimit => "yaml_limit",
            Self::YamlVersion => "yaml_version",
            Self::NoCompatibleOs => "no_compatible_os",
            Self::InvalidCredentials => "invalid_credentials",
            Self::NotInFuture => "not_in_future",
            Self::TooFarInFuture => "too_far_in_future",
            Self::Unsupported => "unsupported",
            Self::Incompatible => "incompatible",
            Self::Unavailable => "unavailable",
            Self::Mismatch => "mismatch",
            Self::ServerScriptsDisabled => "server_scripts_disabled",
            Self::Removed => "removed",
            Self::OutOfRange => "out_of_range",
            Self::NotRepositoryHost => "not_repository_host",
            Self::PlanOnOtherHost => "plan_on_other_host",
            Self::PathOnOtherOs => "path_on_other_os",
            Self::ParameterMissing => "parameter_missing",
            Self::ParameterMissingInPlans => "parameter_missing_in_plans",
            Self::ParameterKindMismatch => "parameter_kind_mismatch",
            Self::ParameterNotDeclared => "parameter_not_declared",
            Self::ParameterNeedsDefault => "parameter_needs_default",
            Self::ParameterSecretInTemplate => "parameter_secret_in_template",
            Self::ParameterNotAllowed => "parameter_not_allowed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the field `{field}` is not valid")]
pub struct ValidationError {
    /// Stable identifier; not user input.
    pub field: &'static str,
    pub reason: Reason,
}

impl ValidationError {
    pub fn new(field: &'static str, reason: Reason) -> Self {
        Self { field, reason }
    }
}

/// Validates a username and returns the trimmed value.
///
/// A username holds 1 to [`MAX_USERNAME`] characters from the set `a-z`, `0-9`, `.`, `_` and `-`.
/// Ignores the letter case.
pub fn validate_username(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_USERNAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if !value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
    {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    Ok(value.to_owned())
}

/// Validates an email address and returns the lower-case value.
///
/// The value holds one `@`, a non-empty local part and a domain with a dot (ADR-0028). The
/// comparison of the stored value ignores the letter case, so the function lower-cases the result.
pub fn validate_email(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if value.len() > MAX_EMAIL {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if value
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    let mut parts = value.split('@');
    let (local, domain) = match (parts.next(), parts.next(), parts.next()) {
        (Some(local), Some(domain), None) if !local.is_empty() && domain.contains('.') => {
            (local, domain)
        }
        _ => return Err(ValidationError::new(field, Reason::InvalidFormat)),
    };
    if local.starts_with('.')
        || local.ends_with('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
    {
        return Err(ValidationError::new(field, Reason::InvalidFormat));
    }
    Ok(value)
}

pub fn validate_display_name(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_DISPLAY_NAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if value.chars().any(char::is_control) {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    Ok(value.to_owned())
}

/// Validates a tenant name and returns the trimmed value.
///
/// A name holds 1 to [`MAX_TENANT_NAME`] characters from the set `a-z`, `0-9` and `-`. It starts
/// with a letter. The reserved name `platform` is refused (FR-TN-02). The unique index of the
/// `tenants` table makes the name unique and ignores the letter case, so a duplicate gives a
/// conflict at the database.
pub fn validate_tenant_name(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_TENANT_NAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    let valid = value.chars().all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    });
    if !valid || !value.starts_with(|character: char| character.is_ascii_lowercase()) {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    if value.eq_ignore_ascii_case("platform") {
        return Err(ValidationError::new(field, Reason::Reserved));
    }
    Ok(value.to_owned())
}

pub fn validate_token_name(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_TOKEN_NAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if value.chars().any(char::is_control) {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    Ok(value.to_owned())
}

/// Accepts a tag or a `key=value` pair of 1 to [`MAX_LABEL`] characters.
///
/// A value can expand in a path (FR-PF-03), so it starts with a letter or a digit: `..` is refused.
pub fn validate_label(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_LABEL {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    let alphanumeric =
        |character: char| character.is_ascii_lowercase() || character.is_ascii_digit();
    let (key, pair_value) = match value.split_once('=') {
        Some((key, pair_value)) => (key, Some(pair_value)),
        None => (value, None),
    };
    if !key
        .chars()
        .all(|character| alphanumeric(character) || character == '-')
        || !pair_value
            .unwrap_or_default()
            .chars()
            .all(|character| alphanumeric(character) || matches!(character, '.' | '_' | '-'))
    {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    if key.is_empty() || pair_value.is_some_and(|value| !value.starts_with(alphanumeric)) {
        return Err(ValidationError::new(field, Reason::InvalidFormat));
    }
    Ok(value.to_owned())
}

/// Validates each label of a list and drops the duplicates, keeping the order.
///
/// Two values of one key are refused: `{{agent.label.<key>}}` could not tell which one to use.
pub fn validate_labels(
    field: &'static str,
    values: &[String],
) -> Result<Vec<String>, ValidationError> {
    let mut labels = Vec::new();
    for value in values {
        let label = validate_label(field, value)?;
        if labels.contains(&label) {
            continue;
        }
        if let Some((key, _)) = label.split_once('=')
            && labels
                .iter()
                .filter_map(|other: &String| other.split_once('='))
                .any(|(other, _)| other == key)
        {
            return Err(ValidationError::new(field, Reason::Duplicate));
        }
        labels.push(label);
    }
    Ok(labels)
}

pub fn validate_expiry(
    field: &'static str,
    expires_at: OffsetDateTime,
    now: OffsetDateTime,
) -> Result<(), ValidationError> {
    if expires_at <= now {
        return Err(ValidationError::new(field, Reason::NotInFuture));
    }
    if expires_at > now + Duration::days(MAX_EXPIRY_DAYS) {
        return Err(ValidationError::new(field, Reason::TooFarInFuture));
    }
    Ok(())
}

/// Validates a secret name and returns the trimmed value.
///
/// A name holds 1 to [`MAX_SECRET_NAME`] characters from the set `a-z`, `0-9`, `.`, `_` and `-`
/// (FR-RP-05). The unique index of the `secrets` table makes the name unique for the tenant, so a
/// duplicate gives a conflict at the database.
pub fn validate_secret_name(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_SECRET_NAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if !value.chars().all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || matches!(character, '.' | '_' | '-')
    }) {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    Ok(value.to_owned())
}

/// Checks that a secret value holds 1 to [`MAX_SECRET_VALUE`] bytes (FR-RP-05).
///
/// The function does not return the value, so a caller cannot log it by accident.
pub fn validate_secret_value(field: &'static str, value: &str) -> Result<(), ValidationError> {
    let length = value.len();
    if length == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if length > MAX_SECRET_VALUE {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    Ok(())
}

/// Validates a repository name and returns the trimmed value.
///
/// A name holds 1 to [`MAX_REPOSITORY_NAME`] characters from the set `a-z`, `0-9`, `.`, `_` and
/// `-`. The unique index of the `repositories` table makes the name unique for the tenant, so a
/// duplicate gives a conflict at the database (FR-RP-01).
pub fn validate_repository_name(
    field: &'static str,
    value: &str,
) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_REPOSITORY_NAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if has_forbidden(value)
        || !value.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '.' | '_' | '-')
        })
    {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    Ok(value.to_owned())
}

/// Validates the name of a profile, a plan or an alert channel and returns the trimmed value.
///
/// A name is free text of 1 to [`MAX_RECORD_NAME`] characters: letters of any script, digits,
/// spaces and punctuation. A control character and a format character, such as a bidirectional
/// override, are refused (FR-PR-10). The unique index of the table makes the name unique for the
/// tenant and ignores the letter case, so a duplicate gives a conflict at the database. A name is
/// data only: it never goes into a command line, a tag or a path.
pub fn validate_record_name(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_RECORD_NAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if has_forbidden(value) {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    Ok(value.to_owned())
}

/// Validates a backend endpoint and returns it.
///
/// The endpoint is an absolute URL with the scheme `http` or `https` and a host (FR-RP-01). The
/// endpoint holds no user information, no query and no fragment: the rest-server credential comes
/// from a secret field only. A rest-server URL and an S3-compatible endpoint use the same rule.
pub fn validate_endpoint(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if value.chars().count() > MAX_ENDPOINT {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if has_forbidden(value) {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    let uri = value
        .parse::<axum::http::Uri>()
        .map_err(|_| ValidationError::new(field, Reason::InvalidFormat))?;
    let authority = uri
        .authority()
        .ok_or_else(|| ValidationError::new(field, Reason::InvalidFormat))?;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || authority.as_str().contains('@')
        || uri.query().is_some()
        || value.contains('#')
    {
        return Err(ValidationError::new(field, Reason::InvalidFormat));
    }
    Ok(value.to_owned())
}

/// Validates the user name of a rest-server account and returns the trimmed value.
///
/// An empty value is no user name. HTTP basic authentication ends the user name at the first `:`,
/// so the value holds no `:` (RFC 7617).
pub fn validate_rest_username(
    field: &'static str,
    value: &str,
) -> Result<Option<String>, ValidationError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > MAX_REST_USERNAME {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if has_forbidden(value) || value.contains(':') {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    Ok(Some(value.to_owned()))
}

/// Validates an S3 bucket name and returns the trimmed value.
///
/// The rules follow the S3 naming rules: 3 to 63 characters from `a-z`, `0-9`, `.` and `-`, and the
/// first and the last character is a letter or a digit (FR-RP-01).
pub fn validate_bucket(field: &'static str, value: &str) -> Result<String, ValidationError> {
    let value = value.trim();
    let count = value.chars().count();
    if count == 0 {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if count > MAX_BUCKET {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if count < 3 {
        return Err(ValidationError::new(field, Reason::TooShort));
    }
    let allowed = |character: char| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || matches!(character, '.' | '-')
    };
    if has_forbidden(value) || !value.chars().all(allowed) {
        return Err(ValidationError::new(field, Reason::InvalidCharacter));
    }
    let starts_ok = value.starts_with(|character: char| character.is_ascii_alphanumeric());
    let ends_ok = value.ends_with(|character: char| character.is_ascii_alphanumeric());
    if !starts_ok || !ends_ok || value.contains("..") {
        return Err(ValidationError::new(field, Reason::InvalidFormat));
    }
    Ok(value.to_owned())
}

/// Validates an S3 key prefix and returns the trimmed value, or `None` for an empty value.
///
/// A prefix holds no leading slash, no `..` segment, no empty segment and no forbidden character
/// (FR-RP-01).
pub fn validate_s3_prefix(
    field: &'static str,
    value: &str,
) -> Result<Option<String>, ValidationError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > MAX_S3_PREFIX {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    if value.starts_with('/')
        || has_forbidden(value)
        || value
            .split('/')
            .any(|segment| segment == ".." || segment.is_empty())
    {
        return Err(ValidationError::new(field, Reason::InvalidFormat));
    }
    Ok(Some(value.to_owned()))
}

/// Validates a local path and returns the trimmed value.
///
/// The path is absolute: it starts with `/` or a drive letter (`C:\`). A UNC path is not accepted.
/// The path holds no `..` segment, no empty segment and no forbidden character (FR-RP-01).
pub fn validate_local_path(field: &'static str, value: &str) -> Result<String, ValidationError> {
    validate_path(field, value, false)
}

/// Validates a profile path like [`validate_local_path`], except that a leading template variable
/// can give the root; the compiler checks the root of the expanded path (FR-PF-10).
pub fn validate_profile_path(field: &'static str, value: &str) -> Result<String, ValidationError> {
    validate_path(field, value, true)
}

fn validate_path(
    field: &'static str,
    value: &str,
    template_root: bool,
) -> Result<String, ValidationError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ValidationError::new(field, Reason::Empty));
    }
    if value.chars().count() > MAX_PATH {
        return Err(ValidationError::new(field, Reason::TooLong));
    }
    let body = if let Some(rest) = value.strip_prefix('/') {
        rest
    } else if let Some((_, rest)) = split_drive(value) {
        rest
    } else if template_root && value.starts_with("{{") {
        value
    } else {
        return Err(ValidationError::new(field, Reason::InvalidFormat));
    };
    if has_forbidden(value)
        || body
            .split(['/', '\\'])
            .any(|segment| segment == ".." || segment.is_empty())
    {
        return Err(ValidationError::new(field, Reason::InvalidFormat));
    }
    Ok(value.to_owned())
}

pub fn validate_password(field: &'static str, value: &str) -> Result<(), ValidationError> {
    password::validate_password(value).map_err(|error| {
        let reason = match error {
            PasswordError::TooShort => Reason::TooShort,
            PasswordError::TooLong => Reason::TooLong,
            _ => Reason::InvalidCharacter,
        };
        ValidationError::new(field, reason)
    })
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::{
        MAX_BUCKET, MAX_DISPLAY_NAME, MAX_EMAIL, MAX_RECORD_NAME, MAX_REPOSITORY_NAME,
        MAX_REST_USERNAME, MAX_SECRET_NAME, MAX_SECRET_VALUE, MAX_TENANT_NAME, MAX_USERNAME,
        Reason, ValidationError, validate_bucket, validate_display_name, validate_email,
        validate_endpoint, validate_expiry, validate_labels, validate_local_path,
        validate_profile_path, validate_record_name, validate_repository_name,
        validate_rest_username, validate_s3_prefix, validate_secret_name, validate_secret_value,
        validate_tenant_name, validate_token_name, validate_username,
    };

    const FIELD: &str = "value";

    fn labels(values: &[&str]) -> Result<Vec<String>, Reason> {
        let values: Vec<String> = values.iter().map(|&value| value.to_owned()).collect();
        validate_labels(FIELD, &values).map_err(|error| error.reason)
    }

    #[test]
    fn ac_id_12_a_label_is_a_tag_or_a_key_with_a_value() {
        let good = ["web", "env=prod", "db-1=pg_16.2-a", "zone=1"];
        assert_eq!(labels(&good), Ok(good.map(str::to_owned).to_vec()));
        assert_eq!(
            labels(&["a", "a", "k=v", "k=v"]),
            Ok(vec!["a".into(), "k=v".into()])
        );
        // A tag and a key of the same text do not compete for one variable.
        assert!(labels(&["env", "env=prod"]).is_ok());

        for bad in ["=prod", "env=", "env=..", "env=-x", "env=_x"] {
            assert_eq!(labels(&[bad]), Err(Reason::InvalidFormat), "{bad}");
        }
        for bad in [
            "Web",
            "e.nv=prod",
            "env=Prod",
            "a=b=c",
            "env=a/b",
            "env=a b",
            "env={{os}}",
        ] {
            assert_eq!(labels(&[bad]), Err(Reason::InvalidCharacter), "{bad}");
        }
        assert_eq!(labels(&["env=prod", "env=dev"]), Err(Reason::Duplicate));
        assert_eq!(labels(&[&"a".repeat(64)]), Err(Reason::TooLong));
    }

    #[test]
    fn a_username_is_trimmed_and_checked() {
        assert_eq!(
            validate_username(FIELD, "  alice  ").as_deref(),
            Ok("alice")
        );
        assert_eq!(
            validate_username(FIELD, "Alice-1._x").as_deref(),
            Ok("Alice-1._x")
        );
        assert!(validate_username(FIELD, "").is_err());
        assert!(validate_username(FIELD, "with space").is_err());
        assert!(validate_username(FIELD, "semi;colon").is_err());
        assert!(validate_username(FIELD, &"a".repeat(MAX_USERNAME + 1)).is_err());
        assert!(validate_username(FIELD, &"a".repeat(MAX_USERNAME)).is_ok());
    }

    #[test]
    fn an_email_is_lower_cased_and_checked() {
        assert_eq!(
            validate_email(FIELD, "  Alice@Example.COM  ").as_deref(),
            Ok("alice@example.com")
        );
        assert!(validate_email(FIELD, "").is_err());
        assert!(validate_email(FIELD, "no-at-sign").is_err());
        assert!(validate_email(FIELD, "a@b").is_err());
        assert!(validate_email(FIELD, "@example.com").is_err());
        assert!(validate_email(FIELD, "a@.com").is_err());
        assert!(validate_email(FIELD, "with space@example.com").is_err());
        assert!(validate_email(FIELD, &format!("a@{}", "b".repeat(MAX_EMAIL))).is_err());
    }

    #[test]
    fn a_display_name_is_trimmed_and_checked() {
        assert_eq!(
            validate_display_name(FIELD, "  Alice  ").as_deref(),
            Ok("Alice")
        );
        assert!(validate_display_name(FIELD, "   ").is_err());
        assert!(validate_display_name(FIELD, &"a".repeat(MAX_DISPLAY_NAME + 1)).is_err());
        assert!(validate_display_name(FIELD, "line\nbreak").is_err());
    }

    #[test]
    fn a_tenant_name_is_trimmed_and_checked() {
        assert_eq!(
            validate_tenant_name(FIELD, "  acme  ").as_deref(),
            Ok("acme")
        );
        assert_eq!(
            validate_tenant_name(FIELD, "acme-1").as_deref(),
            Ok("acme-1")
        );
        assert!(validate_tenant_name(FIELD, "").is_err());
        assert!(validate_tenant_name(FIELD, "1acme").is_err());
        assert!(validate_tenant_name(FIELD, "-acme").is_err());
        assert!(validate_tenant_name(FIELD, "Acme").is_err());
        assert!(validate_tenant_name(FIELD, "acme_1").is_err());
        assert!(validate_tenant_name(FIELD, "with space").is_err());
        assert!(validate_tenant_name(FIELD, "platform").is_err());
        assert!(validate_tenant_name(FIELD, "PLATFORM").is_err());
        assert!(validate_tenant_name(FIELD, &"a".repeat(MAX_TENANT_NAME + 1)).is_err());
        assert!(validate_tenant_name(FIELD, &"a".repeat(MAX_TENANT_NAME)).is_ok());
    }

    #[test]
    fn a_token_name_is_trimmed_and_checked() {
        assert_eq!(validate_token_name(FIELD, "  ci  ").as_deref(), Ok("ci"));
        assert!(validate_token_name(FIELD, "").is_err());
    }

    #[test]
    fn a_secret_name_is_trimmed_and_checked() {
        assert_eq!(
            validate_secret_name(FIELD, "  repo.main  ").as_deref(),
            Ok("repo.main")
        );
        assert_eq!(
            validate_secret_name(FIELD, "s3_key-1").as_deref(),
            Ok("s3_key-1")
        );
        assert!(validate_secret_name(FIELD, "").is_err());
        assert!(validate_secret_name(FIELD, "Upper").is_err());
        assert!(validate_secret_name(FIELD, "with space").is_err());
        assert!(validate_secret_name(FIELD, "semi;colon").is_err());
        assert!(validate_secret_name(FIELD, &"a".repeat(MAX_SECRET_NAME + 1)).is_err());
        assert!(validate_secret_name(FIELD, &"a".repeat(MAX_SECRET_NAME)).is_ok());
    }

    #[test]
    fn a_secret_value_holds_one_to_64_kib() {
        assert!(validate_secret_value(FIELD, "x").is_ok());
        assert!(validate_secret_value(FIELD, &"x".repeat(MAX_SECRET_VALUE)).is_ok());
        assert!(validate_secret_value(FIELD, "").is_err());
        assert!(validate_secret_value(FIELD, &"x".repeat(MAX_SECRET_VALUE + 1)).is_err());
    }

    #[test]
    fn a_repository_name_is_trimmed_and_checked() {
        assert_eq!(
            validate_repository_name(FIELD, "  s3-prod.main  ").as_deref(),
            Ok("s3-prod.main")
        );
        assert!(validate_repository_name(FIELD, "").is_err());
        assert!(validate_repository_name(FIELD, "Upper").is_err());
        assert!(validate_repository_name(FIELD, "with space").is_err());
        assert!(validate_repository_name(FIELD, &"a".repeat(MAX_REPOSITORY_NAME)).is_ok());
        assert!(validate_repository_name(FIELD, &"a".repeat(MAX_REPOSITORY_NAME + 1)).is_err());
    }

    #[test]
    fn a_record_name_is_free_text() {
        for name in [
            "linux-logs",
            "Ночной бэкап",
            "Backup of passwords db",
            "daily 📦 backup",
            "  padded  ",
            "a.b_c-d",
        ] {
            assert!(validate_record_name(FIELD, name).is_ok(), "{name}");
        }
        assert_eq!(
            validate_record_name(FIELD, "  Ночной бэкап  ").as_deref(),
            Ok("Ночной бэкап")
        );
        assert!(validate_record_name(FIELD, &"я".repeat(MAX_RECORD_NAME)).is_ok());
        assert_eq!(
            validate_record_name(FIELD, &"я".repeat(MAX_RECORD_NAME + 1)),
            Err(ValidationError::new(FIELD, Reason::TooLong))
        );
        for empty in ["", "   ", "\u{3000}"] {
            assert_eq!(
                validate_record_name(FIELD, empty),
                Err(ValidationError::new(FIELD, Reason::Empty))
            );
        }
        for bad in [
            "line\nbreak",
            "tab\there",
            "nul\0",
            "bidi \u{202E}override",
            "isolate \u{2066}x",
            "zero\u{200B}width",
            "sep\u{2028}arator",
            "del\u{7f}",
        ] {
            assert_eq!(
                validate_record_name(FIELD, bad),
                Err(ValidationError::new(FIELD, Reason::InvalidCharacter)),
                "{bad:?}"
            );
        }
    }

    /// The web UI runs the same vectors in `ui/src/lib/names.test.ts`, so the hints and the checks
    /// of the forms cannot drift from this rule.
    #[test]
    fn fr_pf_01_the_name_vectors_match_the_ui() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/name-rules.json"))
                .expect("the vectors are JSON");
        for (kind, expected) in [
            ("valid", None),
            ("empty", Some(Reason::Empty)),
            ("invalid_character", Some(Reason::InvalidCharacter)),
            ("too_long", Some(Reason::TooLong)),
        ] {
            let names = vectors[kind].as_array().expect("a list of names");
            assert!(!names.is_empty(), "{kind}");
            for name in names {
                let name = name.as_str().expect("a string");
                let verdict = validate_record_name(FIELD, name).err().map(|e| e.reason);
                assert_eq!(verdict, expected, "{kind}: {name:?}");
            }
        }
    }

    #[test]
    fn an_endpoint_is_an_absolute_url() {
        assert_eq!(
            validate_endpoint(FIELD, "  https://s3.example.net:9000  ").as_deref(),
            Ok("https://s3.example.net:9000")
        );
        assert!(validate_endpoint(FIELD, "http://rest.example.net/main").is_ok());
        assert!(validate_endpoint(FIELD, "").is_err());
        assert!(validate_endpoint(FIELD, "s3.example.net").is_err());
        assert!(validate_endpoint(FIELD, "ftp://s3.example.net").is_err());
        assert!(validate_endpoint(FIELD, "https://").is_err());
        // The endpoint holds no user information, no query and no fragment.
        assert!(validate_endpoint(FIELD, "https://u:p@h.example.net").is_err());
        assert!(validate_endpoint(FIELD, "https://h.example.net?x=1").is_err());
        assert!(validate_endpoint(FIELD, "https://h.example.net#frag").is_err());
    }

    #[test]
    fn a_rest_username_has_no_colon() {
        assert_eq!(
            validate_rest_username(FIELD, "  backup  "),
            Ok(Some("backup".to_owned()))
        );
        assert_eq!(validate_rest_username(FIELD, "   "), Ok(None));
        assert!(validate_rest_username(FIELD, "user:name").is_err());
        assert!(validate_rest_username(FIELD, "user\nname").is_err());
        assert!(validate_rest_username(FIELD, &"u".repeat(MAX_REST_USERNAME + 1)).is_err());
    }

    #[test]
    fn a_bucket_follows_the_naming_rules() {
        assert_eq!(
            validate_bucket(FIELD, "  backups-prod  ").as_deref(),
            Ok("backups-prod")
        );
        assert!(validate_bucket(FIELD, "backups.prod").is_ok());
        assert!(validate_bucket(FIELD, "ab").is_err());
        assert!(validate_bucket(FIELD, "-backups").is_err());
        assert!(validate_bucket(FIELD, "backups-").is_err());
        assert!(validate_bucket(FIELD, "Backups").is_err());
        assert!(validate_bucket(FIELD, "back..ups").is_err());
        assert!(validate_bucket(FIELD, &"a".repeat(MAX_BUCKET + 1)).is_err());
    }

    #[test]
    fn a_s3_prefix_is_optional_and_has_no_leading_slash() {
        assert_eq!(validate_s3_prefix(FIELD, "   ").ok().flatten(), None);
        assert_eq!(
            validate_s3_prefix(FIELD, " snapshots/prod ").ok().flatten(),
            Some("snapshots/prod".to_owned())
        );
        assert!(validate_s3_prefix(FIELD, "/snapshots").is_err());
        assert!(validate_s3_prefix(FIELD, "a/../b").is_err());
        assert!(validate_s3_prefix(FIELD, "a//b").is_err());
    }

    #[test]
    fn a_local_path_is_absolute() {
        assert_eq!(
            validate_local_path(FIELD, "  /mnt/backup/restic  ").as_deref(),
            Ok("/mnt/backup/restic")
        );
        assert!(validate_local_path(FIELD, "C:\\backup\\restic").is_ok());
        assert!(validate_local_path(FIELD, "").is_err());
        assert!(validate_local_path(FIELD, "relative/path").is_err());
        // A UNC path is not accepted as an absolute path.
        assert!(validate_local_path(FIELD, "\\\\server\\share").is_err());
        // A `..` segment and an empty segment are refused.
        assert!(validate_local_path(FIELD, "/mnt/../etc").is_err());
        assert!(validate_local_path(FIELD, "/mnt//backup").is_err());
        assert!(validate_local_path(FIELD, "C:\\a\\..\\b").is_err());
        assert!(validate_local_path(FIELD, "{{param.backup_dir}}").is_err());
    }

    #[test]
    fn fr_pf_10_a_profile_path_takes_its_root_from_a_leading_variable() {
        assert!(validate_profile_path(FIELD, "{{param.backup_dir}}").is_ok());
        assert!(validate_profile_path(FIELD, "{{param.backup_dir}}/daily").is_ok());
        assert!(validate_profile_path(FIELD, "/srv/{{param.site}}").is_ok());
        assert!(validate_profile_path(FIELD, "data/{{param.site}}").is_err());
        assert!(validate_profile_path(FIELD, "{{param.backup_dir}}/../etc").is_err());
        assert!(validate_profile_path(FIELD, "{{param.backup_dir}}//daily").is_err());
    }

    #[test]
    fn an_expiry_is_in_the_future_and_within_two_years() {
        let now = OffsetDateTime::now_utc();
        assert!(validate_expiry(FIELD, now + time::Duration::days(1), now).is_ok());
        assert!(validate_expiry(FIELD, now - time::Duration::days(1), now).is_err());
        assert!(validate_expiry(FIELD, now + time::Duration::days(2 * 365 + 1), now).is_err());
    }
}

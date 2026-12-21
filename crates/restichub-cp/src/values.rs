//! The identifiers and the times in the text form of the API.

use std::str::FromStr;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::error::ApiError;
use crate::validation::Reason;

/// An identifier type parses as its UUID; blanks around the value are not part of it.
pub fn parse_id<T>(field: &str, value: &str) -> Result<T, ApiError>
where
    T: FromStr<Err = uuid::Error>,
{
    value.trim().parse().map_err(|error: uuid::Error| {
        ApiError::invalid_field_cause(field, Reason::InvalidFormat, error.to_string())
    })
}

/// A blank value means the same as an absent one.
pub fn parse_optional_id<T>(field: &str, value: Option<&str>) -> Result<Option<T>, ApiError>
where
    T: FromStr<Err = uuid::Error>,
{
    value
        .filter(|value| !value.trim().is_empty())
        .map(|value| parse_id(field, value))
        .transpose()
}

pub fn parse_time(field: &str, value: Option<&str>) -> Result<Option<OffsetDateTime>, ApiError> {
    value
        .map(|text| {
            OffsetDateTime::parse(text, &Rfc3339).map_err(|cause| {
                ApiError::invalid_field_cause(field, Reason::InvalidFormat, cause.to_string())
            })
        })
        .transpose()
}

pub fn format_time(value: OffsetDateTime) -> String {
    value.format(&Rfc3339).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests {
    use restichub_db::AgentId;
    use time::macros::datetime;

    use super::{format_time, parse_id, parse_optional_id, parse_time};

    #[test]
    fn an_identifier_parses_without_its_blanks() {
        let id = AgentId::new();
        assert_eq!(parse_id("id", &format!(" {id} ")).ok(), Some(id));
        assert!(parse_id::<AgentId>("id", "nope").is_err());
        assert!(parse_id::<AgentId>("id", "").is_err());
    }

    #[test]
    fn a_blank_optional_identifier_is_absent() {
        for value in [None, Some(""), Some("  ")] {
            let parsed = parse_optional_id::<AgentId>("agent_id", value);
            assert!(matches!(parsed, Ok(None)), "{value:?}");
        }
        assert!(parse_optional_id::<AgentId>("agent_id", Some("nope")).is_err());
    }

    #[test]
    fn a_time_round_trips() {
        let time = datetime!(2026-10-12 10:00 UTC);
        let text = format_time(time);
        assert_eq!(text, "2026-10-12T10:00:00Z");
        assert_eq!(parse_time("from", Some(&text)).ok(), Some(Some(time)));
        assert!(parse_time("from", Some("yesterday")).is_err());
    }
}

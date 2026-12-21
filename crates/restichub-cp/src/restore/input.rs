use restichub_db::restore::{LsRequest, OverwriteMode, RestoreRequest};
use restichub_proto::validate::{MAX_LS_LIMIT, has_forbidden, is_absolute_path};
use serde::Deserialize;
use utoipa::ToSchema;

use super::DEFAULT_PAGE;
use crate::error::ApiError;
use crate::validation::Reason;

const MAX_FILTER_ITEMS: usize = 32;

const MAX_FILTER_CHARS: usize = 1_024;

const MAX_PATTERNS: usize = 256;

const MAX_PATH_CHARS: usize = 4_096;

const MAX_OFFSET: u64 = 100_000_000;

/// Filters of a `snapshots` job. restic applies each of them.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotsQuery {
    /// The agent that reads the repository. An absent value uses the maintenance agent.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// Names of the machines whose snapshots stay in the list. Empty keeps all.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Labels that every kept snapshot carries. Empty keeps all.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Directories that a kept snapshot must have backed up. Empty keeps all.
    #[serde(default)]
    pub paths: Vec<String>,
}

/// Window of a tree page: one directory, one offset and one limit.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LsQueryRequest {
    /// The agent that reads the repository. An absent value uses the maintenance agent.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// The identifier of one snapshot: 8 to 64 lower-case hexadecimal characters. `latest` moves
    /// between two reads, so the call refuses it.
    pub snapshot_id: String,
    /// The directory in the snapshot. Empty or `/` means the root.
    #[serde(default)]
    pub path: String,
    /// The number of entries to skip. Entries are sorted by name as restic prints them.
    #[serde(default)]
    pub offset: u64,
    /// The most entries in the page, up to 5000. Zero means 1000.
    #[serde(default)]
    pub limit: u64,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreBody {
    /// The agent that writes the files. An absent value uses the maintenance agent. A repository
    /// with a local path needs its maintenance agent, because the data stays on that host.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// The identifier of one snapshot: 8 to 64 lower-case hexadecimal characters. `latest` moves
    /// between two reads, so the call refuses it.
    pub snapshot_id: String,
    /// Restore only the paths that match. Empty means the whole snapshot. restic accepts either
    /// this list or `excludes`, not both.
    #[serde(default)]
    pub includes: Vec<String>,
    /// Skip the paths that match. Not allowed together with `includes`.
    #[serde(default)]
    pub excludes: Vec<String>,
    /// An absolute directory on the agent that writes the files. It must lie inside one of the
    /// roots that the agent reports in its `restore_roots`, and the agent refuses its own files.
    pub target: String,
    /// What to do with a file that exists in the target.
    pub overwrite: OverwriteMode,
    /// Check the restore and write no file. The summary still counts the files.
    #[serde(default)]
    pub dry_run: bool,
    /// Read the restored files again and compare them with the snapshot. restic refuses it with
    /// `dry_run`.
    #[serde(default)]
    pub verify: bool,
}

/// Validates the values of one filter of a snapshot request. A tag follows the step validation.
pub(super) fn checked_list(
    field: &'static str,
    values: &[String],
    tags: bool,
) -> Result<Vec<String>, ApiError> {
    if values.len() > MAX_FILTER_ITEMS {
        return Err(ApiError::invalid_field(field, Reason::TooLong));
    }
    for value in values {
        if value.chars().count() > MAX_FILTER_CHARS {
            return Err(ApiError::invalid_field(field, Reason::TooLong));
        }
        let bad_tag = tags && (value.is_empty() || value.contains(',') || value.trim() != value);
        if has_forbidden(value) || bad_tag {
            return Err(ApiError::invalid_field(field, Reason::InvalidFormat));
        }
    }
    Ok(values.to_vec())
}

fn checked_snapshot(value: &str) -> Result<String, ApiError> {
    let valid = matches!(value.len(), 8..=64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if valid {
        Ok(value.to_owned())
    } else {
        Err(ApiError::invalid_field(
            "snapshot_id",
            Reason::InvalidFormat,
        ))
    }
}

fn checked_patterns(field: &'static str, values: &[String]) -> Result<Vec<String>, ApiError> {
    if values.len() > MAX_PATTERNS {
        return Err(ApiError::invalid_field(field, Reason::TooLong));
    }
    for value in values {
        if value.is_empty() {
            return Err(ApiError::invalid_field(field, Reason::Empty));
        }
        if value.chars().count() > MAX_PATH_CHARS {
            return Err(ApiError::invalid_field(field, Reason::TooLong));
        }
        if has_forbidden(value) {
            return Err(ApiError::invalid_field(field, Reason::InvalidCharacter));
        }
    }
    Ok(values.to_vec())
}

pub(super) fn checked_ls(body: &LsQueryRequest) -> Result<LsRequest, ApiError> {
    let snapshot_id = checked_snapshot(&body.snapshot_id)?;
    let path = body.path.trim();
    if path.chars().count() > MAX_PATH_CHARS {
        return Err(ApiError::invalid_field("path", Reason::TooLong));
    }
    if has_forbidden(path) {
        return Err(ApiError::invalid_field("path", Reason::InvalidCharacter));
    }
    if body.limit > MAX_LS_LIMIT {
        return Err(ApiError::invalid_field("limit", Reason::TooLong));
    }
    if body.offset > MAX_OFFSET {
        return Err(ApiError::invalid_field("offset", Reason::TooLong));
    }
    Ok(LsRequest {
        snapshot_id,
        // The root is the empty path in the request and in the stored copy.
        path: if path == "/" {
            String::new()
        } else {
            path.to_owned()
        },
        offset: body.offset,
        limit: if body.limit == 0 {
            DEFAULT_PAGE
        } else {
            body.limit
        },
    })
}

pub(super) fn checked_restore(body: &RestoreBody) -> Result<RestoreRequest, ApiError> {
    let snapshot_id = checked_snapshot(&body.snapshot_id)?;
    let target = body.target.trim();
    if target.is_empty() {
        return Err(ApiError::invalid_field("target", Reason::Empty));
    }
    if target.chars().count() > MAX_PATH_CHARS {
        return Err(ApiError::invalid_field("target", Reason::TooLong));
    }
    if has_forbidden(target) || !is_absolute_path(target) {
        return Err(ApiError::invalid_field("target", Reason::InvalidFormat));
    }
    let includes = checked_patterns("includes", &body.includes)?;
    let excludes = checked_patterns("excludes", &body.excludes)?;
    // restic refuses both lists in one restore.
    if !includes.is_empty() && !excludes.is_empty() {
        return Err(ApiError::invalid_field("excludes", Reason::InvalidBody));
    }
    // restic stops with "--dry-run and --verify are mutually exclusive".
    if body.dry_run && body.verify {
        return Err(ApiError::invalid_field("verify", Reason::InvalidBody));
    }
    Ok(RestoreRequest {
        snapshot_id,
        includes,
        excludes,
        target: target.to_owned(),
        overwrite: body.overwrite,
        dry_run: body.dry_run,
        verify: body.verify,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    fn restore(target: &str) -> RestoreBody {
        RestoreBody {
            agent_id: None,
            snapshot_id: "0123abcd".to_owned(),
            includes: Vec::new(),
            excludes: Vec::new(),
            target: target.to_owned(),
            overwrite: OverwriteMode::Never,
            dry_run: false,
            verify: false,
        }
    }

    #[test]
    fn fr_rs_04_a_restore_target_is_an_absolute_path() {
        assert!(checked_restore(&restore("/srv/restore")).is_ok());
        assert!(checked_restore(&restore("C:\\Restore")).is_ok());
        for bad in ["", "restore", "../etc", "-x", "/srv/\nrestore"] {
            assert!(checked_restore(&restore(bad)).is_err(), "{bad:?}");
        }
        let mut both = restore("/srv/restore");
        both.includes = vec!["/srv".to_owned()];
        both.excludes = vec!["*.log".to_owned()];
        assert!(checked_restore(&both).is_err(), "restic refuses both lists");
        let mut both_modes = restore("/srv/restore");
        both_modes.dry_run = true;
        both_modes.verify = true;
        assert!(
            checked_restore(&both_modes).is_err(),
            "restic refuses a dry run with verify"
        );
    }

    #[test]
    fn fr_pr_10_a_snapshot_identifier_is_hexadecimal_and_never_latest() {
        for good in ["0123abcd", &"a".repeat(64)] {
            assert!(checked_snapshot(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "latest",
            "0123abcd:/etc",
            "--dry-run",
            "ABCDEF12",
            "0123abc",
            &"a".repeat(65),
            "latest ",
        ] {
            assert!(checked_snapshot(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn ac_rs_02_a_page_names_a_bounded_window() {
        let body = |offset, limit| LsQueryRequest {
            agent_id: None,
            snapshot_id: "0123abcd".to_owned(),
            path: "/".to_owned(),
            offset,
            limit,
        };
        let request = checked_ls(&body(0, 0)).expect("a default page");
        assert_eq!(request.limit, DEFAULT_PAGE);
        assert_eq!(request.path, "", "the root is the empty path");
        assert!(checked_ls(&body(0, MAX_LS_LIMIT + 1)).is_err());
        assert!(checked_ls(&body(MAX_OFFSET + 1, 10)).is_err());
    }
}

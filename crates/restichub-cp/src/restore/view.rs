use restichub_db::jobs::Job;
use restichub_db::restore::{self as restore_repo, LsRequest, SnapshotsRequest};
use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::ToSchema;

use crate::browse::{
    BrowseState, NodeItem, SnapshotItem, StoredPage, StoredSnapshots, error_code_of, state_of,
};
use crate::error::ApiError;
use crate::values::format_time;

/// Result of a snapshot list request, with the state of its job.
#[derive(Debug, Serialize, ToSchema)]
pub struct SnapshotsView {
    pub state: BrowseState,
    /// Null when the state is `empty`.
    pub job_id: Option<String>,
    /// The agent that read the repository. Null when the state is `empty`.
    pub agent_id: Option<String>,
    /// Null unless the state is `done`.
    #[schema(format = DateTime)]
    pub fetched_at: Option<String>,
    /// How old the list is, in whole seconds. Null unless the state is `done`.
    pub age_seconds: Option<i64>,
    /// True when the agent dropped the oldest snapshots to fit a result.
    pub truncated: bool,
    /// The filters that the job applied. Empty lists mean no filter.
    pub hosts: Vec<String>,
    pub tags: Vec<String>,
    pub paths: Vec<String>,
    /// A stable code that the user interface translates. Set when the state is `failed`.
    pub error_code: Option<String>,
    pub snapshots: Vec<SnapshotItem>,
}

/// Result of a tree page request, with the state of its job.
#[derive(Debug, Serialize, ToSchema)]
pub struct LsView {
    pub state: BrowseState,
    pub job_id: String,
    pub snapshot_id: String,
    /// The directory. Empty for the root.
    pub path: String,
    pub offset: u64,
    pub limit: u64,
    /// Null unless the state is `done`.
    #[schema(format = DateTime)]
    pub fetched_at: Option<String>,
    /// True when a stored page answered the request and no job ran.
    pub cached: bool,
    /// True when the directory has no entry after this page.
    pub last: bool,
    /// Start of the page that follows, to send as `offset` of the next request. Null on the last page.
    pub next_offset: Option<u64>,
    /// A stable code that the user interface translates. Set when the state is `failed`.
    pub error_code: Option<String>,
    pub nodes: Vec<NodeItem>,
}

pub(super) fn within(
    item: &SnapshotItem,
    from: Option<OffsetDateTime>,
    to: Option<OffsetDateTime>,
) -> bool {
    if from.is_none() && to.is_none() {
        return true;
    }
    let Some(time) = item
        .time
        .as_deref()
        .and_then(|text| OffsetDateTime::parse(text, &Rfc3339).ok())
    else {
        return false;
    };
    from.is_none_or(|from| time >= from) && to.is_none_or(|to| time <= to)
}

pub(super) fn snapshots_view(
    job: Option<&Job>,
    request: Option<&SnapshotsRequest>,
    listing: Option<&restore_repo::Listing>,
    window: (Option<OffsetDateTime>, Option<OffsetDateTime>),
    now: OffsetDateTime,
) -> Result<SnapshotsView, ApiError> {
    let stored = listing
        .map(|listing| serde_json::from_value::<StoredSnapshots>(listing.payload.clone()))
        .transpose()
        .map_err(|error| ApiError::internal(format!("the stored list is not valid: {error}")))?;
    let state = match (job, &stored) {
        (Some(job), _) => state_of(job, stored.is_some()),
        (None, Some(_)) => BrowseState::Done,
        (None, None) => BrowseState::Empty,
    };
    let done = state == BrowseState::Done;
    let (truncated, snapshots) = stored.map_or((false, Vec::new()), |stored| {
        let kept = stored
            .snapshots
            .into_iter()
            .filter(|item| within(item, window.0, window.1))
            .collect();
        (stored.truncated, kept)
    });
    let filters = request.cloned().unwrap_or_default();
    Ok(SnapshotsView {
        state,
        job_id: listing
            .map(|listing| listing.job_id.to_string())
            .or_else(|| job.map(|job| job.id.to_string())),
        agent_id: job.map(|job| job.agent_id.to_string()),
        fetched_at: listing.filter(|_| done).map(|l| format_time(l.created_at)),
        age_seconds: listing
            .filter(|_| done)
            .map(|l| (now - l.created_at).whole_seconds().max(0)),
        truncated,
        hosts: filters.hosts,
        tags: filters.tags,
        paths: filters.paths,
        error_code: job
            .filter(|_| state == BrowseState::Failed)
            .and_then(error_code_of),
        snapshots,
    })
}

pub(super) fn ls_view(
    job: Option<&Job>,
    request: &LsRequest,
    listing: Option<&restore_repo::Listing>,
    cached: bool,
) -> Result<LsView, ApiError> {
    let stored = listing
        .map(|listing| serde_json::from_value::<StoredPage>(listing.payload.clone()))
        .transpose()
        .map_err(|error| ApiError::internal(format!("the stored page is not valid: {error}")))?;
    let state = match (job, &stored) {
        (Some(job), _) => state_of(job, stored.is_some()),
        (None, Some(_)) => BrowseState::Done,
        (None, None) => BrowseState::Pending,
    };
    let (last, nodes) = stored.map_or((false, Vec::new()), |stored| (stored.last, stored.nodes));
    let next_offset = (!last && state == BrowseState::Done)
        .then(|| request.offset + u64::try_from(nodes.len()).unwrap_or(0));
    Ok(LsView {
        state,
        job_id: listing
            .map(|listing| listing.job_id.to_string())
            .or_else(|| job.map(|job| job.id.to_string()))
            .unwrap_or_default(),
        snapshot_id: request.snapshot_id.clone(),
        path: request.path.clone(),
        offset: request.offset,
        limit: request.limit,
        fetched_at: listing.map(|listing| format_time(listing.created_at)),
        cached,
        last,
        next_offset,
        error_code: job
            .filter(|_| state == BrowseState::Failed)
            .and_then(error_code_of),
        nodes,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use crate::values::parse_time;

    #[test]
    fn ac_rs_01_a_date_window_keeps_the_snapshots_inside_it() {
        let item = |time: Option<&str>| SnapshotItem {
            id: "a".repeat(64),
            short_id: "aaaaaaaa".to_owned(),
            time: time.map(str::to_owned),
            hostname: String::new(),
            username: String::new(),
            tags: Vec::new(),
            paths: Vec::new(),
            program_version: String::new(),
            total_files: None,
            total_bytes: None,
        };
        let from = parse_time("from", Some("2026-01-02T00:00:00Z")).expect("the time parses");
        let to = parse_time("to", Some("2026-01-03T00:00:00Z")).expect("the time parses");
        assert!(within(&item(Some("2026-01-02T12:00:00Z")), from, to));
        assert!(!within(&item(Some("2026-01-01T12:00:00Z")), from, to));
        assert!(!within(&item(Some("2026-01-04T12:00:00Z")), from, to));
        assert!(!within(&item(None), from, to));
        assert!(within(&item(None), None, None));
    }
}

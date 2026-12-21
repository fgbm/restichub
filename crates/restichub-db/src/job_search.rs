//! The filtered, sorted and paged job list (FR-SC-09, FR-UI-01).
//!
//! The list filters, sorts and pages on the server, so a tenant with a long history reads one page
//! (ADR-0009). The browse jobs of the Restore screen (`snapshots` and `ls`) are internal and stay
//! out.

use time::OffsetDateTime;
use uuid::Uuid;

use crate::DbError;
use crate::agent_search::search_pattern;
use crate::enums::{JobKind, JobStatus};
use crate::ids::{AgentId, JobId, PlanId, RepositoryId};
use crate::jobs::job_columns;
use crate::queue::{DetailRow, JobDetail, MAX_PAGE_LIMIT};
use crate::tx::TenantTx;

/// A list counts at most this many rows, so a long history does not make each page read all of it.
pub const COUNT_LIMIT: i64 = 10_000;

/// The rows that the list holds. An empty vector does not narrow the list.
#[derive(Debug, Clone, Default)]
pub struct JobFilter {
    pub plan_ids: Vec<PlanId>,
    pub repository_ids: Vec<RepositoryId>,
    pub agent_ids: Vec<AgentId>,
    pub kinds: Vec<JobKind>,
    pub status: Option<JobStatus>,
    pub group: Option<JobGroup>,
    /// A part of the plan, host or repository name, in any case.
    pub search: Option<String>,
    /// Both creation bounds are inclusive.
    pub created_from: Option<OffsetDateTime>,
    pub created_to: Option<OffsetDateTime>,
}

/// A status tab of the list. The groups do not overlap; a queued or sent job, a cancelled job and
/// an expired job are in none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobGroup {
    Running,
    /// Failed or dead letter, without the cancelled jobs, as the dashboard counts them.
    Failed,
    /// Succeeded without warnings.
    Succeeded,
    SucceededWithWarnings,
}

impl JobGroup {
    pub const ALL: [Self; 4] = [
        Self::Running,
        Self::Failed,
        Self::Succeeded,
        Self::SucceededWithWarnings,
    ];

    fn condition(self) -> &'static str {
        match self {
            Self::Running => " AND j.status = 'running'",
            Self::Failed => {
                " AND j.status IN ('failed', 'dead_letter') \
                  AND j.result_code IS DISTINCT FROM 'cancelled'"
            }
            Self::Succeeded => {
                " AND j.status = 'succeeded' \
                  AND j.result_code IS DISTINCT FROM 'succeeded_with_warnings'"
            }
            Self::SucceededWithWarnings => {
                " AND j.status = 'succeeded' AND j.result_code = 'succeeded_with_warnings'"
            }
        }
    }
}

/// The column that orders the list. Each order ends with the identifier, so a page is stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobSort {
    #[default]
    Created,
    Started,
    Finished,
    Duration,
    Status,
    Plan,
    Host,
}

/// The keyset cursor of the default order. It orders by `(created_at, id)`, newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobCursor {
    pub created_at: OffsetDateTime,
    pub id: JobId,
}

/// Where the page starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobWindow {
    Offset(i64),
    After(JobCursor),
}

#[derive(Debug, Clone)]
pub struct JobQuery<'a> {
    pub filter: &'a JobFilter,
    pub sort: JobSort,
    pub descending: bool,
    pub window: JobWindow,
    /// Clamped to [`MAX_PAGE_LIMIT`].
    pub limit: i64,
}

#[derive(Debug, Clone)]
pub struct JobSearchResult {
    pub jobs: Vec<JobDetail>,
    pub has_more: bool,
}

/// A number of rows that a count read only up to [`COUNT_LIMIT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CappedCount {
    pub count: i64,
    pub capped: bool,
}

impl CappedCount {
    /// `counted` is the result of a count that stops after `COUNT_LIMIT + 1` rows.
    pub fn of(counted: i64) -> Self {
        Self {
            count: counted.min(COUNT_LIMIT),
            capped: counted > COUNT_LIMIT,
        }
    }
}

// The binds are the same in each query: $1 plans, $2 repositories, $3 agents, $4 kinds, $5 status,
// $6 the first and $7 the last creation time, then the plans $8, the agents $9 and the repositories
// $10 whose name matches the search. The search binds identifiers and not a subquery: PostgreSQL
// combines the three indexes only for values that it knows when it makes the plan.
macro_rules! filter_sql {
    () => {
        " WHERE j.kind NOT IN ('snapshots', 'ls') \
            AND (cardinality($1::uuid[]) = 0 OR j.plan_id = ANY($1)) \
            AND (cardinality($2::uuid[]) = 0 OR j.repository_id = ANY($2)) \
            AND (cardinality($3::uuid[]) = 0 OR j.agent_id = ANY($3)) \
            AND (cardinality($4::text[]) = 0 OR j.kind = ANY($4)) \
            AND ($5::text IS NULL OR j.status = $5) \
            AND ($6::timestamptz IS NULL OR j.created_at >= $6) \
            AND ($7::timestamptz IS NULL OR j.created_at <= $7) \
            AND ($8::uuid[] IS NULL OR j.plan_id = ANY($8) OR j.agent_id = ANY($9::uuid[]) \
                 OR j.repository_id = ANY($10::uuid[]))"
    };
}

macro_rules! joins_sql {
    () => {
        " FROM jobs j \
          LEFT JOIN plans p ON p.tenant_id = j.tenant_id AND p.id = j.plan_id \
          LEFT JOIN agents a ON a.tenant_id = j.tenant_id AND a.id = j.agent_id \
          LEFT JOIN repositories r ON r.tenant_id = j.tenant_id AND r.id = j.repository_id"
    };
}

fn order_sql(sort: JobSort, descending: bool) -> String {
    let dir = if descending { "DESC" } else { "ASC" };
    match sort {
        JobSort::Created => format!("j.created_at {dir}, j.id {dir}"),
        JobSort::Started => format!("j.started_at {dir} NULLS LAST, j.created_at DESC, j.id DESC"),
        JobSort::Finished => {
            format!("j.finished_at {dir} NULLS LAST, j.created_at DESC, j.id DESC")
        }
        JobSort::Duration => {
            format!("(j.finished_at - j.started_at) {dir} NULLS LAST, j.created_at DESC, j.id DESC")
        }
        JobSort::Status => format!("j.status {dir}, j.created_at DESC, j.id DESC"),
        JobSort::Plan => format!("lower(p.name) {dir} NULLS LAST, j.created_at DESC, j.id DESC"),
        JobSort::Host => {
            format!("lower(a.hostname) {dir} NULLS LAST, j.created_at DESC, j.id DESC")
        }
    }
}

struct Binds {
    plans: Vec<Uuid>,
    repositories: Vec<Uuid>,
    agents: Vec<Uuid>,
    kinds: Vec<&'static str>,
    status: Option<&'static str>,
    created_from: Option<OffsetDateTime>,
    created_to: Option<OffsetDateTime>,
    named: Option<NameMatches>,
}

#[derive(sqlx::FromRow)]
struct NameMatches {
    plans: Vec<Uuid>,
    agents: Vec<Uuid>,
    repositories: Vec<Uuid>,
}

impl NameMatches {
    fn is_empty(&self) -> bool {
        self.plans.is_empty() && self.agents.is_empty() && self.repositories.is_empty()
    }
}

impl Binds {
    /// Prepares the transaction and the binds. `None` when no name matches the search, so the list
    /// is empty.
    async fn read(tx: &mut TenantTx<'_>, filter: &JobFilter) -> Result<Option<Self>, DbError> {
        // A generic plan keeps the conditions of the filters that are not set, and these
        // conditions hide the indexes of the ones that are.
        tx.force_custom_plan().await?;
        let named = match &filter.search {
            Some(search) => {
                let named = name_matches(tx, search).await?;
                if named.is_empty() {
                    return Ok(None);
                }
                Some(named)
            }
            None => None,
        };
        Ok(Some(Self {
            plans: filter.plan_ids.iter().map(|id| id.as_uuid()).collect(),
            repositories: filter
                .repository_ids
                .iter()
                .map(|id| id.as_uuid())
                .collect(),
            agents: filter.agent_ids.iter().map(|id| id.as_uuid()).collect(),
            kinds: filter.kinds.iter().map(|kind| kind.as_str()).collect(),
            status: filter.status.map(JobStatus::as_str),
            created_from: filter.created_from,
            created_to: filter.created_to,
            named,
        }))
    }
}

async fn name_matches(tx: &mut TenantTx<'_>, search: &str) -> Result<NameMatches, DbError> {
    sqlx::query_as::<_, NameMatches>(
        "SELECT ARRAY(SELECT id FROM plans WHERE name ILIKE $1) AS plans, \
                ARRAY(SELECT id FROM agents WHERE hostname ILIKE $1) AS agents, \
                ARRAY(SELECT id FROM repositories WHERE name ILIKE $1) AS repositories",
    )
    .bind(search_pattern(search))
    .fetch_one(tx.as_conn())
    .await
    .map_err(DbError::Query)
}

macro_rules! bind_filter {
    ($query:expr, $bound:expr) => {
        $query
            .bind(&$bound.plans)
            .bind(&$bound.repositories)
            .bind(&$bound.agents)
            .bind(&$bound.kinds)
            .bind($bound.status)
            .bind($bound.created_from)
            .bind($bound.created_to)
            .bind($bound.named.as_ref().map(|named| &named.plans))
            .bind($bound.named.as_ref().map(|named| &named.agents))
            .bind($bound.named.as_ref().map(|named| &named.repositories))
    };
}

/// Reads one page of the jobs that match the filter.
pub async fn search(
    tx: &mut TenantTx<'_>,
    query: &JobQuery<'_>,
) -> Result<JobSearchResult, DbError> {
    let limit = query.limit.clamp(1, MAX_PAGE_LIMIT);
    let filter = query.filter;
    let Some(bound) = Binds::read(tx, filter).await? else {
        return Ok(JobSearchResult {
            jobs: Vec::new(),
            has_more: false,
        });
    };
    let (offset, after_time, after_id) = match query.window {
        JobWindow::Offset(offset) => (offset.max(0), None, None),
        JobWindow::After(cursor) => (0, Some(cursor.created_at), Some(cursor.id)),
    };
    let sql = format!(
        "SELECT {columns}, p.name AS plan_name, a.hostname AS agent_hostname, \
                r.name AS repository_name {joins} {filter}{group} \
           AND ($11::timestamptz IS NULL OR (j.created_at, j.id) < ($11, $12)) \
         ORDER BY {order} LIMIT $13 OFFSET $14",
        columns = job_columns!("j."),
        joins = joins_sql!(),
        filter = filter_sql!(),
        group = filter.group.map_or("", JobGroup::condition),
        order = order_sql(query.sort, query.descending),
    );
    let rows = bind_filter!(
        sqlx::query_as::<_, DetailRow>(sqlx::AssertSqlSafe(sql)),
        bound
    )
    .bind(after_time)
    .bind(after_id)
    .bind(limit + 1)
    .bind(offset)
    .fetch_all(tx.as_conn())
    .await
    .map_err(DbError::Query)?;
    let has_more = rows.len() as i64 > limit;
    let jobs = rows
        .into_iter()
        .take(limit as usize)
        .map(JobDetail::from)
        .collect();
    Ok(JobSearchResult { jobs, has_more })
}

/// Counts the jobs that match the filter on all pages.
pub async fn total(tx: &mut TenantTx<'_>, filter: &JobFilter) -> Result<CappedCount, DbError> {
    match Binds::read(tx, filter).await? {
        Some(bound) => count(tx, &bound, filter.group).await,
        None => Ok(CappedCount::default()),
    }
}

/// The jobs of each state tab under the filter, and of the tab of all jobs.
#[derive(Debug, Clone, Default)]
pub struct GroupCounts {
    pub all: CappedCount,
    pub groups: Vec<(JobGroup, CappedCount)>,
}

impl GroupCounts {
    /// The count of one tab; `None` is the tab of all jobs.
    pub fn of(&self, wanted: Option<JobGroup>) -> CappedCount {
        let Some(wanted) = wanted else {
            return self.all;
        };
        self.groups
            .iter()
            .find(|(group, _)| *group == wanted)
            .map_or_else(CappedCount::default, |(_, count)| *count)
    }
}

/// Counts the jobs of each state tab under the filter. The status and the tab of the filter do not
/// apply: a tab shows what it would hold.
pub async fn group_counts(
    tx: &mut TenantTx<'_>,
    filter: &JobFilter,
) -> Result<GroupCounts, DbError> {
    let unfiltered = JobFilter {
        status: None,
        group: None,
        ..filter.clone()
    };
    let Some(bound) = Binds::read(tx, &unfiltered).await? else {
        return Ok(GroupCounts::default());
    };
    let all = count(tx, &bound, None).await?;
    let mut groups = Vec::with_capacity(JobGroup::ALL.len());
    for group in JobGroup::ALL {
        groups.push((group, count(tx, &bound, Some(group)).await?));
    }
    Ok(GroupCounts { all, groups })
}

async fn count(
    tx: &mut TenantTx<'_>,
    bound: &Binds,
    group: Option<JobGroup>,
) -> Result<CappedCount, DbError> {
    let sql = format!(
        "SELECT count(*) FROM (SELECT 1 FROM jobs j {filter}{group} LIMIT $11) s",
        filter = filter_sql!(),
        group = group.map_or("", JobGroup::condition),
    );
    let counted: i64 = bind_filter!(sqlx::query_scalar(sqlx::AssertSqlSafe(sql)), bound)
        .bind(COUNT_LIMIT + 1)
        .fetch_one(tx.as_conn())
        .await
        .map_err(DbError::Query)?;
    Ok(CappedCount::of(counted))
}

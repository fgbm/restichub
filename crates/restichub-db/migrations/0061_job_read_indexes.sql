-- The indexes of the reads that followed the length of the job history (NFR-PERF-01).
--
-- Row-Level Security adds the tenant condition before every other one, so PostgreSQL uses a
-- condition as an index bound only when it cannot leak a row of another tenant. COALESCE counts as
-- a possible leak: a bound on COALESCE(finished_at, updated_at) stays a filter and reads the whole
-- history of the tenant. The queries compare `finished_at` itself, so each finished job has one.

-- The owner of the table obeys its policies, and a migration has no tenant.
ALTER TABLE jobs NO FORCE ROW LEVEL SECURITY;
UPDATE jobs SET finished_at = updated_at
WHERE status IN ('succeeded', 'failed', 'expired', 'dead_letter') AND finished_at IS NULL;
ALTER TABLE jobs FORCE ROW LEVEL SECURITY;

ALTER TABLE jobs ADD CONSTRAINT jobs_finished_at_check CHECK (
    status NOT IN ('succeeded', 'failed', 'expired', 'dead_letter') OR finished_at IS NOT NULL);

DROP INDEX jobs_finished_window_idx;

-- The alert evaluation: the newest finished job of each plan.
CREATE INDEX jobs_plan_latest_idx ON jobs (tenant_id, plan_id, finished_at DESC, id DESC)
    WHERE plan_id IS NOT NULL AND status IN ('succeeded', 'failed', 'dead_letter')
      AND result_code IS DISTINCT FROM 'cancelled';

-- The alert evaluation: the finished jobs without a plan inside the time window.
CREATE INDEX jobs_no_plan_finished_idx ON jobs (tenant_id, finished_at DESC)
    WHERE plan_id IS NULL AND status IN ('succeeded', 'failed', 'dead_letter')
      AND result_code IS DISTINCT FROM 'cancelled';

-- The dashboard: the newest failed jobs inside the time window.
CREATE INDEX jobs_failed_finished_idx ON jobs (tenant_id, finished_at DESC, id DESC)
    WHERE status IN ('failed', 'dead_letter') AND result_code IS DISTINCT FROM 'cancelled';

-- The lock mark of each repository.
CREATE INDEX jobs_active_idx ON jobs (tenant_id, repository_id)
    WHERE status IN ('queued', 'sent', 'running');

-- The tab of the jobs with warnings. They are rare, so a count over all succeeded jobs reads the
-- whole history before it reaches its row limit.
CREATE INDEX jobs_list_warnings_idx ON jobs (tenant_id, created_at DESC, id DESC)
    WHERE status = 'succeeded' AND result_code = 'succeeded_with_warnings'
      AND kind NOT IN ('snapshots', 'ls');

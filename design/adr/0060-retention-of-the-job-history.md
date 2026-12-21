# ADR-0060: The job history has a retention period

- Status: proposed
- Date: 2026-12-21
- Requirements: FR-LG-02, FR-LG-03, FR-MN-02, FR-MN-05, FR-MN-07, AC-LG-01
- Related: ADR-0010, ADR-0015, ADR-0036, ADR-0050

## Context

The table `jobs` has three functions. It is the queue, it is the history, and it is the source of the counters on `/metrics`. The log text has a retention period (FR-LG-02). The rows of `jobs`, `job_steps` and the related tables stay for the life of the installation.

The table grows with time, not only with the number of hosts. 500 hosts with one backup each day make 180 000 backup jobs in a year. The same hosts with one backup each hour make 4.4 million.

These facts come from a test with 1 million synthetic jobs of one tenant on PostgreSQL 16:

- One read of `/metrics` takes about 2.2 seconds. The two histograms, the status counter and the time of the last success each read the whole table. The snapshot cache holds 15 seconds, so a usual scrape interval does not use it.
- The time grows with the number of rows. A runtime statement has a limit of 20 seconds, so a very large history makes `/metrics` fail.
- The table uses 220 MB and its indexes use 1.25 GB.

A sweep that only deletes old rows breaks three things:

- The counter `restichub_jobs_total` and the histograms go down. Prometheus reads this as a counter reset and shows wrong rates. This happens now for the browse jobs of the Restore screen, because the sweep of those jobs deletes rows that the counters include.
- The plan list, the recovery point objective (RPO) alert and `/metrics` lose the last success of a plan that did not succeed in the period.
- The repository page loses the last check.

## Decision

### Retention

- One setting, `RESTICHUB_JOB_RETENTION_DAYS`, applies to all tenants. The default is 365 days.
- The minimum is 31 days, because the alert evaluation reads the finished jobs of the last 30 days (ADR-0036). The control plane refuses a job retention that is shorter than the log retention.
- The period starts at the finish time of the job. A job that is not finished is never deleted.
- The sweep deletes in small batches, like the sweep of the browse jobs. The foreign keys delete the steps, the log state and the requests of the job.
- The sweep keeps the newest succeeded backup of each plan, and the newest finished check and the newest succeeded `snapshots` job of each repository. The existing readers then stay correct, and no table needs a copy of these times.

### Totals

- A new table, `job_totals`, holds the counts by kind and status and the two histograms for the jobs before a time mark. The table has `tenant_id` and the tenant policy.
- A periodic pass of the control plane adds the finished jobs between the old mark and the new mark to the totals. It moves the mark in the same transaction. The new mark is 24 hours before the current time. The pass takes the advisory lock of the tenant, so one instance does it at a time.
- `/metrics` shows the totals plus the jobs after the mark. One statement reads both, so each job counts one time.
- The two sweeps delete only jobs before the mark. The counters then never go down.
- The stored row of a histogram holds its bucket bounds. A release that changes the bounds starts the histogram again.

A finished job never changes its status or its finish time, so a job before the mark needs no second count.

## Consequences

- The size of the database and the time of a scrape have a limit that the operator sets.
- The queue path does not change. The end of a job writes no additional row.
- Existing installations lose no data before their history is one year old.
- FR-LG-03 and AC-LG-01 change: the job metadata stays for the job retention, not for the life of the installation.
- The audit log can name a job that the sweep deleted. The audit list then shows the identifier without the plan name.
- The analytics of FR-MN-07 cannot use `jobs` for a period that is longer than the retention. They need daily values for each plan and repository. A later record defines them.
- The first pass after the upgrade reads the whole history one time.

## Alternatives

| Alternative | Why we did not select it |
|---|---|
| Keep all jobs and only improve the queries | The counters still need all rows, and the indexes grow without a limit. |
| Counters that each job end updates, with a trigger or in the code | All job ends of a tenant write the same rows. They wait for each other, and a pass that ends many jobs can cause a deadlock. |
| Counters in the memory of the process | A restart resets them, and two instances show different values (ADR-0018). |
| Partitions of `jobs` by month | The unique keys of the queue and seven foreign keys do not contain the time. The sweep must also keep single old rows. |
| A copy of the last success in `plans` | It is a second source for one fact. The sweep can keep the row at no cost. |

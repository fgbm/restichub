# ADR-0061: The audit log has monthly partitions and an optional retention period

- Status: accepted
- Date: 2026-12-22
- Requirements: FR-AU-01, FR-AU-02, FR-RP-05, AC-AU-01, AC-RP-03
- Related: ADR-0006, ADR-0023, ADR-0060

## Context

The audit log grows faster than the job history. The control plane writes one `secret_delivered` record for each secret that goes to an agent (AC-RP-03). A backup to an S3 repository delivers three secrets: the repository password and the two parts of the access key. 1 million such jobs make 3 million records.

Nothing can delete a record. A trigger refuses `UPDATE`, `DELETE` and `TRUNCATE`, and the runtime role has the rights `SELECT` and `INSERT` only. This protection is correct for the audit log, but it also prevents a retention period.

FR-AU-02 adds a hash chain in 1.0. In a chain, each record contains the hash of the record before it. If the chain comes first, a later retention must break it. The table is also small now, and a change of its structure must copy all rows.

## Decision

### Partitions

- `audit_log` becomes a table with range partitions by month on `occurred_at`. The migration copies the existing records.
- The primary key becomes `(id, occurred_at)`. No table has a foreign key to the audit log.
- The periodic maintenance creates the partitions of the next months. It calls a function of the database owner, because the runtime role cannot create a table. A default partition accepts a record that has no other partition, so a missing partition never stops an operation.
- The triggers and the tenant policies stay. The runtime role gets no right to change or delete a record.

### Retention

- The setting `RESTICHUB_AUDIT_RETENTION_DAYS` applies to all tenants. The default is no limit, so an upgrade deletes no audit record.
- The minimum is 365 days.
- The control plane deletes only full partitions. A function that the owner of the database holds drops one partition. The function refuses a partition that contains a record younger than the retention and never younger than the minimum.
- Each drop writes an audit record of the platform tenant with the month, the number of records and the retention.

### Hash chain

- The hash chain of FR-AU-02 comes after this change. Each tenant has its own chain.
- Before a drop, the function stores the last hash of each tenant in the partition as an anchor. The check of the chain starts at the anchor.

## Consequences

- An operator can limit the size of the audit log. The drop of a partition is fast and leaves no dead rows.
- A read with a time filter uses only the partitions of that time. A read without a time filter examines each partition.
- The API still has no route that changes or deletes an audit record (AC-AU-01).
- A person who controls the settings of the control plane can shorten the retention to 365 days. The record of each drop shows this.
- The migration needs time and disk space in proportion to the audit log. The upgrade notes must tell this.

## Alternatives

| Alternative | Why we did not select it |
|---|---|
| Keep all records | The audit log becomes the largest table, and the search on it is the slowest read of the API (issue #312). |
| Let the runtime role delete old records | The role could then delete each record, and the protection of the audit log ends. |
| One `secret_delivered` record for each job | It makes the growth smaller, but it does not stop it. It also changes the evidence of AC-RP-03. |
| A different retention for each tenant | A partition contains all tenants. A drop is then not possible, and the control plane must delete single records. |
| Do the hash chain first | The first retention pass then breaks the chain, and the partition change must calculate the chain again. |

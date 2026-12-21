# ADR-0058: A live old record is not a duplicate

- Status: accepted
- Date: 2026-12-08
- Requirements: FR-ID-11, AC-ID-09, AC-ID-11
- Amends: the sections "Duplicate detection" and "Replacement of an old record" of [ADR-0041](0041-re-registration-and-duplicate-detection.md)

## Context

ADR-0041 shows the warning "Possible duplicate" on each pair of active hosts with the same machine identifier. It accepts that cloned virtual machines show the warning, because the Admin sees it and decides.

In use, the Admin cannot decide. Servers that come from one image share the `MachineGuid` on Windows or `/etc/machine-id` on Linux. Each new server then makes a pair with each earlier one. The warning never goes away, and it hides the real duplicates.

The only action next to the warning is dangerous for clones. The replacement refuses an old record that was online in the last 5 minutes. A clone that restarts or is off for that time passes the check. The replacement then moves its plans to another computer and revokes a working host. A change of the machine identifier is not a safe solution. Windows uses the `MachineGuid` in the names of the machine keys.

A computer holds one agent identity. A second enrollment overwrites the identity files, and the service starts with the new identity. The old record of the same computer is thus silent from that time.

## Decision

- Two records with the same machine identifier are two computers when the older record contacted the control plane after the newer record enrolled. The rule allows 5 minutes, because the agent can still run with the old identity while the command `register` works.
- The warning shows only on a pair that is not two computers by this rule. The older record must also have been silent for 5 minutes. A server that enrolls while its clone is online thus never shows the warning.
- The replacement uses the same rule. For two computers it answers with HTTP 404, as for a pair with different identifiers. The online window of ADR-0041 stays.
- The control plane stores no decision of the Admin. It reads `agents.created_at` and `agents.last_seen_at`, so hosts that enrolled before this change need no action.

## Consequences

- Clones of one image show no warning, and the replacement cannot revoke one of them, when both were alive after the second enrollment.
- The warning on a real duplicate shows about 5 minutes after the second enrollment. Until then ADR-0041 refuses the replacement too.
- A clone that is off while another clone enrolls shows the warning until it connects again. The warning then goes away and does not return.
- A computer whose agent keeps the old identity for more than 5 minutes after the enrollment shows no warning. This occurs after `register --no-service` with a service that still runs. The Admin sees the old record as offline and revokes it.
- A restore of a virtual machine to a point before its second enrollment makes the older record alive again. The pair shows no warning, and the newer record is offline. The Admin revokes the newer record.
- The 5 minutes of this rule are fixed. `RESTICHUB_REPLACE_ONLINE_WINDOW_SECS` changes only the refusal of the replacement.

## Alternatives

| Alternative | Why we did not select it |
|---|---|
| A button "These are different hosts" | The Admin must press it for each pair, and ten servers of one image make 45 pairs. It needs a table, an endpoint and a screen for a fact that the control plane already has. |
| Hide the warning only while both hosts are online | The warning and the replacement return when a clone restarts. That is the moment when the replacement does damage. |
| Use another machine identifier, for example the SMBIOS UUID | Each hypervisor and each restore treats it in its own way. The hosts must also enroll again to send it. |
| Compare the host names too | The host name can change in the control plane, and an Admin can rename a computer before it enrolls again. |

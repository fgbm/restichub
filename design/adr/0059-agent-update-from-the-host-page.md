# ADR-0059: An Admin starts an agent update from the host page

- Status: accepted
- Date: 2026-12-14
- Requirements: FR-AG-13, FR-HK-01, FR-IN-10, FR-PR-01
- Supersedes decision 10 of [ADR-0057](0057-control-plane-serves-the-agent-and-restic.md).

## Context

An Admin can see an available update on the host page. Today a host administrator must run the install command on each host. Some hosts can reach only the control plane.

The control plane supplies the package and the install script. If the agent runs that script on request, a compromised control plane can run arbitrary code as root or SYSTEM.

## Decision

1. An Admin confirms the host and the target version on the host page. The control plane records the request and its result in the audit log.
2. The control plane sends a typed, signed request for its own release to one agent. The request has the address and replay checks of a job. It contains no command, path or URL.
3. The agent refuses an update during a job. It accepts no jobs until the update or rollback ends.
4. The helper gets the agent executable and a signature from the control plane. It builds the manifest from the version, platform and SHA-256 digest of the executable. The agent has the public key for agent updates. The release workflow signs the manifest with a separate project key that the control plane cannot use.
5. The helper checks the signature before it installs the executable. It accepts only a newer release. It never runs an install script from the control plane.
6. A local helper keeps the previous agent, stops the service, replaces the executable and starts the service. It restores the previous agent if the new service cannot connect to the control plane within five minutes. The helper must also recover an interrupted update after a restart of the host.
7. The update preserves the host identity, restic and the local trust mode. It needs no permission to run server scripts.

## Consequences

- A host administrator must install the first agent with this capability by hand. Older agents keep the manual update instructions.
- The release workflow needs a separate Ed25519 key. See [Agent update signing](../../packaging/agent-update.md).
- A compromised control plane can still interrupt service by requesting a valid update or preventing a connection.

## Alternatives

| Alternative | Limitation |
|---|---|
| Keep the local command for each update | The host administrator must connect to each host. |
| Require local permission for remote updates | The host administrator must enable this option on each host. This limits which hosts the control plane can restart. |

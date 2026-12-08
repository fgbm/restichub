# ADR-0057: The control plane serves the agent and restic to the hosts

- Status: accepted
- Date: 2026-12-07
- Requirements: FR-IN-01, FR-IN-07, FR-IN-09, FR-IN-10, FR-IN-11, FR-IN-12, FR-AG-11, NFR-CMP-03. Acceptance: AC-IN-04 to AC-IN-14.
- Changes: the section "Source" of ADR-0038. It adds the control plane as the second source of restic.

## Context

A person who adds a host today gets the agent package from GitHub by hand. Then `register` downloads restic from GitHub (ADR-0038). A host without internet access cannot do this. On such a host, a person copies the agent package and the three restic files by hand. The owner did this on Windows Server 2016 and wants one command for each operating system.

The control plane is the one server that each host can reach. The agent package is about 3 MB. The three restic archives are about 38 MB together.

The owner decided on 2026-12-07:

- The hosts have no internet access. The control plane has internet access and a public certificate.
- An Admin selects the source of restic with a switch: GitHub or the control plane.
- The owner accepts the risk in the section "Accepted risk".
- A flood of downloads must not overload the control plane.

## Decision

1. The control plane image holds the files for the hosts. These files are the three agent packages of the same release, the two install scripts and one restic release. The restic release is the three original archives, `SHA256SUMS`, `SHA256SUMS.asc` and the license. The release workflow puts them there. The signature of the image covers them.
2. The control plane serves these files below `/download/` with no sign-in, on the web origin and on the agent listener. The files hold no secret. No API accepts an executable.
3. One script for Linux (`agent-install.sh`) and one for Windows (`agent-install.ps1`) take the URL of the control plane and the options of the agent. The script checks the platform and the rights. It downloads the agent package from the control plane, unpacks it in a protected directory and runs the agent. With an enrollment token it runs `register`. Without a token it runs `install-service`, which upgrades the agent of a registered host. All other logic stays in the agent.
4. The scripts are fixed files. The control plane writes no value into them.
5. The agent gets the option `--restic-source` with the values `github` and `control-plane`. The commands `register`, `install-service` and `restic update` accept it. The agent keeps the value in the record `restic.json` and uses it the next time. Without the option and without a kept value, the source is GitHub.
6. The agent uses one source only. If the source fails, the command fails and names the source. The agent does not try the other source.
7. From the control plane, the agent reads `SHA256SUMS` and its signature. It takes the name of the archive for its platform from the verified list. Then it runs all the checks of ADR-0038. It also refuses a restic that is older than the release in `packaging/restic.env` of its own build.
8. During `register`, the download uses the URL and the trust of the enrollment. After the enrollment, it uses the agent listener, the pinned root CA and the agent certificate (ADR-0033).
9. An Admin sets the restic source of the organization in the settings. The default is GitHub, as before. The web UI puts the value into the install commands that it shows. The control plane does not send the value to an agent. A registered host keeps its source until a person runs a command with another value.
10. A person on the host starts each installation and each upgrade. The control plane never starts one. FR-AG-13 stays a 1.0 item.
11. The pinned restic moves from 0.19.1 to 0.20.0. A host that downloads from GitHub already gets 0.20.0. It fixes a `restore` that can write outside its target, and T2 relies on the restore directories.
12. The control plane limits the downloads, because a person without a sign-in can start them. It streams each file from the disk in small parts. It limits the number of transfers that run at the same time, for one address and for all addresses together. It also limits the speed and the time of one transfer. These limits also apply to a client that reads slowly or stops.
13. A request above the limit gets HTTP 429 for one address, or HTTP 503 for all addresses, with `Retry-After`. The script and the agent wait and try again for a limited time. There is no quota for each hour, because many hosts can install from one address.

## Consequences

- One command installs a host that can reach only the control plane.
- The upgrade of an agent needs no GitHub.
- The image pull grows by about 47 MB. Each image build needs the files, also the images for the stage server.
- With the control plane as the source, a new restic reaches the hosts with a new control plane release. The three files by hand still work.
- A flood of downloads can delay an installation. It does not delay a job, an agent stream or the web UI.
- The agent package and the control plane have the same version. After a rollback of the control plane, the script installs the older agent.
- The name `agent-install` differs from `install.sh`, which installs the control plane (ADR-0056).

## Accepted risk

A person who runs the install command while the control plane is compromised gives the attacker `root` or SYSTEM on that host. Today the agent package comes from the signed GitHub release. A hash from the same control plane does not help, because the attacker changes both. A host where nobody runs the command keeps the protection of today. The manual path with the signed release stays.

The owner accepted this risk for installation and for upgrade on 2026-12-07.

## Threats

| Threat | Control in this record |
|---|---|
| T2: a compromised control plane executes code on all hosts | The control plane starts no installation. Only a host where a person runs the command is at risk. |
| T20: a tampered restic binary | The agent verifies the OpenPGP signature with its embedded key for both sources. It refuses a restic older than its own pin, so the control plane cannot select an old signed release with a known defect. |
| T21: a token in a process argument | No change. The token is single use. |
| T39 (new): a flood of downloads stops the control plane | The limits of items 12 and 13. The other risk is a flood that fills the network link of the server. Only a filter in front of the server stops it. |

## Alternatives

| Alternative | Why we did not select it |
|---|---|
| The control plane downloads from GitHub and keeps a copy | It fails when the control plane has no internet access. It adds an outbound client and a storage. |
| An Admin uploads the files | It needs work for each version. An upload of executables is a new way to attack all hosts. |
| A URL of a file server that the customer runs | It needs one more server. |
| No switch, the control plane is always the source | The owner wants the switch. A host with internet access then gets a new restic without a new control plane release. |
| The agent asks the control plane for the source | Before the enrollment the agent has no identity, so the control plane does not know the organization. The command of a person is simpler, and it works with an older control plane. |
| A download only with an enrollment token | An upgrade has no token. The check of each token is a database query, and a flood can also use that. |
| A self-update that the control plane starts | It needs a release key that does not exist (FR-AG-13, T10). |

# Agent update signing

The release workflow signs the agent executables for remote updates with a separate Ed25519 key (ADR-0059). The control plane serves these files. It has no private key for agent updates.

## Before the first release

1. Create a GitHub environment named `agent-update-signing`. Permit only protected release tags that match `v*`.
2. Require approval from a release maintainer. Disable approval by the person who starts the release.
3. Generate an Ed25519 key pair in the release key store.
4. Set the environment secret `RESTICHUB_UPDATE_PRIVATE_KEY` to the private key in PKCS#8 PEM format.
5. Set the repository variable `RESTICHUB_UPDATE_PUBLIC_KEY` to the standard Base64 encoding of the 32 public key bytes.
6. Verify the public key against the key store before you approve a release.

The signing step refuses a missing key or a different public key. Only the public key goes into the agent build. A local build without this key does not offer remote updates.

## Replacement of a key

1. Stop releases and remove the old private key from the signing environment.
2. Install a new key pair as above.
3. Publish a release with the new public key.
4. Verify the release signature with Sigstore. Install this release by hand on each host to replace both the agent and its update helper.

A host trusts the old key until this installation. If the private key leaks, isolate the hosts from the control plane until you replace the key.

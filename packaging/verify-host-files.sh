#!/usr/bin/env bash
# Check the files for the hosts that a control plane image holds (AC-IN-05).
#
# Usage: verify-host-files.sh <image-ref> <platform> <packages-dir> <version>
#   <image-ref>     the image, by its digest
#   <platform>      for example linux/amd64
#   <packages-dir>  the directory with the agent packages of the release
set -euo pipefail

if [ "$#" -ne 4 ]; then
  echo "usage: verify-host-files.sh <image-ref> <platform> <packages-dir> <version>" >&2
  exit 2
fi
image="$1"
platform="$2"
packages="$3"
version="$4"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
. "$here/restic.env"

fail() {
  echo "error: $image ($platform): $*" >&2
  exit 1
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

docker pull --quiet --platform "$platform" "$image" >/dev/null
container="$(docker create --platform "$platform" "$image")"
docker cp --quiet "$container:/usr/share/restichub/download" "$work/files"
docker rm "$container" >/dev/null
# The overlay2 image store keeps one platform for each digest and refuses the next one.
docker image rm "$image" >/dev/null

archives=(
  "restic_${RESTIC_VERSION}_linux_amd64.bz2"
  "restic_${RESTIC_VERSION}_linux_arm64.bz2"
  "restic_${RESTIC_VERSION}_windows_amd64.zip"
)
agents=(linux-amd64.tar.gz linux-arm64.tar.gz windows-amd64.zip)
scripts=(agent-install.sh agent-install.ps1)
updates=(linux-x86_64:linux-amd64.tar.gz linux-aarch64:linux-arm64.tar.gz windows-x86_64:windows-amd64.zip)

{
  printf '%s\n' "${scripts[@]}" restic restic/LICENSE restic/SHA256SUMS restic/SHA256SUMS.asc
  printf 'restichub-agent-%s\n' "${agents[@]}"
  printf 'restic/%s\n' "${archives[@]}"
  for update in "${updates[@]}"; do
    printf 'agent-update-%s\nagent-update-%s.sig\n' "${update%%:*}" "${update%%:*}"
  done
} | LC_ALL=C sort > "$work/expected"
(cd "$work/files" && find . -mindepth 1 -printf '%P\n') | LC_ALL=C sort > "$work/found"
diff -u "$work/expected" "$work/found" || fail "the files differ from the expected list"
# The control plane runs as another user.
unreadable="$(find "$work/files" ! -perm -o=r -o -type d ! -perm -o=x)"
[ -z "$unreadable" ] || fail "the control plane cannot read: $unreadable"

for name in "${agents[@]}"; do
  cmp "$packages/restichub-agent-${version}-${name}" "$work/files/restichub-agent-${name}" ||
    fail "restichub-agent-$name differs from the release file"
done
for name in "${scripts[@]}"; do
  cmp "$here/$name" "$work/files/$name" || fail "$name differs from the source file"
done
for update in "${updates[@]}"; do
  name="agent-update-${update%%:*}"
  package="$packages/restichub-agent-${version}-${update#*:}"
  case "$package" in
    *.zip) unzip -p "$package" restichub-agent.exe ;;
    *) tar -xOzf "$package" restichub-agent ;;
  esac | cmp - "$work/files/$name" || fail "$name differs from the agent in the release package"
done

export GNUPGHOME="$work/gnupg"
mkdir -m 700 "$GNUPGHOME"
gpg --batch --quiet --import "$here/restic-release-key.asc"
cd "$work/files/restic"
status="$(gpg --batch --status-fd 1 --verify SHA256SUMS.asc SHA256SUMS 2>/dev/null || true)"
signed_by="$(printf '%s\n' "$status" | awk '/^\[GNUPG:\] VALIDSIG/{print $3; exit}')"
[ "$signed_by" = "$RESTIC_RELEASE_KEY_FINGERPRINT" ] ||
  fail "SHA256SUMS of restic is not signed by the pinned key"
sha256sum --quiet --strict --check --ignore-missing SHA256SUMS || fail "a restic archive does not match SHA256SUMS"
for name in "${archives[@]}"; do
  grep -q "^[0-9a-f]\{64\}  $name\$" SHA256SUMS || fail "SHA256SUMS does not list $name"
done

echo "host files ok: $image ($platform)"

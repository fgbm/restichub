#!/usr/bin/env bash
# Write the directory of the files that the control plane serves to the hosts (ADR-0057).
# The image holds it: docker build --build-context host-files=<out-dir> .
#
# Usage: make-host-files.sh <packages-dir> <version> <out-dir>
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: make-host-files.sh <packages-dir> <version> <out-dir>" >&2
  exit 2
fi
packages="$1"
version="$2"
out="$3"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

mkdir -p "$out"
for platform in linux-amd64.tar.gz linux-arm64.tar.gz windows-amd64.zip; do
  install -m 0644 "$packages/restichub-agent-${version}-${platform}" "$out/restichub-agent-${platform}"
done
for script in agent-install.sh agent-install.ps1; do
  install -m 0644 "$here/$script" "$out/$script"
done
"$here/fetch-restic.sh" --release --output "$out/restic"

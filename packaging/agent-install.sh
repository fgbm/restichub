#!/bin/sh
# Installs the ResticHub agent of a host from the control plane, or upgrades it (ADR-0057).
#
#   curl -fsSL https://cp.example.com/download/agent-install.sh |
#     sudo sh -s -- --url https://cp.example.com --token <token>
#
# With --token or --token-file, the script runs `restichub-agent register`. Without a token, it
# upgrades the agent of a registered host with `restichub-agent install-service`. The agent gets
# all the other options.
#
# The last line runs everything, so a script that the network cut off does nothing.

set -eu

busy_limit=600

fail() {
	printf 'error: %s\n' "$*" >&2
	exit 1
}

# The control plane answers 429 or 503 while too many downloads run.
download() {
	waited=0
	while :; do
		status="$(curl -sS --connect-timeout 30 --max-time 600 -o "$2" -w '%{http_code}' "$1")" ||
			fail "cannot download $1"
		case "$status" in
		200) return ;;
		429 | 503) ;;
		*) fail "cannot download $1: HTTP $status" ;;
		esac
		[ "$waited" -lt "$busy_limit" ] || fail "the control plane is busy, try again later"
		[ "$waited" -gt 0 ] || echo "The control plane is busy. Waiting."
		sleep 10
		waited=$((waited + 10))
	done
}

main() {
	url=
	token=
	left=$#
	while [ "$left" -gt 0 ]; do
		option=$1
		shift
		left=$((left - 1))
		case "$option" in
		--url)
			[ "$left" -gt 0 ] || fail "--url needs a value"
			url=$1
			shift
			left=$((left - 1))
			continue
			;;
		--url=*)
			url=${option#--url=}
			continue
			;;
		--token | --token=* | --token-file | --token-file=*) token=yes ;;
		esac
		set -- "$@" "$option"
	done
	case "$url" in
	https://?*) url=${url%/} ;;
	*) fail "give the address of the control plane: --url https://cp.example.com" ;;
	esac

	[ "$(uname -s)" = Linux ] || fail "this script is for Linux"
	machine="$(uname -m)"
	case "$machine" in
	x86_64 | amd64) arch=amd64 ;;
	aarch64 | arm64) arch=arm64 ;;
	*) fail "there is no agent for the processor $machine" ;;
	esac
	[ "$(id -u)" -eq 0 ] || fail "run the command as root, for example with sudo"
	for tool in curl tar gzip mktemp; do
		command -v "$tool" >/dev/null 2>&1 || fail "install $tool first"
	done

	# Only root can write in /opt, so no other account can change the agent before it runs.
	mkdir -p /opt
	dir="$(mktemp -d /opt/restichub-agent-install.XXXXXX)"
	trap 'rm -rf "$dir"' EXIT
	trap 'exit 130' HUP INT TERM

	echo "Downloading the agent from $url."
	download "$url/download/restichub-agent-linux-$arch.tar.gz" "$dir/agent.tar.gz"
	tar -xzf "$dir/agent.tar.gz" -C "$dir" restichub-agent

	if [ -n "$token" ]; then
		set -- register --url "$url" "$@"
	else
		set -- install-service "$@"
	fi
	# The standard input can be the pipe that this script comes from.
	"$dir/restichub-agent" "$@" </dev/null
}

main "$@"

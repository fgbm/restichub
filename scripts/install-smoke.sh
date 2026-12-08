#!/usr/bin/env bash
# Helpers of the install smoke workflow (AC-IN-03). The script runs on a Linux and on a Windows
# runner (Git Bash). Each step of the workflow calls one command.
#
#   install-smoke.sh db-prepare   create the roles, the passwords and the schema
#   install-smoke.sh cp-up        start the control plane, create the administrator and the token
#   install-smoke.sh cp-serve     start the control plane again after a stop, on the same database
#   install-smoke.sh ca           write the installation CA that the listener presents
#   install-smoke.sh proxy PORT   start a reverse proxy with TLS for the web listener, write its CA
#   install-smoke.sh token FILE   write a new enrollment token to FILE
#   install-smoke.sh connected    wait until the control plane lists the agent as connected
#   install-smoke.sh canary-jobs  run ten jobs on three repositories whose passwords are canaries
#   install-smoke.sh one-job DIR  create a local repository below DIR and run init and test-access
#   install-smoke.sh backup ROOT SOURCE OS
#                                 back up SOURCE into a local repository below ROOT
#   install-smoke.sh local-repository ROOT SOURCE OUTSIDE
#                                 back up into a local repository below ROOT; refuse OUTSIDE
#   install-smoke.sh slow-job PATH MS
#                                 start a test-access job at PATH whose restic waits in the job and
#                                 MS milliseconds after the graceful stop signal; print its id
#   install-smoke.sh job-state ID print the status and the result code of a job
#   install-smoke.sh cp-logs      print the log of the control plane
#
# The state lives in $SMOKE_DIR. The values are for a throw-away control plane on the loopback
# address only.

set -euo pipefail

smoke_dir="${SMOKE_DIR:?set SMOKE_DIR}"
web="http://127.0.0.1:8080"
listener_host="localhost"
listener_port="8443"
admin_password="smoke-password-12345"

csrf=(-H "x-restichub-csrf: 1")
jar="$smoke_dir/cookies.txt"

db_prepare() {
	# PGHOST, PGPORT, PGUSER and PGPASSWORD of an administrator come from the environment.
	local root
	root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
	psql -d postgres -v ON_ERROR_STOP=1 \
		-v app_role=restichub_app -v auth_role=restichub_auth \
		-v owner_role=restichub_owner -v runtime_role=restichub_runtime \
		-f "$root/crates/restichub-db/sql/bootstrap-roles.sql"
	psql -d postgres -v ON_ERROR_STOP=1 <<'SQL'
ALTER ROLE restichub_owner PASSWORD 'owner';
ALTER ROLE restichub_runtime PASSWORD 'runtime';
ALTER DATABASE restichub OWNER TO restichub_owner;
SQL
	RESTICHUB_DATABASE_MIGRATION_URL="postgres://restichub_owner@127.0.0.1:5432/restichub" \
		RESTICHUB_DATABASE_MIGRATION_PASSWORD=owner \
		"${CP_BIN:?set CP_BIN}" migrate
}

cp_serve() {
	export RESTICHUB_LISTEN_ADDR="127.0.0.1:8080"
	export RESTICHUB_DATABASE_URL="postgres://restichub_runtime@127.0.0.1:5432/restichub"
	export RESTICHUB_DATABASE_PASSWORD=runtime
	unset RESTICHUB_KEK
	export RESTICHUB_KEK_FILE="$smoke_dir/kek"
	export RESTICHUB_SERVER_INSECURE_COOKIES=true
	export RESTICHUB_TENANCY_MODE=single
	export RESTICHUB_AGENT_LISTEN="127.0.0.1:$listener_port"
	export RESTICHUB_AGENT_ENDPOINT="https://$listener_host:$listener_port"
	export NO_COLOR=1
	"${CP_BIN:?set CP_BIN}" serve >>"$smoke_dir/cp.log" 2>&1 &
	echo $! >"$smoke_dir/cp.pid"
	for _ in $(seq 1 60); do
		if curl -fsS "$web/readyz" >/dev/null 2>&1; then break; fi
		sleep 1
	done
	curl -fsS "$web/readyz" >/dev/null
}

cp_up() {
	mkdir -p "$smoke_dir"
	# A file, not RESTICHUB_KEK: Git Bash converts an environment value that starts with "/" to a
	# Windows path before it starts a native program. SMOKE_KEK sets a fixed value for that case.
	(umask 077 && printf '%s\n' "${SMOKE_KEK:-$(head -c 32 /dev/urandom | base64)}" >"$smoke_dir/kek")
	: >"$smoke_dir/cp.log"
	cp_serve

	local setup_token
	setup_token="$(sed -n 's/.*setup_token=\([^ ]*\).*/\1/p' "$smoke_dir/cp.log" | head -n1 | tr -d '"\r')"
	[ -n "$setup_token" ] || { echo "no setup token in the control plane log" >&2; exit 1; }
	curl -fsS "${csrf[@]}" -H 'content-type: application/json' "$web/api/v1/setup" \
		-d "{\"setup_token\":\"$setup_token\",\"username\":\"smoke\",\"password\":\"$admin_password\",\"display_name\":\"Smoke\"}" \
		>/dev/null
	curl -fsS "${csrf[@]}" -c "$jar" -H 'content-type: application/json' "$web/api/v1/auth/sign-in" \
		-d "{\"username\":\"smoke\",\"password\":\"$admin_password\"}" >/dev/null
	token "$smoke_dir/enrollment-token"
}

token() {
	local file="${1:?the token file}"
	curl -fsS "${csrf[@]}" -b "$jar" -H 'content-type: application/json' "$web/api/v1/enrollment-tokens" \
		-d '{"ttl_seconds":3600}' | jq -r .token >"$file"
	[ -s "$file" ]
}

# The listener certificate comes from the installation CA, which no system store holds. The smoke
# job runs the control plane itself, so it takes the CA from the first handshake.
ca() {
	local openssl_bin="${OPENSSL:-openssl}"
	"$openssl_bin" s_client -showcerts -connect "$listener_host:$listener_port" \
		-servername "$listener_host" </dev/null 2>/dev/null |
		awk '/BEGIN CERTIFICATE/{n++} n>0{print > ("'"$smoke_dir"'/chain-" n ".pem")} /END CERTIFICATE/{}' 
	local count
	count="$(ls "$smoke_dir"/chain-*.pem | wc -l)"
	echo "the listener presented $count certificate(s)"
	if [ "$count" -ge 2 ]; then
		# Every certificate after the leaf is a CA of the installation.
		for file in "$smoke_dir"/chain-*.pem; do
			[ "$file" = "$smoke_dir/chain-1.pem" ] || cat "$file"
		done >"$smoke_dir/ca.pem"
	else
		cp "$smoke_dir/chain-1.pem" "$smoke_dir/ca.pem"
	fi
}

# Windows PowerShell 5.1 has no TLS 1.3, and the agent listener has no TLS 1.2 (AC-IN-08).
proxy() {
	local openssl_bin="${OPENSSL:-openssl}" port="${1:?the port}" root
	local new_key=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2)
	root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
	# Git Bash would convert the subject to a Windows path.
	export MSYS_NO_PATHCONV=1
	"$openssl_bin" req -x509 "${new_key[@]}" -subj "/CN=ResticHub smoke proxy CA" \
		-keyout "$smoke_dir/proxy-ca.key" -out "$smoke_dir/proxy-ca.pem"
	"$openssl_bin" req -x509 "${new_key[@]}" -subj "/CN=$listener_host" \
		-CA "$smoke_dir/proxy-ca.pem" -CAkey "$smoke_dir/proxy-ca.key" \
		-addext "subjectAltName=DNS:$listener_host" -addext "basicConstraints=critical,CA:FALSE" \
		-keyout "$smoke_dir/proxy.key" -out "$smoke_dir/proxy.pem"
	unset MSYS_NO_PATHCONV
	node "$root/install-smoke-proxy.mjs" "$port" "$smoke_dir/proxy.key" "$smoke_dir/proxy.pem" \
		>"$smoke_dir/proxy.log" 2>&1 &
	for _ in $(seq 1 30); do
		if curl -fsSk --tls-max 1.2 "https://127.0.0.1:$port/readyz" >/dev/null 2>&1; then return 0; fi
		sleep 1
	done
	cat "$smoke_dir/proxy.log" >&2
	return 1
}

agent_json() {
	curl -fsS -b "$jar" "$web/api/v1/agents"
}

# Connected means a heartbeat updated last_seen_at after $1 (epoch seconds). A heartbeat in the
# second $1 does not count: it can come from the agent that the caller stopped in that second.
connected() {
	local since="${1:-0}" timeout="${2:-60}" body seen
	for _ in $(seq 1 "$timeout"); do
		body="$(agent_json || true)"
		seen="$(printf '%s' "$body" | jq -r '.items[0].last_seen_at // empty' 2>/dev/null || true)"
		if [ -n "$seen" ] && [ "$(date -u -d "$seen" +%s 2>/dev/null || echo 0)" -gt "$since" ]; then
			echo "agent connected: $(printf '%s' "$body" | jq -c '.items[0] | {hostname, status, last_seen_at, agent_version}')"
			return 0
		fi
		sleep 1
	done
	echo "the agent is not connected after ${timeout}s; last answer: $body" >&2
	return 1
}

wait_job() {
	local id="$1" status=""
	for _ in $(seq 1 120); do
		status="$(curl -fsS -b "$jar" "$web/api/v1/jobs/$id" | jq -r .status)"
		case "$status" in
		succeeded) return 0 ;;
		failed | expired) break ;;
		esac
		sleep 1
	done
	echo "job $id ended with status '$status'" >&2
	curl -fsS -b "$jar" "$web/api/v1/jobs/$id" >&2 || true
	return 1
}

# Right after a restart of the service, the control plane can still answer 409 agent_offline.
start_job() {
	local answer code
	for _ in $(seq 1 30); do
		answer="$(curl -sS "${csrf[@]}" -b "$jar" -H 'content-type: application/json' \
			-w '\n%{http_code}' "$web/api/v1/repositories/$1/$2" -d '{}')"
		code="${answer##*$'\n'}"
		if [ "$code" = 202 ]; then
			printf '%s' "${answer%$'\n'*}" | jq -r .id
			return 0
		fi
		[ "$code" = 409 ] || break
		sleep 1
	done
	echo "cannot start the $2 job: HTTP $code ${answer%$'\n'*}" >&2
	return 1
}

run_job() {
	local id
	id="$(start_job "$1" "$2")"
	wait_job "$id"
}

# The installed service runs ten jobs on three local repositories below $2 (AC-AG-03). The password
# of each repository is one line of the file $1. The password goes to curl on the standard input,
# so it is never a process argument.
canary_jobs() {
	local canaries="$1" root="$2" agent index=0 repository
	local repositories=()
	agent="$(agent_json | jq -r '.items[0].id')"
	while IFS= read -r canary; do
		index=$((index + 1))
		repository="$(printf '%s' "$canary" |
			jq -Rc --arg name "canary-$index" --arg path "$root/repo-$index" --arg agent "$agent" \
				'{name: $name, backend: {kind: "local", path: $path}, password: ., maintenance_agent_id: $agent}' |
			curl -fsS "${csrf[@]}" -b "$jar" -H 'content-type: application/json' \
				"$web/api/v1/repositories" --data-binary @- | jq -r .id)"
		repositories+=("$repository")
	done <"$canaries"
	[ "${#repositories[@]}" -eq 3 ] || { echo "three canaries are necessary" >&2; return 1; }
	for repository in "${repositories[@]}"; do
		run_job "$repository" init
		run_job "$repository" test-access
		run_job "$repository" test-access
	done
	run_job "${repositories[0]}" test-access
	echo "ten canary jobs succeeded"
}

# One repository with a random password, so a job proves that the service runs restic.
one_job() {
	local root="${1:?the repository directory}" agent repository
	agent="$(agent_json | jq -r '.items[0].id')"
	repository="$(head -c 24 /dev/urandom | base64 |
		jq -Rc --arg path "$root/repo" --arg agent "$agent" \
			'{name: "acl-repair", backend: {kind: "local", path: $path}, password: ., maintenance_agent_id: $agent}' |
		curl -fsS "${csrf[@]}" -b "$jar" -H 'content-type: application/json' \
			"$web/api/v1/repositories" --data-binary @- | jq -r .id)"
	run_job "$repository" init
	run_job "$repository" test-access
	echo "the job succeeded"
}

# Starts the test-access job of a new local repository at $1. The restic double waits ten minutes in
# the job and $2 milliseconds after the graceful stop signal, so a stop of the service lasts that
# long (FR-AG-10, AC-AG-06). Prints the job id, so the caller can read its state while the job runs.
slow_job() {
	local path="${1:?the repository path}" delay="${2:-0}" name agent repository id
	name="${path##*/}"
	name="${name##*\\}"
	agent="$(agent_json | jq -r '.items[0].id')"
	repository="$(create_local_repository "$name" "$path" "$agent")"
	printf '600000\n' >"$path.restichub-sleep"
	printf '%s\n' "$delay" >"$path.restichub-exit-delay"
	: >"$path.restichub-signal"
	id="$(start_job "$repository" test-access)"
	printf '%s\n' "$id"
}

# Prints the status and the result code of job $1, for example "failed cancelled".
job_state() {
	curl -fsS -b "$jar" "$web/api/v1/jobs/$1" |
		jq -r '"\(.status) \(.result_code // "-")"'
}

# Prints the id of a new local repository $1 at the path $2 with the maintenance agent $3.
create_local_repository() {
	printf '%s' "smoke-local-password" |
		jq -Rc --arg name "$1" --arg path "$2" --arg agent "$3" \
			'{name: $name, backend: {kind: "local", path: $path}, password: ., maintenance_agent_id: $agent}' |
		curl -fsS "${csrf[@]}" -b "$jar" -H 'content-type: application/json' \
			"$web/api/v1/repositories" --data-binary @- | jq -r .id
}

# Waits for job $1 to fail with the result message $2.
wait_refused() {
	local id="$1" expected="$2" body status=""
	for _ in $(seq 1 60); do
		body="$(curl -fsS -b "$jar" "$web/api/v1/jobs/$id")"
		status="$(printf '%s' "$body" | jq -r .status)"
		[ "$status" = failed ] && break
		sleep 1
	done
	if [ "$(printf '%s' "$body" | jq -r .result_message)" != "$expected" ]; then
		echo "job $id must fail with '$expected': $body" >&2
		return 1
	fi
}

# The installed service inits a local repository below $1 and backs up the directory $2 into it
# through a plan. $3 is the operating system of the paths in the profile.
backup() {
	local root="$1" source="$2" os="$3" agent repository profile plan id
	agent="$(agent_json | jq -r '.items[0].id')"
	repository="$(create_local_repository local-test "$root/local-test" "$agent")"
	run_job "$repository" init
	profile="$(jq -nc --arg path "$source" --arg os "$os" \
		'{name: "local-test", paths: {($os): [$path]}}' |
		curl -fsS "${csrf[@]}" -b "$jar" -H 'content-type: application/json' \
			"$web/api/v1/profiles" --data-binary @- | jq -r .profile.id)"
	plan="$(jq -nc --arg profile "$profile" --arg agent "$agent" --arg repository "$repository" \
		'{name: "local-test", profile_id: $profile, agent_id: $agent, repository_id: $repository, cron: "0 3 1 1 *", time_zone: "UTC", missed_run_policy: "skip"}' |
		curl -fsS "${csrf[@]}" -b "$jar" -H 'content-type: application/json' \
			"$web/api/v1/plans" --data-binary @- | jq -r .plan.id)"
	id="$(curl -fsS "${csrf[@]}" -b "$jar" -X POST "$web/api/v1/plans/$plan/run" | jq -r .id)"
	wait_job "$id"
	echo "the backup job $id succeeded"
}

# The installed service inits a local repository below the repository root $1 and backs up the
# directory $2 into it. A repository at $3, outside the roots, gets the refusal of the host
# (ADR-0045).
local_repository() {
	local root="$1" source="$2" outside="$3" agent repository id
	backup "$root" "$source" linux
	agent="$(agent_json | jq -r '.items[0].id')"
	repository="$(create_local_repository outside "$outside" "$agent")"
	id="$(start_job "$repository" init)"
	wait_refused "$id" repository_path_denied
	echo "the local repository inits and backs up below its root; a path outside is refused"
}

case "${1:-}" in
db-prepare) db_prepare ;;
cp-up) cp_up ;;
cp-serve) cp_serve ;;
ca) ca ;;
proxy) shift; proxy "$@" ;;
token) shift; token "$@" ;;
connected) shift; connected "$@" ;;
canary-jobs) shift; canary_jobs "$@" ;;
one-job) shift; one_job "$@" ;;
backup) shift; backup "$@" ;;
local-repository) shift; local_repository "$@" ;;
slow-job) shift; slow_job "$@" ;;
job-state) shift; job_state "$@" ;;
cp-logs) cat "$smoke_dir/cp.log" ;;
*) echo "unknown command: ${1:-}" >&2; exit 2 ;;
esac

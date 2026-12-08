#!/usr/bin/env bash
# Tests packaging/agent-install.sh with a double of the agent and a local HTTPS server (AC-IN-10).
# The real agent and control plane are in .github/workflows/agent-install-smoke.yml.
#
# Run it as root on a throw-away machine: it writes to /opt.
#
#   scripts/test-agent-install.sh [SHELL...]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
script="$root/packaging/agent-install.sh"
[ "$(id -u)" -eq 0 ] || { echo "run the test as root" >&2; exit 2; }
shells=("$@")
[ "${#shells[@]}" -gt 0 ] || shells=(sh bash)

work="$(mktemp -d)"
server=""
trap '[ -z "$server" ] || kill "$server"; rm -rf "$work"' EXIT

mkdir "$work/package" "$work/bin"
cat > "$work/package/restichub-agent" <<'SH'
#!/bin/sh
{
	printf '%s\n' "$@"
	[ ! -t 0 ] && cat
} > "$TEST_CALL"
exit "${TEST_EXIT:-0}"
SH
chmod 0755 "$work/package/restichub-agent"
tar -czf "$work/agent.tar.gz" -C "$work/package" restichub-agent
# shellcheck disable=SC2016
printf '#!/bin/sh\n[ "$1" = -s ] && echo Linux || echo s390x\n' > "$work/bin/uname"
chmod 0755 "$work/bin/uname"

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost \
  -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
cat > "$work/server.py" <<'PY'
import http.server
import pathlib
import ssl
import sys

work = pathlib.Path(sys.argv[1])
state = {"busy": 2}


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path.startswith("/busy/") and state["busy"]:
            state["busy"] -= 1
            return self.answer(503 if state["busy"] else 429, b"busy")
        if self.path.startswith("/missing/") or "/download/restichub-agent-linux-" not in self.path:
            return self.answer(404, b"missing")
        self.answer(200, (work / "agent.tar.gz").read_bytes())

    def answer(self, status, body):
        self.send_response(status)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(work / "cert.pem", work / "key.pem")
httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
httpd.socket = context.wrap_socket(httpd.socket, server_side=True)
(work / "port").write_text(str(httpd.server_port))
httpd.serve_forever()
PY
python3 -I "$work/server.py" "$work" &
server=$!
for _ in $(seq 1 50); do [ -s "$work/port" ] && break; sleep 0.1; done
url="https://localhost:$(cat "$work/port")"

export CURL_CA_BUNDLE="$work/cert.pem"
export TEST_CALL="$work/call"

# Runs the script as a person does: through a pipe.
run() {
  rm -f "$TEST_CALL"
  set +e
  "$shell" -s -- "$@" < "$script" > "$work/output" 2>&1
  code=$?
  set -e
}

die() {
  echo "FAIL ($shell): $*" >&2
  cat "$work/output" >&2
  exit 1
}

called_with() {
  [ -f "$TEST_CALL" ] || die "the agent did not run"
  [ "$(tr '\n' ' ' < "$TEST_CALL")" = "$* " ] || die "the agent got '$(cat "$TEST_CALL")', not '$*'"
}

# No agent ran, and the script ended with an error that holds $1.
refused() {
  [ "$code" -ne 0 ] || die "the exit code is 0"
  [ ! -e "$TEST_CALL" ] || die "the agent ran"
  grep -q -- "$1" "$work/output" || die "the error does not hold '$1'"
}

clean() {
  if compgen -G '/opt/restichub-agent-install.*' > /dev/null; then die "a directory stays in /opt"; fi
}

for shell in "${shells[@]}"; do
  run --url "$url/" --token re_x --restic-source control-plane
  [ "$code" -eq 0 ] || die "register: exit code $code"
  called_with register --url "$url" --token re_x --restic-source control-plane
  clean

  run --force --token-file=/root/token "--url=$url"
  called_with register --url "$url" --force --token-file=/root/token

  run --url "$url" --restic-source github
  [ "$code" -eq 0 ] || die "install-service: exit code $code"
  called_with install-service --restic-source github

  TEST_EXIT=7 run --url "$url" --token re_x
  [ "$code" -eq 7 ] || die "the exit code of the agent is lost: $code"
  clean

  run --token re_x
  refused 'the address of the control plane'
  run --url http://localhost --token re_x
  refused 'the address of the control plane'
  run --token re_x --url
  refused '--url needs a value'

  run --url https://localhost:1 --token re_x
  refused 'cannot download'
  clean
  run --url "$url/missing" --token re_x
  refused 'HTTP 404'
  clean

  PATH="$work/bin:$PATH" run --url "$url" --token re_x
  refused 'no agent for the processor s390x'

  # A script that the network cut off does nothing.
  size="$(wc -c < "$script")"
  for length in $(seq 1 97 "$size") $(seq $((size - 12)) $((size - 2))); do
    rm -f "$TEST_CALL"
    head -c "$length" "$script" | "$shell" -s -- --url "$url" --token re_x > "$work/output" 2>&1 || true
    [ ! -e "$TEST_CALL" ] || die "the agent ran from the first $length bytes of the script"
    clean
  done
done

shell="${shells[0]}"
run --url "$url/busy" --token re_x
[ "$code" -eq 0 ] || die "a busy control plane: exit code $code"
[ "$(grep -c Waiting "$work/output")" -eq 1 ] || die "the script does not tell one time that it waits"

rm -f "$TEST_CALL"
set +e
setpriv --reuid=65534 --regid=65534 --clear-groups "$shell" -s -- --url "$url" --token re_x < "$script" > "$work/output" 2>&1
code=$?
set -e
refused 'as root'

echo "ok"

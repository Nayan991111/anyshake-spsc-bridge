#!/usr/bin/env bash
# Runs deploy/systemd/anyshake-spsc-bridge.service under real systemd and
# checks what the runbook promises: it starts and connects, it is restarted
# after SIGKILL with its log recovered, SIGTERM drains the backlog to a sink
# and ends cleanly, and a bad configuration fails once instead of looping.
#
#   tools/service_check/run.sh   (Linux with systemd as PID 1 and sudo; CI)
#
# Builds nothing: run `cargo build --release --bins --examples` first. Uses
# ports 30000 and 18100. Removes everything it installed on exit.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
bin="$root/target/release"
unit=anyshake-spsc-bridge
work="$(mktemp -d)"
pids=()
fail() { echo "service_check: FAIL: $*"; sudo journalctl -u "$unit" --no-pager -n 40 || true; exit 3; }
cleanup() {
  rc=$?
  sudo systemctl stop "$unit" 2>/dev/null || true
  sudo systemctl reset-failed "$unit" 2>/dev/null || true
  sudo rm -f /etc/systemd/system/$unit.service /etc/$unit.conf /usr/local/bin/anyshake-spsc-bridge
  sudo systemctl daemon-reload || true
  sudo rm -rf /var/lib/private/$unit /var/lib/$unit
  # The stand-in Observer runs under a restart loop: stop the loop's child too.
  for p in "${pids[@]:-}"; do pkill -P "$p" 2>/dev/null || true; kill "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$work"
  exit "$rc"
}
trap cleanup EXIT
[ "$(ps -p 1 -o comm=)" = systemd ] || { echo "service_check: needs systemd as PID 1"; exit 2; }
for b in anyshake-spsc-bridge examples/wal_sink examples/mock_observer; do
  [ -x "$bin/$b" ] || { echo "service_check: $bin/$b is missing: run cargo build --release --bins --examples first"; exit 2; }
done
prop() { systemctl show -p "$1" --value "$unit"; }
# Re-read on every call, so wait_for polls the live value.
prop_is() { [ "$(prop "$1")" = "$2" ]; }
journal() { sudo journalctl -u "$unit" --no-pager -o cat; }
wait_for() { # seconds, description, command...
  local n="$1" what="$2"; shift 2
  for _ in $(seq $((n * 10))); do "$@" && return 0; sleep 0.1; done
  fail "$what (waited ${n} s)"
}
set_args() {
  echo "BRIDGE_ARGS=\"$1\"" | sudo tee /etc/$unit.conf > /dev/null
}

# Observer stand-in, restarted whenever its client goes away, and a sink.
( while true; do "$bin/examples/mock_observer" --seconds 3600 --speed 1 >> "$work/mock.log" 2>&1; sleep 0.2; done ) &
pids+=($!)
"$bin/examples/wal_sink" --listen 127.0.0.1:18100 --store "$work/sink.bin" > "$work/sink.log" 2>&1 &
pids+=($!)

sudo install -m 0755 "$bin/anyshake-spsc-bridge" /usr/local/bin/anyshake-spsc-bridge
sudo install -m 0644 "$root/deploy/systemd/$unit.service" /etc/systemd/system/$unit.service
set_args "--addr 127.0.0.1:30000 --channels EHZ --wal spool.wal --wal-mb 8 --uplink 127.0.0.1:18100"
sudo systemd-analyze verify /etc/systemd/system/$unit.service || fail "systemd-analyze verify"
sudo systemctl daemon-reload

echo "== 1. start: runs unprivileged, opens its log in the state directory, streams"
sudo systemctl start "$unit"
wait_for 10 "service active" prop_is ActiveState active
wait_for 15 "session lines in the journal" bash -c "sudo journalctl -u $unit --no-pager -o cat | grep -q '^connect '"
journal | grep -q '^wal .*generation=1 ' || fail "first start did not create the log"
# The unit hides its processes from other users (ProtectProc=invisible).
user="$(sudo ps -o user= -p "$(prop MainPID)" | tr -d ' ')"
[ -n "$user" ] || fail "could not read the daemon's user"
[ "$user" != root ] || fail "daemon runs as root"
sudo test -f /var/lib/private/$unit/spool.wal || fail "log not in the state directory"
echo "   active, user $user, log at /var/lib/private/$unit/spool.wal"
sleep 5
before="$(journal | grep -c '^uplink_up ' || true)"
[ "$before" -ge 1 ] || fail "uplink never connected"

echo "== 2. SIGKILL: systemd restarts it and the log is recovered"
sudo systemctl kill -s SIGKILL "$unit"
wait_for 20 "restart after SIGKILL" prop_is NRestarts 1
wait_for 10 "active again" prop_is ActiveState active
wait_for 10 "log reopened" bash -c "sudo journalctl -u $unit --no-pager -o cat | grep -q '^wal .*generation=2 '"
journal | grep '^wal .*generation=2 ' | sed 's/^/   /'
sleep 5

echo "== 3. SIGTERM: the session ends, the backlog drains, exit 0"
sudo systemctl stop "$unit"
wait_for 50 "stopped" prop_is ActiveState inactive
end="$(journal | grep '^wal_end ' | tail -1)"
[ -n "$end" ] || fail "no wal_end line: the stop did not drain"
echo "   $end" | cut -c1-160
grep -q ' undelivered=0 ' <<<"$end" && grep -q ' failed=no' <<<"$end" || fail "backlog not delivered: $end"
[ "$(prop Result)" = success ] || fail "stop result $(prop Result)"
[ "$(prop ExecMainStatus)" = 0 ] || fail "exit status $(prop ExecMainStatus)"

echo "== 4. bad configuration: fails once with exit 2, no restart loop"
sudo systemctl reset-failed "$unit" 2>/dev/null || true
set_args "--addr 127.0.0.1:30000 --wal spool.wal --no-such-flag"
sudo systemctl start "$unit" || true
wait_for 10 "failed state" prop_is ActiveState failed
sleep 8
[ "$(prop ExecMainStatus)" = 2 ] || fail "exit status $(prop ExecMainStatus), want 2"
[ "$(prop NRestarts)" = 0 ] || fail "restarted $(prop NRestarts) times on a bad configuration"
echo "   failed with exit 2, restarts 0 after 8 s"

echo "service_check: PASS"

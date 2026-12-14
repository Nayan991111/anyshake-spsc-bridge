#!/usr/bin/env bash
# Can a phone's USB-serial to TCP bridge sit between the Explorer and
# Observer without corrupting data or timing? Runs the official Observer
# release, unmodified, on the Explorer simulator through bridge_relay, which
# holds each arriving batch for 0 to 40 ms, sends it in random pieces of 1 to
# 64 B, and pauses for 1.5 s every 20 s throughout.
#
#   A. Faulty bridge: every sample Observer forwards must match the
#      simulator exactly, every timestamp must name its sample, and no channel
#      may have a gap or overlap (observer_check, 60 s).
#   station_check (the real-hardware acceptance tool) reads the same stream
#   in parts A and B: it must pass in A with no packet interval of 2 s or
#   more, and in B must fail and report the 3 s stall once per channel.
#   B. One pause of 3 s at 100 s: Observer's own loss is reported, not judged. Observer gives up on
#      a frame after 2 s (ReadUntil deadline in proto_v3_stream.go), so a
#      longer pause in the byte stream is expected to cost data; this part
#      measures how much.
#   C. Bridge killed at 140 s and refusing connections for 10 s: Observer
#      exits with status 1 when its link closes, so it runs under a restart
#      loop equal to observer.service's (Restart=on-failure, 5 s). It must be
#      back on the bridge without help, and the stream afterwards must again
#      pass observer_check exactly.
#
# In GNSS mode the Explorer stamps each frame with its own time, so delays
# in the bridge should not move timestamps; part A tests that claim.
#
# Usage: tools/bridge_check/run.sh [release tag] [target]
#   defaults: v4.12.0 and linux_amd64 (darwin_arm64_v8a on Apple silicon).
#   OBSERVER_DIR=dir uses an already unpacked release instead of downloading.
# Needs: curl, unzip, cargo. Uses ports 30100, 30200, 30000, 18000 and 8073.
set -euo pipefail
tag="${1:-v4.12.0}"
target="${2:-linux_amd64}"
repo="$(cd "$(dirname "$0")/../.." && pwd)"
work="$(mktemp -d)"
pids=()
cleanup() {
  local rc=$? p
  for p in "${pids[@]:-}"; do [ -n "$p" ] && kill "$p" 2>/dev/null || true; done
  for p in "${pids[@]:-}"; do
    [ -n "$p" ] || continue
    for _ in $(seq 50); do kill -0 "$p" 2>/dev/null || break; sleep 0.2; done
    kill -9 "$p" 2>/dev/null || true
  done
  for _ in 1 2 3 4 5; do rm -rf "$work" 2>/dev/null && break; sleep 1; done
  exit "$rc"
}
trap cleanup EXIT
fail() {
  echo "bridge_check: FAIL: $*"
  for f in relay.log observer.log; do [ -f "$work/$f" ] && { echo "--- $f"; tail -15 "$work/$f"; }; done
  exit 1
}

if [ -n "${OBSERVER_DIR:-}" ]; then
  mkdir -p "$work/obs" && cp -R "$OBSERVER_DIR/." "$work/obs/"
  echo "== Observer from $OBSERVER_DIR"
else
  echo "== Observer $tag ($target): download and verify"
  base="https://github.com/anyshake/observer/releases/download/$tag"
  fetch() { curl -fsSL --retry 5 --retry-all-errors --retry-delay 3 -o "$1" "$2"; }
  fetch "$work/obs.zip" "$base/$target.zip"
  fetch "$work/obs.dgst" "$base/$target.dgst"
  unzip -q "$work/obs.zip" -d "$work/obs"
  want="$(sed -n 's/^SHA2-256=//p' "$work/obs.dgst" | tr -d '\r')"
  if command -v sha256sum >/dev/null; then got="$(sha256sum "$work/obs/observer" | cut -d' ' -f1)"
  else got="$(shasum -a 256 "$work/obs/observer" | cut -d' ' -f1)"; fi
  [ -n "$want" ] && [ "$want" = "$got" ] || fail "binary SHA-256 $got does not match the published $want"
fi
if command -v sha256sum >/dev/null; then sum="$(sha256sum "$work/obs/observer" | cut -d' ' -f1)"
else sum="$(shasum -a 256 "$work/obs/observer" | cut -d' ' -f1)"; fi
echo "Observer binary SHA-256: $sum"

cfg="$work/config.json"
sed -e 's#"serial:///dev/ttyUSB0?baudrate=57600"#"tcp://127.0.0.1:30200"#' \
    -e "s#\"/tmp/observer.db\"#\"$work/observer.db\"#" \
    -e 's#"0.0.0.0:8073"#"127.0.0.1:8073"#' "$work/obs/assets/config.json" > "$cfg"
grep -q 'tcp://127.0.0.1:30200' "$cfg" || fail "the release's config.json no longer has the expected defaults"

timing=(--phase-ms 1 --jitter-ms 2)
echo "== build"
cargo build --quiet --release --manifest-path "$repo/Cargo.toml" --examples
bin="$repo/target/release/examples"

echo "== simulator, faulty bridge, Observer"
"$bin/explorer_sim" --port 30100 "${timing[@]}" > "$work/sim.log" 2>&1 & pids+=($!); disown $!
sleep 1
"$bin/bridge_relay" --listen 127.0.0.1:30200 --upstream 127.0.0.1:30100 --seed 7 \
  --max-chunk 64 --max-delay-ms 40 --stall-every-s 20 --stall-ms 1500 \
  --once-stall-at-s 100 --once-stall-ms 3000 \
  --cut-at-s 140 --cut-for-s 10 > "$work/relay.log" 2>&1 & pids+=($!); disown $!
t0=$(date +%s)
sleep 1
# Observer exits (status 1) when its hardware link closes; the official
# observer.service restarts it (Restart=on-failure, RestartSec=5s). A phone
# has no systemd, so this loop stands in for it, as the phone setup will.
(
  trap 'kill "$c" 2>/dev/null; exit 0' TERM
  cd "$work"
  while true; do
    ./obs/observer -config "$cfg" & c=$!
    wait "$c" || true
    echo "restart-loop: observer exited, restarting in 5 s"
    sleep 5
  done
) > "$work/observer.log" 2>&1 & pids+=($!); disown $!
for _ in $(seq 60); do grep -q "service forwarder is listening" "$work/observer.log" && break; sleep 1; done
grep -q "service forwarder is listening" "$work/observer.log" || fail "Observer did not start"
sleep 15

echo "== A. through the faulty bridge, 60 s"
"$bin/station_check" --seconds 55 > "$work/a_station.txt" 2>&1 & sc=$!
"$bin/observer_check" --seconds 60 "${timing[@]}" > "$work/a.txt" 2>&1 || { cat "$work/a.txt"; fail "A: data or timing differ through the bridge"; }
tail -3 "$work/a.txt"
wait "$sc" || { cat "$work/a_station.txt"; fail "A: station_check failed on a clean stream"; }
! grep -q "^stall:" "$work/a_station.txt" || { cat "$work/a_station.txt"; fail "A: station_check reported a stall although every pause was 1.5 s"; }
sed -n '/delay ms p50/,/^  ENN/p' "$work/a_station.txt"
echo "A: station_check PASS on the same stream, no interval of 2 s or more"
stalls=$(grep -o 'stalls=[0-9]*' "$work/relay.log" | tail -1 | cut -d= -f2)
[ "${stalls:-0}" -ge 2 ] || fail "A: the relay did not pause during the check (stalls=${stalls:-0})"
echo "A: PASS through ${stalls} pauses of 1.5 s"

echo "== B. one 3 s pause at 100 s (measured, not judged)"
while [ $(( $(date +%s) - t0 )) -lt 90 ]; do sleep 1; done
"$bin/station_check" --seconds 25 > "$work/b_station.txt" 2>&1 & sc=$!
"$bin/observer_check" --seconds 25 "${timing[@]}" > "$work/b.txt" 2>&1 && b_rc=0 || b_rc=$?
if wait "$sc"; then cat "$work/b_station.txt"; fail "B: station_check passed a stream with a 3 s outage"; fi
grep -q "FAIL EHZ: 1 gaps" "$work/b_station.txt" || { cat "$work/b_station.txt"; fail "B: station_check did not name the gap"; }
[ "$(grep -c '^stall:' "$work/b_station.txt")" -eq 6 ] || { cat "$work/b_station.txt"; fail "B: station_check did not report the 3 s stall once on each of the 6 channels"; }
grep "^stall: EHZ" "$work/b_station.txt"
grep "  FAIL " "$work/b_station.txt"
echo "B: station_check FAIL as required (negative control)"
grep -q "one-off stall" "$work/relay.log" || fail "B: the relay did not make the 3 s pause"
{ grep -E "^gap:|missing|unparseable" "$work/b.txt" || true; } | head -8
echo "B: observer_check exit $b_rc; Observer log: $(grep -c 'timeout when reading' "$work/observer.log") read timeouts, $(grep -c 'invalid checksum' "$work/observer.log") checksum errors in total"

echo "== C. bridge killed at 140 s for 10 s"
while [ $(( $(date +%s) - t0 )) -lt 140 ]; do sleep 1; done
grep -q "cut at" "$work/relay.log" || { sleep 2; grep -q "cut at" "$work/relay.log" || fail "C: the relay did not cut"; }
cut_s=$(date +%s)
for _ in $(seq 90); do
  [ "$(grep -c 'session from' "$work/relay.log")" -ge 2 ] && break; sleep 1
done
[ "$(grep -c 'session from' "$work/relay.log")" -ge 2 ] || fail "C: Observer was not back on the bridge within 90 s of the cut"
back_s=$(( $(date +%s) - cut_s ))
for _ in $(seq 60); do [ "$(grep -c 'service forwarder is listening' "$work/observer.log")" -ge 2 ] && break; sleep 1; done
echo "C: Observer exited $(grep -c 'restart-loop' "$work/observer.log") time(s) and was back on the bridge ${back_s} s after the cut (10 s of it refused by the bridge)"
sleep 15
"$bin/observer_check" --seconds 30 "${timing[@]}" > "$work/c.txt" 2>&1 || { cat "$work/c.txt"; fail "C: stream after the reconnect differs"; }
tail -3 "$work/c.txt"
echo "bridge_check: PASS (Observer binary $sum)"

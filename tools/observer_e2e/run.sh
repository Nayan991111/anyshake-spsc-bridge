#!/usr/bin/env bash
# End to end with the official AnyShake Observer release, unmodified, on the
# Explorer simulator. Verifies every sample Observer forwards (TCP Forwarder,
# realtime and 1 s modes) and serves (SeedLink), the bridge daemon's
# trigger timing against the scripted events at each UTC minute, and its
# live PPSD and H/V against the engines run offline on the same samples.
# The simulator stamps frames as a real Explorer does: off the sample grid
# (1 ms at 250 SPS) and up to 2 ms late, the firmware's own interval
# tolerance; every check maps the stamps back to exact samples.
# The daemon also logs every block to its write-ahead log and delivers it to
# a sink that is killed (SIGKILL) for 20 s mid-run and restarted; the sink
# must end up with exactly the stream the daemon logged, every sample exact.
#
# Usage: tools/observer_e2e/run.sh [release tag] [target]
#   defaults: v4.12.0 and linux_amd64 (darwin_arm64_v8a on Apple silicon)
# Needs: curl, unzip, cargo. Uses ports 30100, 30000, 18000, 18100 and 8073.
set -euo pipefail
tag="${1:-v4.12.0}"
target="${2:-linux_amd64}"
repo="$(cd "$(dirname "$0")/../.." && pwd)"
work="$(mktemp -d)"
pids=()
# Stops the background processes, waits until each has really exited (Observer
# writes files while shutting down), then removes the work directory. The
# script's exit status is the checks' status, never the cleanup's.
cleanup() {
  local rc=$? p i
  for p in "${pids[@]:-}"; do [ -n "$p" ] && kill "$p" 2>/dev/null || true; done
  for p in "${pids[@]:-}"; do
    [ -n "$p" ] || continue
    for i in $(seq 50); do kill -0 "$p" 2>/dev/null || break; sleep 0.2; done
    kill -9 "$p" 2>/dev/null || true
  done
  for i in 1 2 3 4 5; do rm -rf "$work" 2>/dev/null && break; sleep 1; done
  [ ! -d "$work" ] || echo "note: could not remove $work" >&2
  exit "$rc"
}
trap cleanup EXIT
fail() { echo "observer_e2e: FAIL: $*"; exit 1; }

echo "== Observer $tag ($target): download and verify"
base="https://github.com/anyshake/observer/releases/download/$tag"
# GitHub's release CDN fails transiently now and then; retry before failing.
fetch() { curl -fsSL --retry 5 --retry-all-errors --retry-delay 3 -o "$1" "$2"; }
fetch "$work/obs.zip" "$base/$target.zip"
fetch "$work/obs.dgst" "$base/$target.dgst"
unzip -q "$work/obs.zip" -d "$work/obs"
want="$(sed -n 's/^SHA2-256=//p' "$work/obs.dgst" | tr -d '\r')"
if command -v sha256sum >/dev/null; then got="$(sha256sum "$work/obs/observer" | cut -d' ' -f1)"
else got="$(shasum -a 256 "$work/obs/observer" | cut -d' ' -f1)"; fi
[ -n "$want" ] && [ "$want" = "$got" ] || fail "binary SHA-256 $got does not match the published $want"
echo "binary SHA-256 matches the release digest: $got"

cfg="$work/config.json"
sed -e 's#"serial:///dev/ttyUSB0?baudrate=57600"#"tcp://127.0.0.1:30100"#' \
    -e "s#\"/tmp/observer.db\"#\"$work/observer.db\"#" \
    -e 's#"0.0.0.0:8073"#"127.0.0.1:8073"#' "$work/obs/assets/config.json" > "$cfg"
grep -q 'tcp://127.0.0.1:30100' "$cfg" && grep -q "$work/observer.db" "$cfg" \
  || fail "the release's config.json no longer has the expected defaults"

timing=(--phase-ms 1 --jitter-ms 2)

echo "== build"
cargo build --quiet --release --manifest-path "$repo/Cargo.toml" --bins --examples
bin="$repo/target/release"

echo "== start simulator and Observer"
"$bin/examples/explorer_sim" --port 30100 "${timing[@]}" > "$work/sim.log" 2>&1 & pids+=($!); disown $!
sleep 1
( cd "$work" && exec ./obs/observer -config "$cfg" ) > "$work/observer.log" 2>&1 & pids+=($!); disown $!
for _ in $(seq 60); do
  grep -q "service forwarder is listening" "$work/observer.log" && \
  grep -q "service seedlink is listening" "$work/observer.log" && break
  sleep 1
done
grep -q "service forwarder is listening" "$work/observer.log" || { tail -20 "$work/observer.log"; fail "Observer did not start"; }
sleep 15 # the device variables cycle every 10 s before Observer emits data

echo "== Forwarder realtime, SeedLink and the bridge daemon, concurrently"
# Scripted events start on every UTC minute. The daemon's LTA needs 10 s,
# so count from the first minute at least 12 s away and cover two events.
now=$(date -u +%s)
first=$(( (now + 12 + 59) / 60 * 60 ))
run_s=$(( first + 60 + 8 - now ))
sink() { exec "$bin/examples/wal_sink" --listen 127.0.0.1:18100 --store "$work/sink.bin" >> "$work/sink.log" 2>&1; }
sink & s1=$!; pids+=($s1)
sleep 1
"$bin/examples/observer_check" --seconds 60 "${timing[@]}" > "$work/fwd.txt" 2>&1 & c1=$!
"$bin/examples/seedlink_check" --seconds 60 "${timing[@]}" > "$work/sl.txt" 2>&1 & c2=$!
"$bin/anyshake-spsc-bridge" --channels EHZ,EHE,EHN --ppsd EHZ,ENZ --ppsd-length 60 --ppsd-out "$work/ppsd" \
  --hvsr EHN,EHE,EHZ --hvsr-window 10 --hvsr-windows 3 --hvsr-out "$work/hvsr" \
  --wal "$work/spool.wal" --wal-mb 64 --uplink 127.0.0.1:18100 \
  > "$work/daemon.txt" 2>&1 & d=$!; pids+=($d)
# Link outage: the sink dies without warning, stays down 20 s, comes back.
sleep 15
kill -9 "$s1" 2>/dev/null || true
wait "$s1" 2>/dev/null || true
sleep 20
sink & s2=$!; pids+=($s2); disown "$s2"
r1=0; wait $c1 || r1=$?
r2=0; wait $c2 || r2=$?
tail -8 "$work/fwd.txt"; tail -8 "$work/sl.txt"
[ $r1 -eq 0 ] || fail "Forwarder (realtime) samples differ from the signal"
[ $r2 -eq 0 ] || fail "SeedLink samples differ from the signal"

echo "== Forwarder 1 s mode"
"$bin/examples/observer_check" --normal --seconds 20 "${timing[@]}" > "$work/fwd1s.txt" 2>&1 || { cat "$work/fwd1s.txt"; fail "Forwarder (1 s) samples differ"; }
tail -1 "$work/fwd1s.txt"

echo "== SeedLink wildcard selector (informational)"
"$bin/examples/seedlink_check" --select "00E??.D" --seconds 10 "${timing[@]}" 2>&1 | grep -E "records|PASS|FAIL" || true

echo "== daemon triggers (waiting for $run_s s in total)"
sleep $(( run_s > 90 ? run_s - 90 : 0 ))
kill "$d" 2>/dev/null || true; wait "$d" 2>/dev/null || true
grep -E "^(realtime|trigger_on|trigger_off|ppsd|hvsr)" "$work/daemon.txt" || true
echo "== uplink: sink killed for 20 s mid-run, then restarted"
grep -E "^(wal |uplink_|wal_end)" "$work/daemon.txt" || true
grep -E "^sink_start" "$work/sink.log" || true
end_line="$(grep '^wal_end' "$work/daemon.txt")" || fail "the daemon did not drain its log on SIGTERM"
field() { sed -n "s/.* $1=\([^ ]*\).*/\1/p" <<<"$end_line"; }
[ "$(field undelivered)" = 0 ] && [ "$(field queue_full)" = 0 ] && [ "$(field evicted)" = 0 ] \
  && [ "$(field failed)" = no ] || fail "uplink did not deliver everything: $end_line"
grep -q '^uplink_down' "$work/daemon.txt" || fail "the sink outage was not seen by the uplink"
[ "$(grep -c '^sink_start' "$work/sink.log")" = 2 ] || fail "the sink did not restart"
blocks=$(awk '/^session_end/ { match($0, /blocks=[0-9]+/); n += substr($0, RSTART + 7, RLENGTH - 7) } END { print n + 0 }' "$work/daemon.txt")
[ "$blocks" = "$(field appended)" ] || fail "daemon processed $blocks blocks but logged $(field appended)"
"$bin/examples/uplink_check" --store "$work/sink.bin" --expect "$(field appended)" \
  --expect-digest "$(field digest)" "${timing[@]}" | tail -10 || fail "delivered stream differs from the logged one"
grep -q "realtime    status=confirmed samples_per_packet=25" "$work/daemon.txt" || fail "realtime switch not confirmed"
# Scripted events start on each UTC minute with a 0.5 s rise. Every
# uncensored onset must fall within 0.5 s after a minute, and each trigger
# channel must see at least two of them.
awk '
  /^trigger_on/ && /censored=0/ {
    match($0, /onset=[^ ]*/); t = substr($0, RSTART + 6, RLENGTH - 6)   # 2026-12-01T03:50:00.228Z
    split(substr(t, 12, 12), hms, ":"); sec = hms[3] + 0
    match($0, /chan=[^ ]*/); ch = substr($0, RSTART + 5, RLENGTH - 5)
    if (sec >= 0.5) { print "onset off the scripted minute: " $0; bad = 1 }
    n[ch]++
  }
  END {
    for (c in n) printf "%s: %d uncensored onsets\n", c, n[c]
    if (n["EHZ"] < 2 || n["EHE"] < 2 || n["EHN"] < 2) { print "fewer than two onsets per channel"; bad = 1 }
    exit bad
  }' "$work/daemon.txt" || fail "trigger timing"
echo "== daemon PPSD (60 s windows) against the offline engine"
"$bin/examples/ppsd_check" --dir "$work/ppsd" --length 60 "${timing[@]}" | tail -6 || fail "live PPSD differs from the offline engine"
echo "== daemon H/V (10 s windows, triggered windows rejected) against the engine"
"$bin/examples/hvsr_check" --dir "$work/hvsr" "${timing[@]}" | tail -6 || fail "live H/V differs from the engine"
grep -q "^hvsr .*rejected=[1-9]" "$work/daemon.txt" || fail "no H/V window was rejected around the scripted events"
echo "observer_e2e: PASS (Observer $tag $target, binary $got)"

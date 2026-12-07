#!/usr/bin/env bash
# Runs the README's own commands, as printed, so a copy-paste mistake in the
# README fails CI instead of failing a reader. The daemon command is taken
# from the README block that contains "--uplink archive.example:18100"; the
# placeholder host becomes a local sink and --once is appended, nothing else.
#
#   cargo build --release --bins --examples && tools/readme_check/run.sh
#
# Uses ports 30000 and 18100. Cleans up after itself.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
bin="$root/target/release"
work="$(mktemp -d)"
pids=()
cleanup() {
  rc=$?
  for p in "${pids[@]:-}"; do kill "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$work"
  exit "$rc"
}
trap cleanup EXIT
fail() { echo "readme_check: FAIL: $*"; exit 3; }
for b in anyshake-spsc-bridge examples/wal_sink examples/mock_observer examples/uplink_check; do
  [ -x "$bin/$b" ] || fail "$bin/$b is missing: run cargo build --release --bins --examples first"
done

block="$(awk '/^```bash$/{f=1;b="";next} /^```$/{if(f&&b~/--uplink archive\.example:18100/){printf "%s",b;exit} f=0;next} f{b=b $0 "\n"}' "$root/README.md")"
[ -n "$block" ] || fail "no README block with --uplink archive.example:18100"
cmd="$(printf '%s' "$block" | sed -e 's#archive\.example:18100#127.0.0.1:18100#' -e 's#^\./target/release/#'"$bin"'/#')"
cmd="$cmd --once"
printf '%s\n' "$cmd" > "$work/cmd.sh"
bash -n "$work/cmd.sh" || fail "the README command is not valid bash"

cd "$work"
"$bin/examples/wal_sink" --listen 127.0.0.1:18100 --store sink.bin > sink.log 2>&1 & pids+=($!)
"$bin/examples/mock_observer" --seconds 120 --speed 10 > mock.log 2>&1 & pids+=($!)
sleep 1
# No `timeout`: macOS does not ship it. 120 s guard by hand.
bash "$work/cmd.sh" > daemon.txt 2> daemon.err & d=$!; pids+=("$d")
for _ in $(seq 1200); do kill -0 "$d" 2>/dev/null || break; sleep 0.1; done
if kill -0 "$d" 2>/dev/null; then fail "the daemon did not finish within 120 s"; fi
rc=0; wait "$d" || rc=$?
[ "$rc" = 0 ] || fail "daemon exited $rc: $(tail -3 daemon.err)"
[ ! -s daemon.err ] || fail "the README command printed errors: $(head -3 daemon.err)"
end="$(grep '^wal_end' daemon.txt)" || fail "no wal_end line"
grep -q ' undelivered=0 ' <<<"$end" && grep -q ' queue_full=0 ' <<<"$end" \
  && grep -q ' failed=no' <<<"$end" || fail "store and forward incomplete: $end"
appended="$(sed -n 's/.* appended=\([0-9]*\) .*/\1/p' <<<"$end")"
blocks="$(sed -n 's/^session_end .* blocks=\([0-9]*\).*/\1/p' daemon.txt)"
[ "$appended" -gt 0 ] && [ "$appended" = "$blocks" ] || fail "processed $blocks blocks, logged $appended"
# mock_observer's samples are not the simulator's test signal, so only the
# store's count and its sequence numbers are checked here, not the samples.
summary="$("$bin/examples/uplink_check" --store sink.bin 2>/dev/null | grep -E '^uplink_check: [0-9]+ records,' || true)"
delivered="$(sed -n 's/^uplink_check: \([0-9]*\) records,.*/\1/p' <<<"$summary")"
[ "$delivered" = "$appended" ] || fail "sink holds ${delivered:-0} records, daemon logged $appended"
grep -q ' 0 sequence breaks, 0 undecodable,' <<<"$summary" || fail "sink store: $summary"
echo "readme_check: the README daemon command ran as printed: $appended blocks logged and delivered"
echo "readme_check: PASS"

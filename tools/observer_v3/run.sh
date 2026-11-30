#!/usr/bin/env bash
# End-to-end check without hardware: the Explorer simulator streams over TCP,
# AnyShake Observer's own v3 reader code (extracted from a checkout) decodes
# it, and every decoded sample is compared with the test signal.
# Usage: [SEED=n] tools/observer_v3/run.sh /path/to/anyshake/observer [packets] [sim args...]
set -euo pipefail
obs="${1:?path to an anyshake/observer checkout}"; shift
packets="${1:-200}"; shift || true
here="$(cd "$(dirname "$0")" && pwd)"
repo="$here/../.."
tmp="$(mktemp -d)"; trap 'kill $sim 2>/dev/null || true; rm -rf "$tmp"' EXIT
cp "$here/main.go" "$here/stubs.go" "$tmp/"
python3 "$here/extract.py" "$obs" "$tmp/observer_gen.go"
( cd "$tmp" && printf 'module observerv3\n\ngo 1.21\n' > go.mod && GOFLAGS=-mod=mod go build -o reader . )
cargo build --quiet --release --example explorer_sim --manifest-path "$repo/Cargo.toml"
seed="${SEED:-1}"
"$repo/target/release/examples/explorer_sim" --port 30199 --seed "$seed" "$@" & sim=$!
sleep 1
"$tmp/reader" -addr 127.0.0.1:30199 -packets "$packets" > "$tmp/decoded.txt"
grep -E '^(summary|reject)' "$tmp/decoded.txt" | sort | uniq -c
grep -m1 '^gnss' "$tmp/decoded.txt" || true
grep -m1 '^delay' "$tmp/decoded.txt" || true
"$repo/target/release/examples/explorer_sim" --verify "$tmp/decoded.txt" --seed "$seed"

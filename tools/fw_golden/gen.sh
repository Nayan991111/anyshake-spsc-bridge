#!/usr/bin/env bash
# Regenerates tests/data/explorer_fw_golden.txt from the Explorer firmware.
# Usage: tools/fw_golden/gen.sh /path/to/anyshake/explorer
set -euo pipefail
fw="${1:?path to an anyshake/explorer checkout}"
here="$(cd "$(dirname "$0")" && pwd)"
out="$here/../../tests/data/explorer_fw_golden.txt"
tmp="$(mktemp -d)"
cc -std=c11 -O2 -Wall -Wno-unused-parameter \
  -I"$here/stub" -I"$fw/firmware" \
  "$here/harness.c" "$fw/firmware/User/Src/packet.c" "$fw/firmware/User/Src/array.c" -o "$tmp/harness"
{
  echo "# Frames from the Explorer firmware's send_data_packet(), compiled for the host."
  echo "# firmware commit: $(git -C "$fw" rev-parse --short=7 HEAD)"
  echo "# Generator: tools/fw_golden/gen.sh"
  "$tmp/harness"
} > "$out"
rm -rf "$tmp"
echo "wrote $(grep -c '^frame' "$out") frames to $out"

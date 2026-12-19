#!/bin/sh
# Run scripted iOS scenarios and collect their status, frames and guest logs.
# Usage: device-check.sh <device UDID> [output directory] [scenario ...]
set -eu
DEVICE="${1:?usage: device-check.sh <device UDID> [output directory] [scenario ...]}"
shift
if [ "$#" -gt 0 ]; then
    OUTPUT="$1"
    shift
else
    OUTPUT="$(mktemp -d)"
fi
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
exec cargo run --locked --release --manifest-path "$REPO/runtime/Cargo.toml" \
    --example device-check -- check "$DEVICE" "$OUTPUT" "$@"

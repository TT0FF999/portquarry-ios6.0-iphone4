#!/bin/sh
# Launch PortQuarry, wait, and retrieve fresh guest diagnostics on the connected device.
# Usage: device-run.sh <device UDID> <seconds to wait> <output directory> NAME=value ...
set -eu
if [ "$#" -lt 3 ]; then
    echo 'usage: device-run.sh <device UDID> <seconds to wait> <output directory> [NAME=value ...]' >&2
    exit 2
fi
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
exec cargo run --locked --release --manifest-path "$REPO/runtime/Cargo.toml" \
    --example device-check -- record "$@"

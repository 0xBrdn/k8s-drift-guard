#!/usr/bin/env bash
# Usage: demo/record.sh [tape-name ...]   (no argument records every tape)
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p docs/gifs
cargo build --release
if [ "$#" -eq 0 ]; then
  set -- scan output-formats remediate-patch remediate-branch
fi
for name in "$@"; do
  vhs "demo/$name.tape"
done

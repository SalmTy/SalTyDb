#!/usr/bin/env bash
# Builds and tests the workspace on Linux (WSL), from a fresh clone in the
# Linux filesystem (much faster than building on /mnt/c).
#
#   wsl.exe -d Ubuntu-24.04 -- bash "$(wsl.exe wslpath -a tools/linux/test.sh)"
#   (from the checkout; or: bash tools/linux/test.sh [SOURCE])
#
# Needs: build-essential and a Rust toolchain (rustup).
set -euo pipefail
# The checkout this script is in, unless another is named.
src="${1:-$(cd "$(dirname "$0")/../.." && pwd)}"
work="${SALTYDB_LINUX_DIR:-$HOME/saltydb}"
cargo="${CARGO:-$HOME/.cargo/bin/cargo}"
if [ -d "$work/.git" ]; then
  git -C "$work" fetch -q "$src" HEAD
  git -C "$work" reset -q --hard FETCH_HEAD
else
  git clone -q "$src" "$work"
fi
cd "$work"
git log --oneline -1
"$cargo" build --workspace --tests
"$cargo" test --workspace --no-fail-fast

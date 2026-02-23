#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "Installing tmux-tracker binaries to Cargo bin..."
cd "${ROOT_DIR}"

cargo install --path crates/tmux-tracker-cli --locked
cargo install --path crates/tmux-tracker-daemon --locked

echo "Done. Make sure ~/.cargo/bin is in your PATH."


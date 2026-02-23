#!/usr/bin/env bash
set -euo pipefail

echo "Uninstalling tmux-tracker binaries from Cargo bin..."

# These commands fail if the package is not installed; ignore that case.
cargo uninstall tmux-tracker || true
cargo uninstall tmux-tracker-daemon || true

echo "Done."


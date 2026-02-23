#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "Building (release)..."
cd "${ROOT_DIR}"
cargo build --release

echo "Done."


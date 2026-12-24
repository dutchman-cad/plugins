#!/usr/bin/env bash
# Build the host and the Print companion that go into a package. CI and release drafts both
# run this, with the sibling checkouts beside this repository.
set -euo pipefail
cd "$(dirname "$0")/.."
# Both programs must land in one folder: package-bundle.sh looks there.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --locked --release -p dutchman-plugins --bin dutchman-plugins
cargo build --manifest-path ../print/Cargo.toml --locked --release --bin dutchman-print

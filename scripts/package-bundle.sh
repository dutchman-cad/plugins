#!/usr/bin/env bash
# Put the built programs beside the built plugins, try the result, and archive it. CI and
# release drafts both run this.
#
# Needs: component-artifact/examples/ (the built plugins), build-binaries.sh already run,
# ARCHIVE (the .tar.gz to write), PYTHON, and EXE_SUFFIX ('.exe' on Windows).
set -euo pipefail
cd "$(dirname "$0")/.."
: "${ARCHIVE:?set ARCHIVE to the .tar.gz file to write}"
PYTHON="${PYTHON:-python3}"
EXE_SUFFIX="${EXE_SUFFIX:-}"
target="${CARGO_TARGET_DIR:-target}/release"
mkdir -p bundle/examples
cp -R component-artifact/examples/. bundle/examples/
cp "$target/dutchman-plugins${EXE_SUFFIX}" "$target/dutchman-print${EXE_SUFFIX}" bundle/
cp README.md LICENSE-MIT LICENSE-APACHE ATTRIBUTION.md bundle/
# Third-party and sibling license texts; stops on a crate without one.
"$PYTHON" scripts/license-notices.py bundle
# Exercise discovery from outside the package directory.
"bundle/dutchman-plugins${EXE_SUFFIX}" list
"bundle/dutchman-plugins${EXE_SUFFIX}" check bundle/examples/print
# A real terminal session: farm overview, then physical prompts answered n and y.
if [ "${RUNNER_OS:-}" = Windows ]; then "$PYTHON" -m pip install pywinpty==2.0.15; fi
PACKAGE_SESSION_SCRATCH=.build-tmp "$PYTHON" tests/package_session.py bundle
# Artifact ZIPs discard executable bits; the inner tar preserves them.
tar -czf "$ARCHIVE" -C bundle .

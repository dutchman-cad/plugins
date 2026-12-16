# Stop-only Print service regression

Done: added a synthetic HTTP service mode and panel regression in tests/print_api.py. Only 127.0.0.1 is used. No production behavior, request acceptance, README, documentation, changelog, or existing safety test was changed.

Problem x file and line x fix:
- Saved-file failures were not represented by the synthetic service: tests/print_api.py:51, :81, :115, :125. Added a saved-files error mode returning HTTP 500 with an actionable error for every route except printer discovery and the Stop confirmation/execution flow; request bodies are consumed before refusal.
- Existing stop-only coverage did not exercise failures before Stop: tests/print_api.py:597. Added a panel regression checking the detail explanation, hidden Start/pause/resume, enabled Stop after Check and Slice fail, one confirmed Stop request, and disabled Stop after completion.
- Production code already filters controls and displays attention details (plugins/print/src/lib.rs:466 and :1225). No failing test has demonstrated a production defect, so no plugin fix was made.

Checks:
- Python AST syntax validation: passed.
- git diff --check: passed.
- cargo fmt --all: blocked during cargo metadata because ../dutchman-bridge/rust/Cargo.toml is missing. No Rust files changed.
- Gate requested in .lane/gate-request for dutchman-print-plugin, with component smoke coverage requested explicitly. Verdict pending; not waited for per the task's final instruction to request and end.
- Compile, tests (including the new regression), and clippy are unverified. No cargo test, cargo clippy, buildq, network host, or real printer was used. CI must build the host/component and execute tests/smoke.py, which imports PrintSmoke from tests/print_api.py.

REPORT.md and COMMIT_MSG.txt remain untracked and must not be committed.

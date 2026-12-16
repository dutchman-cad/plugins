# Print explanations review

Done: combined both remote branch patches without git metadata writes, using git diff/git show and git apply. No branch test functions were lost (name comparison against both refs passed). The existing host trap/timeout/memory recovery test retains its name and coverage and gains malformed/oversized output cases; rejected-load coverage is included.

Problem × file and line × fix:
- Explanations were limited to selected states and 40 characters; the proposed helper still removed line breaks and stopped at 300 characters × plugins/print/src/lib.rs:605,609,1242 × retain human guidance across states, including recovery after Stop; preserve line breaks and controls for the terminal renderer to escape. Bound text to 1024 Unicode characters (4096 bytes maximum). Raw state codes remain suppressed outside fault states.
- Service status strings in check reports lost recovery instructions × plugins/print/src/lib.rs:696 × use the longer service-text limit; bound the assembled report line as well. Other short() uses describe names, IDs, steps, or widget status rather than service explanations.
- Python assertions did not exercise line breaks, terminal escaping, long guidance, or cleared live-job metadata after Stop × tests/print_api.py:242,599,609,624 × add exact newline/escape expectations, state coverage, button assertions before/after Stop, and idle/cancelled/no-live-job assertions. Saved-file failures still permit only list/Stop/Stop review in the synthetic server, which binds only 127.0.0.1.
- Host tests from the second branch were absent × host/src/runtime.rs:1377,1412,1472 × include all branch additions; compare exact expected messages to current implementation. No request/config validation was tightened.
- Display behavior documentation × docs/print.md and changelog.d/print-explanations.md × describe guidance and Stop behavior. README.md was not edited.

Checks:
- Python AST parse: passed (syntax only).
- git diff --check: passed.
- Branch function/test-name retention comparison: passed for both branches.
- cargo fmt --all: blocked by missing ../../dutchman-bridge/rust/Cargo.toml.
- Formatting changed Rust sources via an isolated .lane/fmt manifest with cargo fmt: passed.
- Gate requested for dutchman-print-plugin and dutchman-plugins in .lane/gate-request. No verdict available at completion. Per the task-specific instruction, did not wait.
- Compile, Rust/Python integration tests, and clippy are UNVERIFIED. No cargo test, clippy, buildq, or network operations were run. CI must verify compilation, exact runtime output, WAT fixtures, and safety tests.

REPORT.md and COMMIT_MSG.txt are delivery notes only; leave untracked. No commit, staging, or push performed.

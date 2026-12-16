# Print Stop reachability

Done: carried forward the unmerged origin/lane/plugins-print-api-errors implementation and in-memory API mock through file edits, without modifying git metadata. Added seven control regression tests covering all 28 control/failure combinations, each in printing and paused states (56 cases). No labels or layout changed.

Each case fails the command, checks its confirmation is consumed, rejects replay with the old approval, renders and checks Stop is enabled, and checks fresh review behavior. The rendering mock rejects physical command routes and host execution. Rendering may request confirmation challenges and read queue/history data. Dispatch obtains its fresh review through the review path used during rendering.

| Control | 409 | 503 | Timeout | Malformed reply |
| --- | --- | --- | --- | --- |
| start | `start_failures_keep_stop_reachable` | `start_failures_keep_stop_reachable` | `start_failures_keep_stop_reachable` | `start_failures_keep_stop_reachable` |
| pause | `pause_failures_keep_stop_reachable` | `pause_failures_keep_stop_reachable` | `pause_failures_keep_stop_reachable` | `pause_failures_keep_stop_reachable` |
| resume | `resume_failures_keep_stop_reachable` | `resume_failures_keep_stop_reachable` | `resume_failures_keep_stop_reachable` | `resume_failures_keep_stop_reachable` |
| cancel | `cancel_failures_keep_stop_reachable` | `cancel_failures_keep_stop_reachable` | `cancel_failures_keep_stop_reachable` | `cancel_failures_keep_stop_reachable` |
| stop | `stop_failures_keep_stop_reachable` | `stop_failures_keep_stop_reachable` | `stop_failures_keep_stop_reachable` | `stop_failures_keep_stop_reachable` |
| clear | `clear_failures_keep_stop_reachable` | `clear_failures_keep_stop_reachable` | `clear_failures_keep_stop_reachable` | `clear_failures_keep_stop_reachable` |
| dispatch | `dispatch_failures_keep_stop_reachable` | `dispatch_failures_keep_stop_reachable` | `dispatch_failures_keep_stop_reachable` | `dispatch_failures_keep_stop_reachable` |

Checks:
- cargo fmt --all: blocked before formatting because the workspace's adjacent dutchman-bridge/rust/Cargo.toml is missing.
- Changed Rust file formatted directly with installed stable rustfmt.
- git diff --check: passed.
- Compile, tests and clippy are unverified.
- Lane-gate requested with -p dutchman-print-plugin. Queue reported 170 requests ahead initially. No verdict received; stopped waiting at the owner's explicit request. .lane/gate-request remains in place.
- No cargo tests, clippy, buildq jobs, network hosts or real printers were invoked.

Still to test: lane-gate compilation, the new regressions and existing safety tests, workspace formatting, and clippy. A green verdict is not claimed.

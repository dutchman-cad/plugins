# Print panel wording

Changed text only; request paths, validation conditions, control availability and service error passthrough are unchanged. README.md was not edited. Neutral status labels, headings, estimates, empty history/queue notices and button labels remain descriptive.

## Problems, worst first

- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:181 × fix: .ok_or_else(|| invalid("No printer is selected. Choose a printer."))
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:198 × fix: .ok_or_else(|| invalid("No queued job is selected. Choose a queued job."))
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:207 × fix: "This action is not supported yet. Choose a different action.",
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:220 × fix: "This printer does not support this action yet. Choose a different action.",
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:258 × fix: "Print service sent an unusable review. Request a new review.",
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:272 × fix: invalid("There is no current review for this action. Request a new review.")
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:280 × fix: "The review summary is missing. Request a new review.",
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:331 × fix: "No prepared job is selected. Slice the selection first.",
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:373 × fix: invalid("This action has no printer selected. Choose a printer for this action.")
- Problem: Review and action refusals lacked a clear next step × plugins/print/src/lib.rs:411 × fix: "The prepared job does not match this printer. Slice the selection for this printer.",
- Problem: Response errors used technical language or multiple next steps × plugins/print/src/lib.rs:95 × fix: "Print service sent an unreadable reply. Check the service before trying again.",
- Problem: Response errors used technical language or multiple next steps × plugins/print/src/lib.rs:106 × fix: "Print service denied access. Check your access settings before trying again."
- Problem: Response errors used technical language or multiple next steps × plugins/print/src/lib.rs:111 × fix: 409 | 422 => "Print service refused the command. Request a new review.",
- Problem: Response errors used technical language or multiple next steps × plugins/print/src/lib.rs:114 × fix: 500..=599 => "Print service failed. Check the service before trying again.",
- Problem: Response errors used technical language or multiple next steps × plugins/print/src/lib.rs:136 × fix: "The upload or job details are too large. Prepare a smaller job before trying again."
- Problem: Malformed lists and reports gave no recovery step × plugins/print/src/lib.rs:157 × fix: "Print service sent an unreadable printer list. Refresh the panel.",
- Problem: Malformed lists and reports gave no recovery step × plugins/print/src/lib.rs:429 × fix: "Print service sent an unreadable printer check. Check the service before trying again.",
- Problem: Malformed lists and reports gave no recovery step × plugins/print/src/lib.rs:935 × fix: .ok_or_else(|| invalid("Print service sent an unreadable queue. Refresh the panel."))?;
- Problem: Malformed lists and reports gave no recovery step × plugins/print/src/lib.rs:937 × fix: invalid("Print service sent unreadable printer suggestions. Refresh the panel.")
- Problem: Malformed lists and reports gave no recovery step × plugins/print/src/lib.rs:948 × fix: invalid("Print service sent an unreadable queued job. Refresh the panel.")
- Problem: Malformed lists and reports gave no recovery step × plugins/print/src/lib.rs:1041 × fix: "Print service sent unreadable print history. Refresh the panel.".into(),
- Problem: Panel notices lacked clear operator guidance × plugins/print/src/lib.rs:856 × fix: "Queue information is unavailable. Refresh the panel.".into(),
- Problem: Panel notices lacked clear operator guidance × plugins/print/src/lib.rs:865 × fix: "No printers are available. Check the service settings.".into(),
- Problem: Panel notices lacked clear operator guidance × plugins/print/src/lib.rs:985 × fix: items.push(text("This queued job still reserves its printer after a start attempt. Check the job and printer before removing it.".into()));
- Problem: Panel notices lacked clear operator guidance × plugins/print/src/lib.rs:1090 × fix: "This printer is no longer available. Choose another printer.",
- Problem: Panel notices lacked clear operator guidance × plugins/print/src/lib.rs:1128 × fix: invalid("This job is no longer in the queue. Refresh the panel.")
- Problem: Panel notices lacked clear operator guidance × plugins/print/src/lib.rs:1310 × fix: "This printer only reports its status. Use its own controls to operate it."

## Tests and checks

- Added unit cases for missing printer/queue/job, unsupported actions, mismatched prepared jobs, missing/stale review, malformed and oversized responses. Existing response/upload unit expectations updated. These cases have not compiled.
- Updated tests/print_api.py wording assertions for review, monitoring, removed printers and upload guidance; existing Stop-availability checks remain intact.
- Python syntax parsing and git diff --check passed.
- cargo fmt --all was attempted but could not load the missing sibling dutchman-bridge/rust/Cargo.toml. Formatted the changed Rust file with the installed stable rustfmt directly.
- No cargo test, clippy or buildq ran. Compile, tests and clippy are unverified. Gate requested in .lane/gate-request; no verdict awaited, per the task-specific finish instruction.

## Constraints and blocked checks

- The checkout is dutchman-cad/plugins, not print. docs/print.md and changelog.d do not exist. Updated the existing print discussion in spec/plugin-interface.md; did not create misplaced print-repo documentation.
- Rechecked origin/lane/print-batch4-combined before finishing: its remote-tracking ref is absent. A live comparison is blocked by the no-network rule; no fetch or network host was contacted.
- Gate verdict: pending/unverified. The prescribed dutchman-print crate request may need adjustment by the gate because this checkout is the plugins workspace.

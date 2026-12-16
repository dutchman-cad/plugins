# Print panel sent: false

Done: Stop, Cancel, Pause and Resume preserve service errors, explicitly report that nothing happened at the printer for sent: false, consume confirmation and refresh status. Absent fields retain uncertain-outcome behavior. No command retry, interface change, configuration restriction or README edit.

Problem 1 — plugins/print/src/lib.rs:295 — explicit non-dispatch was treated like an uncertain failure; Pause/Resume non-409 failures did not refresh. Fix: recognize explicit false for the four controls, reconcile status and append the non-dispatch message. Added unit and synthetic 127.0.0.1 API coverage for explicit false and absent fields; retained existing safety tests.

Problem 2 — Cargo.toml: workspace host dependency requires missing sibling dutchman-bridge/rust/Cargo.toml. cargo fmt --all could not load metadata; standalone rustfmt is unavailable. No dependency changes made.

Problem 3 — requested origin/lane/print-batch4-combined reference is absent. Remote lookup failed because github.com could not resolve; final local reference check also failed. Comparison is blocked.

Documentation: updated existing Fleet controls section in SPEC-NOTES.md. This plugins repository has no docs/print.md or changelog.d; README and plugin interface spec untouched.

Checks: Python AST syntax PASS; git diff --check PASS. Gate requested for dutchman-print-plugin. Compile, tests and clippy are unverified. Per task instruction, no cargo tests, clippy or buildq ran and the lane does not wait for the gate.

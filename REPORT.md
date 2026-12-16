# Bed-check reason in Print

Done: render the optional needs_clearing_reason immediately beside the existing Bed is clear control, using service_text. Missing, invalid or empty reasons retain the existing wording. Stop controls and request acceptance are unchanged. README.md is unchanged.

Problems, worst first (problem × file and line × fix):
- Missing bed-check explanation × plugins/print/src/lib.rs:1277 × render the cleaned optional reason before the control; unit coverage at plugins/print/src/lib.rs:1580 covers cleanup, missing/invalid/empty values and Unicode size bounds. Integration coverage at tests/print_api.py:640 covers present and absent fields, Stop/Cancel/restart reasons, unchanged controls across states and suppression when no check is needed.
- Undocumented additive field × SPEC-NOTES.md:202 × describe cleanup and older-service fallback in the existing Print API v1 entry.

Checks: Python AST syntax passed; git diff --check passed. cargo fmt --all was attempted but failed because host depends on the missing sibling dutchman-bridge/rust/Cargo.toml. Standalone rustfmt is not installed. No cargo test, clippy or buildq was run. Compile, tests and clippy are unverified. Gate requested in .lane/gate-request; verdict pending, not observed before ending as instructed. This checkout's crate is dutchman-print-plugin, not dutchman-print.

Blocked: comparison with origin/lane/print-batch4-combined. Checked initially and again before finishing; this remote-tracking ref is absent. Network access is prohibited, so its moving head could not be fetched or compared. No external source was read and no printer was contacted.

The task-specific SPEC-NOTES.md update is complete. The generic docs/print.md and changelog.d paths do not exist in this plugins checkout; no unrelated documentation paths were created.

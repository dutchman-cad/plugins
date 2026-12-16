# Print service save warning

Done: show the exact plain warning once in the Print section when the selected printer has a non-null last_save_failed_at. No time calculations, extra requests, validation restrictions, or button changes. Missing/null fields show nothing new.

Problem × plugins/print/src/lib.rs:1261 × fix: state-save failures were invisible; render the service guidance for the selected printer. Added save_failure_warning_follows_selected_report covering timestamp zero, missing/null fields, and absent selection.

Problem × tests/print_api.py:629 × fix: synthetic API coverage now checks warning visibility when changing selection, its absence after recovery, and unchanged buttons. Servers remain loopback only.

Done: document the behavior in the existing printing topic at spec/plugin-interface.md:1161. README.md unchanged. This plugins repository has no docs/print.md or changelog.d convention.

Checks: rustfmt --edition 2024 passed via /var/home/ray/.cargo/bin/rustfmt; Python AST syntax passed; git diff --check passed. The initial PATH rustfmt invocation was unavailable; cargo fmt --all could not resolve the missing sibling dutchman-bridge/rust/Cargo.toml, so the changed Rust file was formatted directly.

Compile, tests, and clippy are unverified. No cargo builds, tests, clippy, or buildq were run. Requested validation through .lane/gate-request; did not wait, as the task explicitly instructs finishing after the request.

Blocked: origin/lane/print-batch4-combined is absent locally, checked initially and again before finishing with git show-ref --verify. Network access is prohibited, so its moving upstream state could not be compared.

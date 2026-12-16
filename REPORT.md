# Print upload error guidance

Done: status handling, Rust unit cases, loopback integration cases, documentation and changelog. README.md is unchanged.

Problem × file and line × fix:
- Service messages replaced actionable status guidance × plugins/print/src/lib.rs:42,137 × upload responses now retain the full service message and append guidance: 500 checks the service, 413 reduces upload/job fields, 400 retries the upload. Other commands retain existing error handling; no Start retry or Stop gating was added.
- Missing status regression cases × plugins/print/src/lib.rs:1348 × unit cases cover 500/413/400 messages, empty errors and successful uploads.
- Missing Stop-after-upload-failure coverage × tests/print_api.py:613 × fake loopback service returns each status after draining the request body; each case checks the diagnosis, guidance, enabled Stop and one Stop request with no Start.
- Error guidance undocumented × SPEC-NOTES.md:194 × updated the existing Print API section; added changelog.d/print-upload-errors.md. This checkout has no docs/print.md, so its requested existing section cannot be edited.

Checks: rustfmt --edition 2024 on the changed Rust file passed (using /var/home/ray/.cargo/bin/rustfmt because rustfmt was absent from PATH). Python ast.parse and git diff --check passed. No cargo test, clippy or buildq was run. Requested -p dutchman-print in .lane/gate-request. Per the task’s final instruction, finishing without waiting for CI. Compile, tests and clippy are unverified; both new test groups still need CI execution.

Gate verdict at report time:
No verdict available; compile, tests and clippy are unverified.

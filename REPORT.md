# Print API errors

Implemented status-specific actionable fallbacks, preservation of nonempty server
error messages, a 4 MiB response parsing cap, and clear malformed JSON handling.
Physical command failures consume their confirmation and disable the control;
rendering does not obtain a replacement review or repeat a refused command.
An explicit successful review restores the control. Failed confirmation requests
also block automatic review retries. No panel labels or layout were changed.
README.md documents recovery; changelog.d/print-api-errors.md records the change.
No vendored print-api.md was found; only this repository's encoded API was used.

Tests added in plugins/print/src/lib.rs (in-process local net::fetch mock,
not a listening HTTP server; no real service, printer, or network contacted):
- Refused (400, 409, 422, 429): api_refusals_preserve_messages_and_disable_repeat.
- Unavailable (503): api_unavailable_preserves_message_and_disables_repeat.
- Not found (404): api_not_found_preserves_message_and_disables_repeat.
- Auth (401, 403): api_auth_preserves_message_and_disables_repeat.
- Server error (500): api_server_error_preserves_message_and_disables_repeat.
- Malformed JSON (200, 503): api_malformed_json_disables_repeat.
- Transport timeout and HTTP 504: api_timeout_disables_repeat.
- Empty/blank errors: api_empty_errors_have_actionable_fallbacks.
Each test checks the error text, consumed confirmation, disabled control, and
absence of additional API calls during control rendering.

Checks:
- cargo fmt --all: blocked by missing sibling dutchman-bridge/rust/Cargo.toml.
- Direct stable rustfmt on the changed Rust file: passed.
- git diff --check: passed.
- Required gate (-p dutchman-print-plugin): GATE NOT RUN: lane-gate does not
  serve plugins yet (no push target). Its response says to tell server-setup;
  no external message was sent. Local cargo tests/clippy/buildq were not run,
  as required by the override.

Blocked: green gate acceptance and confirmation of compilation/tests/clippy.
Tests remain unrun and require CI once this repository has a supported gate.
HTTP socket integration coverage is also still needed; the new regression tests
exercise the plugin's imported local API transport with deterministic mock replies.

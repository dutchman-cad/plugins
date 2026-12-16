# Print panel wording

- Done — problem: this branch lacks sent=false reassurance handling; plugins/print/src/lib.rs:299; fix: preserve the service diagnosis and append reassurance only for an explicitly unsent command whose text lacks the three specified phrases (case-insensitive). Tests at lines 1539 and 1564 cover all four example messages, uppercase wording, generic failures, and absent/true sent values. Confirmation consumption and refresh behavior remain intact.
- Done — problem: API expectations do not cover duplicate reassurance; tests/print_api.py:536 and :561; fix: synthetic server replies include sent=false, with panel assertions for both appended and suppressed reassurance and a single Stop attempt.
- Done — problem: documented command-error wording needs the new rule; SPEC-NOTES.md:194; fix: update the existing Fleet controls section. README.md untouched.
- Blocked — requested moving-branch comparison: origin/lane/print-batch4-combined is absent locally, including the final recheck. Network access is prohibited, so its current contents could not be checked.

Checks: rustfmt --edition 2024 and its --check passed using /var/home/ray/.cargo/bin/rustfmt (not on PATH). Python AST syntax check and git diff --check passed. No cargo builds, cargo tests, clippy or buildq run. Gate requested for the actual crate dutchman-print-plugin; no verdict available at finish. Compile, tests and clippy are unverified; CI must run Rust and API regression tests. No network hosts contacted. REPORT.md and COMMIT_MSG.txt remain unstaged and untracked.

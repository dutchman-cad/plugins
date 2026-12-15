# Host failure-path tests

Done: added and strengthened synthetic-component tests in host/src/runtime.rs. No production behavior or panels changed; no production crash identified. Added docs/host-failure-tests.md and a Command line and install changelog fragment.

| Branch | Test | Assertions and recovery |
| --- | --- | --- |
| Plugin load failure | rejected_loads_do_not_poison_the_host | Exact listing-only and component size-limit messages; valid component loads after each failure |
| Bad manifest | rejected_loads_do_not_poison_the_host | Exact Invalid plugin.json and Manifest exceeds 16 KiB messages; valid component loads afterward |
| Version mismatch | rejected_loads_do_not_poison_the_host | Exact Unsupported API and Component exports a different plugin world messages; valid component loads afterward |
| Plugin crash | trap_timeout_and_memory_breach_get_fresh_instances | Existing synthetic unreachable trap now asserts trap type and exact trap message; successful call afterward |
| Plugin timeout | trap_timeout_and_memory_breach_get_fresh_instances | Existing infinite loop now asserts exact limit: call deadline; successful call afterward |
| Memory exhaustion | trap_timeout_and_memory_breach_get_fresh_instances | Existing memory growth breach now asserts exact limit: total linear memory; successful call afterward |
| Malformed message | trap_timeout_and_memory_breach_get_fresh_instances | New guest reply containing invalid JSON; exact expected value at line 1 column 1; successful call afterward |
| Oversized message | trap_timeout_and_memory_breach_get_fresh_instances | New guest reply over 4 MiB; exact JSON exceeds 4 MiB; successful call afterward |

Existing validation.rs already covers manifest ranges, unknown fields, unsupported permissions, duplicate entries, and JSON caps. Existing runtime tests also cover importer stream caps, host denials, and panel validation. The new tests require no built example components, network access, or real devices. Guest deadlines allow five seconds per transaction.

Checks:
- cargo fmt --all: blocked by missing sibling dependency /var/home/ray/builds/worktrees/dutchman-bridge/rust/Cargo.toml.
- Installed stable rustfmt, invoked directly on host/src/runtime.rs: passed.
- git diff --check: passed.
- Gate request: -p dutchman-plugins. Waited for result: GATE NOT RUN: lane-gate does not serve plugins yet (no push target). Tell server-setup; until then the tests stay unrun.
- No cargo tests, clippy, or buildq jobs run, as instructed.

Blocked: required green lane-gate acceptance. Host tests, workspace formatting, and clippy still need PR CI or a configured gate. No claim of compilation or passing tests is made. REPORT.md and COMMIT_MSG.txt must remain untracked; .lane contains gate metadata only and must not be added.

# Report: read-only Check entry in the Print plugin

## Changed
- `plugins/print/plugin.json`, `examples/print/plugin.json`: `check` entry (action, read, `printer: id`).
- `plugins/print/src/lib.rs`: entry, "Check printer" panel button, readable report, one unit test.
- `tests/print_api.py`: fake route, two tests; `panel_buttons` leaves out the Check button.
- `README.md`: describes the entry.
- No `docs/` or `changelog.d/` in this repository, so neither was added.

## Checks
- `cargo test --locked --release -p dutchman-print-plugin` through buildq: 8 passed, 0 failed.
- rustfmt check of the plugin source, manifest JSON parse, Python syntax: passed.
- Not run: wasm32-wasip2 clippy and build, `dutchman-plugins check`, `tests/smoke.py` (includes
  `tests/print_api.py`). The first worker had no wasm32-wasip2 target; the rerun waited about
  90 minutes for the worker that has it and was cancelled. CI on the PR runs these.

## Unverified
- The shape of each read's `status` (state and temperature field names) is assumed.
- `tests/print_e2e.py` is unchanged: the pinned `PRINT_REV` has no check route yet.
- The host gives a local request 20 s, so a check with a longer budget would time out.

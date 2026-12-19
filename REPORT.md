# Report
The Print panel now adds "Nothing happened at the printer." only when the service text does not already contain "nothing was sent", "not sent" or "was not sent" (case-insensitive). This covers the service-restarted message too, via `with_nothing_happened` in `plugins/print/src/lib.rs`.

Tests: new unit test `nothing_happened_line_is_added_once` (both cases, including the restart text); the existing not-sent unit test now expects no repeat; `tests/print_api.py` not-sent test now asserts the line is absent.

Compile and tests are unverified: no cargo or buildq on this machine. `python3 -m py_compile` was run on tests/print_api.py. `rustfmt --edition 2024` was run on lib.rs. Nothing refused.

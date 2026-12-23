# Waiting jobs in the Print panel

## Changed
- `plugins/print/src/waiting_jobs.rs` (new): reads the list, draws it, and adds one job to the queue.
- `plugins/print/src/lib.rs`: 4 lines outside tests (module, draw call, button press), 4 in the test mocks.
- `README.md`: a paragraph about Waiting jobs. This repository has no changelog folder, so there is no fragment.
- Tests: `plugins/print/src/tests/waiting.rs` (9 new), `tests/print_api.py` (3 new, the list added to the hung-read test, mock routes).

## Behavior the brief did not spell out
- A list that gets no answer is not asked for again for 5 minutes. Otherwise every 5-second refresh could wait 20 seconds before drawing Stop.
- An unclear Add is also noted beside the job until the job is queued or gone, because the error line disappears at the next refresh.
- One drawing can send an Add once. A press made after the selected printer changed sends nothing.
- The host refuses the whole panel, Stop included, for a control id over 64 bytes. A job id over 54 bytes gets a text instead of a button.
- Queued jobs count among the five shown, as the brief says. Five newer queued jobs therefore hide older waiting ones; the "more" line shows that there are others.

## Ran and saw (buildq, print panel crate alone in a scratch workspace, since removed)
- Unit tests: 73 passed, 3 failed. All 9 new ones passed. The unchanged base branch fails the same 3 (64 passed, 3 failed).
- Clippy on all targets: clean except one complaint in the base's `queue_view.rs:58` (needless lifetime), which I allowed for that run.
- Release build for wasm32-wasip2: succeeded.

## The base branch's tests do not compile (not touched here)
The new unit tests cannot run in this worktree until this is fixed. I patched only the scratch copy.
- `use panel::Guest;` is missing in `a_slow_call_draws_without_asking_and_offers_stop`, `nothing_is_started_from_an_old_status`, `a_stop_never_moves_to_another_printer_silently` and `unavailable_totals_say_why`.
- `not_sent_refreshes_status_and_requires_a_new_control_review` uses an undefined `expected`; I used `REFUSAL`.
- With those patched, these still fail: `dispatch_failures_keep_stop_reachable`, `not_sent_start_and_clear_refusals_say_nothing_happened`, `queue_review_binds_entry_printer_job_and_expiry`. From reading: the last expects the old shared dispatch key. The other two save a dispatch review directly, without listing it in `dispatch_reviews`, so `forget_reviews` does not drop it.

## Not run
- `tests/print_api.py`, including the 3 new tests and the hung-read case: only checked that the file parses. The host needs `../dutchman-bridge` and `../print`, which are not on this machine.
- `cargo fmt --all` fails here for the same reason. I ran `rustfmt` on the panel crate's files instead.
- Nothing was tried against a real print service with the new route. Its fields come from the `print-api.md` supplied with the brief.
- The Print component size in the README table was not updated.
- buildq refused `--work` on this machine, so `run.sh` was not used.

No facts about other programs come from memory.

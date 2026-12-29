---
name: testing
description: How gym-booking tests are written - setup, permission, CSRF, race and time tests. Use when writing or judging any test.
---

# Testing

Unit tests sit in the module they test; integration tests sit in `tests/` and use only the public API. Required security tests: `docs/SECURITY.md`, section 14.

## Setup

- Use a real SQLite file per test through the shared helper, with a name unique across all tests, and run the real migrations. No in-memory database and no database mocks.
- Drive HTTP through the real router with `tower::ServiceExt::oneshot`, so all middleware runs. Open a socket only to test the server itself.
- Pass a fixed clock. Never sleep; for timeouts use Tokio's paused time.
- Shared integration helpers go in `tests/common/mod.rs`, owned by `qa-tester`. Unit tests in `src/` do not need a database; test SQL from `tests/`. Seed only what the test needs, with `@example.test` emails.
- Tests return `Result` and use `?`, not `unwrap`.

## What to cover

Name the test after the rule, such as `member_cannot_cancel_another_members_booking`. For each rule:

- **Works:** the allowed case, checking the response and the stored row.
- **Boundary:** just before, exactly at and just after a limit or cutoff.
- **Refused:** each reason has its own test, checking the exact error, the safe client text and that the database did not change.
- **Access:** a table of every route against no session, each wrong role, suspended user and another user's record. Adding a route without a row must fail.
- **CSRF:** missing, wrong and another session's token, and a foreign `Origin`.
- **Input:** empty, too long, wrong type, unknown field, `<script>` shown escaped, quotes in SQL values.
- **Leaks:** put a marker in the secret or internal error, then assert that it is absent from the response and the captured logs.

## Races

- Start more tasks than there are places with `JoinSet` on a multi-thread runtime, released together by a `Barrier`.
- Assert exact totals: with 8 places and 40 members, 8 succeed, 32 are refused as full, and 8 rows exist. "Busy" is not a pass: if it appears, report it rather than lowering the numbers.
- Also test one member submitting twice at once, and booking against cancelling.

## Proof

- A security test must fail without its control. If you own the control, switch it off briefly, watch the test fail, and restore it. Otherwise confirm it with a missing setup step or a wrong expectation.
- Pair each refusal with a similar request that succeeds; otherwise a broken route looks like a secure one.
- Never ignore, loosen or retry a flaky test. Find the cause or report it.

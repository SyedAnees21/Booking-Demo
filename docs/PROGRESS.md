# Progress registry

The state of the current plan. Only the orchestrator edits this file, and updates it whenever a task changes status. Read it first in every session.

## Status values

| Status | Meaning |
|---|---|
| `todo` | Agreed, not started |
| `doing` | An agent is working on it |
| `checking` | The agent says it is done; the orchestrator is verifying it |
| `in review` | The orchestrator verified it; waiting for the owner |
| `completed` | The owner approved it. Only the owner's own words set this. |
| `rework` | Failed the orchestrator's or the owner's check; the note says why |
| `blocked` | Cannot continue; the note says what is needed and from whom |

## Current plan

Approved by the owner on 2026-12-30, including both policies that were open.

Each feature is one increment: it is built, tested, reviewed and handed to the owner before the next one starts.

| # | Feature | Result the owner can check | Status |
|---|---|---|---|
| 1 | Server base | Styled home page and safe error pages | `completed` |
| 2 | Login, roles and permissions | Create the owner, sign in and out, be refused without permission | `todo` |
| 3 | Owner: users | Create, activate, suspend and restore trainers and members | `todo` |
| 4 | Owner: settings and classes | Set time zone and cutoff; manage class types | `todo` |
| 5 | Owner: single sessions | Create, edit and cancel dated sessions | `todo` |
| 6 | Owner: recurring schedules | Save a weekly schedule and see its sessions | `todo` |
| 7 | Member | Timetable, booking, cancelling; owner's view of all bookings | not broken down |
| 8 | Trainer | Own sessions and attendance; owner's attendance corrections | not broken down |
| 9 | Final attack round | Report of what was attacked and what held | not broken down |

The permissions, services and policies (P1 to P12) are in `docs/ARCHITECTURE.md`, sections 5 and 6.

### Open points

- One address can still hold all 512 connections by reconnecting. Decide on a limit per address when planning feature 2, along with the login limits.
- Backup and restore must be documented and tested; planned for feature 9.
- Decide before the first feature that writes whether `/health` means only that the database can be read, or that the server can also write.
- Pages that write need a way to check whether a timed-out action was completed before trying again.
- From the second security pass on feature 1, still open:
  - Low: if nothing reads the console log, the server freezes and cannot stop. Documented; a bounded log queue would remove it.
  - Latent: a streamed response can outlive a stop. No response is streamed today. One check in `poll_flush` in `src/server/connections.rs` fixes it.
  - No test covers the second `refuse_existing` in `publish`, or `shutdown_background` in `src/main.rs`.

### Tasks

Done means: the stated result works, its tests pass, and the four checks pass.

| ID | Task | Agent | Depends on | Status | Evidence or note |
|---|---|---|---|---|---|
| **1** | **Server base** | | | | |
| 1.1 | Clear the old code; trim dependencies; revise `ARCHITECTURE.md` and `SECURITY.md` | orchestrator | | `completed` | Bare project passes all four checks; docs match the agreed design |
| 1.2 | Config, errors, console logging, `AppState`, startup and shutdown | `backend-dev` | 1.1 | `completed` | Late requests are cancelled and have ended before the database closes, at most 17 s in all; the real port is logged. Reviewed by the owner, fixed in round 2; tested and security-reviewed |
| 1.3 | Read and write pools, migrations, `init-db` | `backend-dev` | 1.2 | `completed` | `init-db` builds under a temporary name and publishes in one step, never replacing a file. Reviewed by the owner, fixed in round 2; tested and security-reviewed |
| 1.4 | Router, middleware, error pages, health check | `backend-dev` | 1.2 | `completed` | Neutral timeout page. Reviewed by the owner, fixed in round 2; tested and security-reviewed |
| 1.5 | Base layout, home and error pages, CSS | `frontend-dev` | | `completed` | Compiled and viewed on the real server; no overflow at 320px; keyboard focus visible |
| 1.6 | Tests: limits, timeout, headers, safe errors, pools, shutdown | `qa-tester` | 1.3, 1.4, 1.5 | `completed` | 41 integration tests on Windows, 44 on Linux (111 and 115 with unit tests). Late requests, their rollback, the orderly close, killed and simultaneous `init-db` runs are now covered |
| 1.7 | Security review | `security-reviewer` | 1.6 | `completed` | Two passes: nothing critical, high or medium. First-pass findings fixed; the second left 1 low, 1 latent and 2 untested controls, see Open points |
| **2** | **Login, roles and permissions** | | | | |
| 2.1 | Tables: users, sign-in sessions. One owner enforced by a unique index | `backend-dev` | 1 | `todo` | |
| 2.2 | `Role`, permission types, `Grant<P>` and the full role and permission table with unit tests | `backend-dev` | 1 | `todo` | |
| 2.3 | Password hashing, random tokens, login guard | `backend-dev` | 1 | `todo` | New direct dependencies need approval |
| 2.4 | `AuthService`: sign in, sign out, load session; `create-owner` | `backend-dev` | 2.1, 2.3 | `todo` | |
| 2.5 | Private by default, `Grant` and CSRF extractors, login and owner home routes | `backend-dev` | 2.2, 2.4 | `todo` | |
| 2.6 | Login page, navigation by role, owner home | `frontend-dev` | 2.5 | `todo` | |
| 2.7 | Tests: sessions, CSRF, throttling, no account leaks, every route against every role | `qa-tester` | 2.6 | `todo` | |
| 2.8 | Security review and penetration test | `security-reviewer`, `pentester` | 2.7 | `todo` | |
| **3** | **Owner: users** (P1 to P5, P10) | | | | |
| 3.1 | Table: activation codes. `UserService`: list, create, suspend, restore, reissue code | `backend-dev` | 2 | `todo` | |
| 3.2 | Activation: check code, set password, use once, throttled | `backend-dev` | 3.1 | `todo` | |
| 3.3 | Routes under `/owner/users` and `/activate` | `backend-dev` | 3.2 | `todo` | |
| 3.4 | User list, new user form, one-time code page, activation page | `frontend-dev` | 3.3 | `todo` | |
| 3.5 | Tests: each policy, role in the form ignored or refused, code reuse and expiry, sign-ins ended | `qa-tester` | 3.4 | `todo` | |
| 3.6 | Security review and penetration test | `security-reviewer`, `pentester` | 3.5 | `todo` | |
| **4** | **Owner: settings and classes** (P5, P6, P10) | | | | |
| 4.1 | Settings table and `SettingsService` with a valid time zone and a bounded cutoff | `backend-dev` | 3 | `todo` | |
| 4.2 | Classes table and `ClassService`: list, create, edit, retire | `backend-dev` | 3 | `todo` | |
| 4.3 | Routes under `/owner/settings` and `/owner/classes` | `backend-dev` | 4.1, 4.2 | `todo` | |
| 4.4 | Settings and class pages | `frontend-dev` | 4.3 | `todo` | |
| 4.5 | Tests: limits, invalid zone, escaping, retired classes, access | `qa-tester` | 4.4 | `todo` | |
| 4.6 | Security review and penetration test | `security-reviewer`, `pentester` | 4.5 | `todo` | |
| **5** | **Owner: single sessions** (P4 to P7, P10) | | | | |
| 5.1 | Sessions table and `SessionService`: list, create, edit, cancel | `backend-dev` | 4 | `todo` | |
| 5.2 | Local time to UTC, refusing times skipped or repeated by a clock change | `backend-dev` | 4 | `todo` | |
| 5.3 | Suspending a trainer checks upcoming sessions | `backend-dev` | 5.1 | `todo` | |
| 5.4 | Routes under `/owner/sessions` | `backend-dev` | 5.1, 5.2 | `todo` | |
| 5.5 | Session list, form and cancel confirmation | `frontend-dev` | 5.4 | `todo` | |
| 5.6 | Tests: each policy, time boundaries, clock changes, access | `qa-tester` | 5.5 | `todo` | |
| 5.7 | Security review and penetration test | `security-reviewer`, `pentester` | 5.6 | `todo` | |
| **6** | **Owner: recurring schedules** (P5, P7 to P10) | | | | |
| 6.1 | Schedules table and `ScheduleService`: list, create, edit, stop | `backend-dev` | 5 | `todo` | |
| 6.2 | Generate eight weeks without duplicates; report skipped times; extend | `backend-dev` | 6.1 | `todo` | |
| 6.3 | Routes under `/owner/schedules` | `backend-dev` | 6.2 | `todo` | |
| 6.4 | Schedule list, form and result page | `frontend-dev` | 6.3 | `todo` | |
| 6.5 | Tests: repeat runs, two at once, clock changes, edits leave sessions alone | `qa-tester` | 6.4 | `todo` | |
| 6.6 | Security review and penetration test | `security-reviewer`, `pentester` | 6.5 | `todo` | |

Before the first agent starts: confirm in a new session that `backend-dev` loads its skills and the current `CLAUDE.md`. The session that created them gave agents older copies.

## Finished plans

None.

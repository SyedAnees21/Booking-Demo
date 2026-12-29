# Progress registry

The state of the current plan. Only the orchestrator edits this file, and updates it whenever a task changes status. Read it first in every session.

## Status values

| Status | Meaning |
|---|---|
| `todo` | Agreed, not started |
| `doing` | An agent is working on it |
| `checking` | The agent says it is done; the orchestrator is verifying it |
| `verified` | The orchestrator checked it; waiting for the owner |
| `accepted` | The owner verified it. Only the owner's own words set this. |
| `rework` | Failed the orchestrator's or the owner's check; the note says why |
| `blocked` | Cannot continue; the note says what is needed and from whom |

## Agreed design

Agreed with the owner on 2026-12-30. It overrides `docs/ARCHITECTURE.md` and `docs/SECURITY.md` until those are revised to match; then this section is removed.

- One binary with the layers `domain`, `application`, `infrastructure` and `web`.
- `AppState(Arc<Resources>)` is the only owner of every shared resource: config, database, login guard, hashing limit. It is built last at startup, and only if every earlier step succeeded.
- `Resources` is private. Handlers call `state.bookings()` and similar, which return a service that borrows what it needs: `BookingService<'_, SystemClock>`. Handlers cannot reach the database directly.
- Two SQLite pools: a small read-only one, and a write one with a single connection, so writers queue there. A wait that is too long gives a "try again" page.
- Sessions, roles, account status and booking counts live only in SQLite and are never cached. Only the failed-login counters are in memory, in a map with a maximum size behind a short lock that is never held across `.await`.
- A hashing permit is owned and moved into the blocking task, so a cancelled request cannot free its slot while the hash still runs.
- Shutdown: stop accepting requests, let current ones finish within a time limit, close both pools.
- Routes are private unless listed as public: home, login, health check, CSS. The timetable needs a sign-in.
- One role per user. Each permission is a type with `const ROLES`, all in one file. `Grant<P>` proves that the check passed; only that check can create one, and services require it as an argument. Ownership is checked again in the query.
- The first owner is created with a `create-owner` command, never through the website.
- Logs go to the console only. No Prometheus metrics and no log files.
- Sessions are generated when the owner saves a schedule. No background job.

Permissions: all roles view the timetable. Members book, cancel and view their own bookings. Trainers view attendees and mark attendance for their own sessions. Owners do that for every session, view all bookings, and manage users, classes, schedules, sessions and settings.

## Current plan

Approved by the owner on 2026-12-30, including both policies that were open.

Each feature is one increment: it is built, tested, reviewed and handed to the owner before the next one starts.

| # | Feature | Result the owner can check | Status |
|---|---|---|---|
| 1 | Server base | Styled home page and safe error pages | `todo` |
| 2 | Login, roles and permissions | Create the owner, sign in and out, be refused without permission | `todo` |
| 3 | Owner: users | Create, activate, suspend and restore trainers and members | `todo` |
| 4 | Owner: settings and classes | Set time zone and cutoff; manage class types | `todo` |
| 5 | Owner: single sessions | Create, edit and cancel dated sessions | `todo` |
| 6 | Owner: recurring schedules | Save a weekly schedule and see its sessions | `todo` |
| 7 | Member | Timetable, booking, cancelling; owner's view of all bookings | not broken down |
| 8 | Trainer | Own sessions and attendance; owner's attendance corrections | not broken down |
| 9 | Final attack round | Report of what was attacked and what held | not broken down |

### Owner permissions and services

| Permission | Allows | Service | Feature |
|---|---|---|---|
| `ManageUsers` | Create, suspend, restore; issue activation codes | `UserService` | 3 |
| `ManageSettings` | Time zone and cancellation cutoff | `SettingsService` | 4 |
| `ManageClasses` | Create, edit and retire class types | `ClassService` | 4 |
| `ManageSessions` | Create, edit and cancel dated sessions | `SessionService` | 5 |
| `ManageSchedules` | Create, edit and stop weekly schedules | `ScheduleService` | 6 |
| `ViewAllBookings` | See every booking | `BookingService` | 7 |
| `ViewAttendees`, `MarkAttendance` | Any session; a trainer only their own | `AttendanceService` | 8 |

### Owner policies

Every policy is enforced in the service, inside the write transaction, and backed by a database constraint where possible.

- **P1** There is one owner, created only by `create-owner`. The website can create only trainers and members, and a role never changes.
- **P2** The owner cannot be suspended.
- **P3** The owner never sees or sets another user's password. A new user gets a one-time code, shown once, stored as a hash and valid for 24 hours, and types it on `/activate`. It never appears in a URL.
- **P4** Suspending a user ends their sign-ins at once. A trainer with upcoming sessions cannot be suspended until they are reassigned; suspending a member cancels their upcoming bookings.
- **P5** Nothing is deleted. Users are suspended, classes retired, sessions cancelled, schedules stopped.
- **P6** A session copies its capacity from the class. Editing the class does not change existing sessions, and capacity cannot go below confirmed bookings.
- **P7** Only an active trainer can be assigned. A session cannot start in the past or end before it starts. A cancelled session stays cancelled.
- **P8** Changing or stopping a schedule does not touch sessions that already exist.
- **P9** Generating sessions covers eight weeks and never creates duplicates. Local times that a clock change skips or repeats are not created; they are listed for the owner. With no background job, an "extend by eight weeks" button moves the range forward.
- **P10** Every owner change is logged with user IDs, never emails.

### Tasks

Done means: the stated result works, its tests pass, and the four checks pass.

| ID | Task | Agent | Depends on | Status | Evidence or note |
|---|---|---|---|---|---|
| **1** | **Server base** | | | | |
| 1.1 | Clear the old code; trim dependencies; revise `ARCHITECTURE.md` and `SECURITY.md` | orchestrator | | `todo` | |
| 1.2 | Config, errors, console logging, `AppState`, startup and shutdown | `backend-dev` | 1.1 | `todo` | |
| 1.3 | Read and write pools, migrations, `init-db` | `backend-dev` | 1.2 | `todo` | |
| 1.4 | Router, middleware, error pages, health check | `backend-dev` | 1.2 | `todo` | |
| 1.5 | Base layout, home page, CSS built into the binary | `frontend-dev` | 1.4 | `todo` | |
| 1.6 | Tests: limits, timeout, headers, safe errors, pools, shutdown | `qa-tester` | 1.3, 1.5 | `todo` | |
| 1.7 | Security review | `security-reviewer` | 1.6 | `todo` | |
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

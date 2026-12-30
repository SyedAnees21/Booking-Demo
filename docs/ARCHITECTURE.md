# Architecture

**Version:** 0.2, agreed 2026-12-30

A compact web app for one gym, written in Rust, that shows how to build in protection against common cyberattacks. One program, one SQLite file, HTML pages rendered on the server. `docs/PROGRESS.md` shows what is built so far.

## 1. Scope

| Role | Can do |
|---|---|
| Owner | Manage users, settings, classes, sessions and schedules; see all bookings; correct attendance |
| Trainer | See their own sessions and attendees; mark attendance for them |
| Member | See the timetable; book, cancel and view their own bookings |

Everyone must sign in to see the timetable. There is no public sign-up.

**Not included:** several gyms, payments, waitlists, email or SMS, mobile apps, a JavaScript frontend, several server instances, metrics, log files, background jobs, AI features or AI detection.

## 2. Layers

```mermaid
flowchart TD
    B[Browser] --> W[web: routes, middleware, extractors, pages]
    W --> A[application: one service per feature]
    A --> D[domain: roles, permissions, rules]
    A --> I[infrastructure: database, hashing, tokens]
    I --> S[(SQLite)]
```

| Layer | Responsibility | Must not depend on |
|---|---|---|
| `domain` | Types, permissions and rules | Axum, SQLx, Askama |
| `application` | Use cases and their transactions | Axum, Askama |
| `infrastructure` | SQL, hashing, tokens, logging setup | `web` |
| `web` | HTTP in, HTML out. Handlers extract, call one service and respond | SQL |

```text
src/
  main.rs, lib.rs, config.rs, state.rs, error.rs
  domain/  application/  infrastructure/  web/
migrations/  templates/  static/  tests/
```

Create a module when it has a real job, not to match this tree. `static/` holds source files; they are built into the binary and never read from disk while running.

## 3. Shared state

```rust
#[derive(Clone)]
pub struct AppState(Arc<Resources>);

struct Resources {
    config: Config,
    database: Database,
    request_slots: Semaphore,
    login_guard: LoginGuard,
    hash_limit: Arc<Semaphore>,
}
```

- `AppState` is the only owner of every shared resource. `Resources` is private.
- Handlers call `state.bookings()` and similar. These return a service that borrows what it needs, such as `BookingService<'_, SystemClock>`. Handlers cannot reach the database directly.
- There is no global lock. Config is read-only, the pools and semaphore are made for sharing, and the login guard has a short lock that is never held across `.await`.
- Sign-in sessions, roles, account status and booking counts live only in SQLite and are never cached. A suspension takes effect on the next request, and a restart loses only the failed-login counters.
- Nothing that belongs to one request is stored in the state.
- Limits on open connections belong to the listener, not the state, because they apply before a request exists: at most 512 connections, and 30 seconds for a client to send a request or stay idle.

**Startup:** config, logging, database, migrations, state, router, then accept requests. If a step fails, the server does not start.
**Shutdown** (Ctrl+C or SIGTERM): stop accepting requests and give current ones 10 seconds to finish. Then cancel what is left, which rolls back open transactions, and wait up to 2 seconds for it to end. Only then close both pools, the writer last, within 5 seconds. `main` keeps a handle to the database only for this last step. Code that blocks its thread cannot be cancelled; it ends with the process.

## 4. Requests

From the outside in:

1. Request ID and log span
2. Security headers
3. Error page, which gives every failure the same safe look
4. Panic handling, timeout (10 seconds), body size limit (64 KiB), limit on simultaneous requests (256)
5. Sign-in session: who is this, and are they active?
6. Permission check, and the CSRF check for forms
7. Handler, service, response

Each feature has a module in `src/web/` with its own `routes()`, merged in the root router. Routes are private unless they are in the public list.

| Area | Routes |
|---|---|
| Public | `GET /`, `GET /health`, the stylesheet, `GET/POST /login`, `GET/POST /activate` |
| Signed in | `POST /logout`, `GET /timetable` |
| Owner | `/owner`, `/owner/users`, `/owner/settings`, `/owner/classes`, `/owner/sessions`, `/owner/schedules`, `/owner/bookings` |
| Member | `GET /my-bookings`, `POST /sessions/{id}/book`, `POST /bookings/{id}/cancel` |
| Trainer | `GET /trainer/sessions`, `GET/POST /trainer/sessions/{id}/attendance` |

Only POST changes anything. A successful POST redirects.

## 5. Roles and permissions

Each user has one role. A permission is a type that lists its roles, and all of them are in one file:

```rust
pub trait Permission { const ROLES: &'static [Role]; }

// Private fields: only the permission check can create one.
pub struct Grant<P> { user: UserId, role: Role, permission: PhantomData<P> }
```

A handler asks for `Grant<ManageUsers>` and passes it to the service, which requires it. Code that forgets the check does not compile.

| Permission | Owner | Trainer | Member | Service |
|---|:-:|:-:|:-:|---|
| `ViewTimetable` | yes | yes | yes | `TimetableService` |
| `ManageUsers` | yes | | | `UserService` |
| `ManageSettings` | yes | | | `SettingsService` |
| `ManageClasses` | yes | | | `ClassService` |
| `ManageSessions` | yes | | | `SessionService` |
| `ManageSchedules` | yes | | | `ScheduleService` |
| `ViewAllBookings` | yes | | | `BookingService` |
| `BookSession`, `CancelOwnBooking`, `ViewOwnBookings` | | | yes | `BookingService` |
| `ViewAttendees`, `MarkAttendance` | any session | own sessions | | `AttendanceService` |

The grant proves the role. The service also checks the relationship to the exact record, in the query.

## 6. Policies

Each is enforced in the service, inside the write transaction, and backed by a database constraint where possible.

- **P1** There is one owner, created only by the `create-owner` command. The website creates only trainers and members, and a role never changes.
- **P2** The owner cannot be suspended.
- **P3** The owner never sees or sets another user's password. A new user gets a one-time code, shown once, stored as a hash and valid for 24 hours, and types it on `/activate`. It never appears in a URL.
- **P4** Suspending a user ends their sign-ins at once. A trainer with upcoming sessions cannot be suspended until they are reassigned. Suspending a member cancels their upcoming bookings.
- **P5** Nothing is deleted. Users are suspended, classes retired, sessions cancelled, schedules stopped, bookings cancelled.
- **P6** A session copies its capacity from the class. Editing the class does not change existing sessions, and capacity cannot go below confirmed bookings.
- **P7** Only an active trainer can be assigned. A session cannot start in the past or end before it starts. A cancelled session stays cancelled.
- **P8** Changing or stopping a schedule does not touch sessions that already exist.
- **P9** Generating sessions covers eight weeks and never creates duplicates. It runs when a schedule is saved or the owner presses "extend by eight weeks". Local times that a clock change skips or repeats are not created; they are listed for the owner.
- **P10** Every owner change is logged with user IDs, never emails.
- **P11** A member books only a scheduled session that has not started and has a free place, once at a time. They can cancel until the cutoff, 120 minutes before the start unless the owner changes it, and may book again.
- **P12** Attendance is separate from the booking, is only for confirmed bookings, and records who marked it and when.

## 7. Data

| Table | Holds | Key constraints |
|---|---|---|
| `users` | Email, name, password hash, role, status | Unique normalized email; one owner |
| `auth_sessions` | Token hash, user, creation, last use, expiry | Unique token hash |
| `activation_codes` | Code hash, user, expiry | One per user |
| `gym_settings` | Time zone, cancellation cutoff | Exactly one row |
| `class_definitions` | Name, description, duration, default capacity, status | Positive, bounded numbers |
| `recurring_schedules` | Class, trainer, weekday, local time, dates, status | |
| `class_sessions` | Class, trainer, optional schedule, start, end, capacity, status | End after start; unique schedule and start |
| `bookings` | Session, member, status, times | One confirmed booking per member and session |
| `attendance` | Booking, present or absent, who and when | One per booking |

Each migration arrives with the feature that needs it. IDs are integers and are never treated as proof of access.

**Two pools.** Pages read through a small read-only pool, which cannot change data. All writes go through a pool with one connection, so they queue there instead of failing as busy. A wait that is too long gives a "try again" page. WAL mode, foreign keys and a busy timeout are on for every connection.

**Booking.** One `BEGIN IMMEDIATE` transaction reads the time, checks P11, inserts and commits. The number of confirmed bookings never exceeds capacity, however many requests arrive together.

**Time.** Moments are stored in UTC. Schedules keep their local weekday and time with the gym's IANA time zone. Only the server's clock decides.

## 8. Errors and logs

- Every error type is in `src/error.rs`, with the detail a log needs.
- `src/web/error.rs` alone chooses the status and fixed wording a client sees. An error's own text never reaches a client.
- Each error is logged once, with the request ID that the error page shows.
- Logs go to the console only.

## 9. Technology

| Concern | Choice |
|---|---|
| Web and async | Axum, Tokio, tower-http |
| Database | SQLite through SQLx |
| Pages | Askama |
| Passwords | Argon2id |
| Time zones | Jiff (chrono is unmaintained) |
| Errors and logs | thiserror, tracing |

No Redis, message queue, frontend framework or separate services.

## 10. Running it

One instance, with the database on a local disk. For real use, bind to a private address behind a trusted HTTPS proxy, run as a user without administrator rights that alone can read the database, and back up with SQLite's own backup method. Outside this computer it only runs with `GYM_ENV=production`: development refuses any address that is not loopback. `init-db` builds the database under a temporary name and gives it its real name once complete, which needs a file system with hard links (not exFAT). If it is killed, a file named like `gym.db.init-….db` can remain; it is safe to delete. Whatever receives the console log must keep reading it: if it stalls, the server freezes once the pipe is full. Allow at least 17 seconds for a stop before forcing it (Docker's default is 10). The commands are `init-db`, `create-owner` and running the server.

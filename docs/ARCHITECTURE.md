# Gym Booking System — Architecture

**Status:** Baseline architecture  
**Version:** 0.1  
**Scope:** Single gym, single owner, multiple trainers and members  
**Implementation:** Rust modular monolith, server-rendered web application

## 1. Purpose

This document defines the initial architecture for a small, security-focused gym class scheduling and booking application. The goal is to deliver a compact, maintainable Rust application without sacrificing correctness, security controls, testability, or operational discipline.

The application is a single deployable Rust process backed by SQLite. It serves HTML pages rendered on the server and uses only minimal browser-side JavaScript.

This is a single-instance design. It is not intended to support multiple application instances sharing a SQLite database over a network filesystem.

## 2. Product scope

### 2.1 Roles

The system has three roles:

- **Owner:** administers the gym, users, classes, recurring schedules, individual sessions, and all bookings and attendance records.
- **Trainer:** views assigned sessions and their booked members; records attendance for sessions assigned to them.
- **Member:** views the timetable, books sessions, cancels their own bookings before the cancellation cutoff, and views their booking history.

Accounts are created and managed by the owner. There is no public registration or self-service role assignment.

Authorization is enforced by the server for every protected operation. Hiding a link or button in HTML is not authorization.

### 2.2 Class definitions and sessions

The domain distinguishes a **class definition** from a **class session**.

A class definition describes reusable properties, such as name, description, duration, and default capacity.

A class session is a specific dated occurrence that can be booked. It has a start and end instant, an assigned trainer, a capacity snapshot, and a lifecycle status.

Sessions can be created in two ways:

1. From a recurring schedule.
2. Directly by the owner as a one-off session.

Members book sessions, never recurring schedule rules.

### 2.3 Recurring schedules

A recurring schedule defines a class, trainer, weekday(s), local start time, effective start date, and optional effective end date. A schedule generator creates dated sessions over a rolling horizon (initial default: eight weeks).

Generation must be idempotent. Re-running it must not create duplicate sessions. A database uniqueness constraint on the schedule and session start instant supports this invariant.

Generated sessions become independent records. Editing or deactivating a recurring schedule must not silently rewrite or delete already-generated sessions or their bookings. The owner must explicitly modify or cancel affected sessions.

The generator must use the configured gym IANA timezone when converting local recurring times into UTC instants. Daylight-saving gaps and ambiguous local times must have an explicit, tested policy. The initial policy should reject ambiguous/nonexistent local occurrences for owner review rather than silently shifting them.

For the initial implementation, generation can run when a schedule is created/changed and through a bounded periodic Tokio task. The task must have a single owner within the process, bounded work, observable errors, and graceful shutdown. It must not create an unbounded task per schedule.

### 2.4 Capacity

Capacity is defined on the class definition and copied into each newly created session as a snapshot. Existing sessions retain their capacity if the class definition changes.

The owner cannot reduce a session's capacity below its current number of confirmed bookings. Any future capacity override would require a deliberate architecture and requirements change; it is not part of the initial scope.

The invariant is:

`confirmed_bookings(session) <= session.capacity`

This invariant must hold under concurrent booking requests, not merely under ordinary sequential requests.

### 2.5 Booking and cancellation

Members can book a session if:

- Their account is active.
- The session is active and bookable.
- The booking window is open.
- They do not already have a confirmed booking.
- A place is available.

The default cancellation cutoff is 120 minutes before the session start, configurable through gym settings. The application uses the server clock and the configured gym timezone for presentation; clients cannot supply authoritative time.

A member can cancel only their own confirmed booking and only before the cutoff. Cancellation changes the booking state; it does not delete the record. A cancelled booking releases capacity. Rebooking is permitted if the session is still bookable and capacity is available.

The initial booking statuses are `confirmed` and `cancelled`. Attendance is a separate record and must not be conflated with booking status.

### 2.6 Attendance

A trainer can view attendees and mark attendance only for a session assigned to that trainer. The owner can review and correct attendance across the gym.

Attendance has `present` and `absent` states. A booking may have no attendance record yet. Attendance records identify the user who recorded the status and when it was recorded. Attendance is associated with a booking, so a person without a booking cannot be marked present through the normal workflow.

### 2.7 Session lifecycle

Initial session statuses:

- `scheduled`
- `cancelled`
- `completed`

A cancelled session cannot accept bookings and cannot receive ordinary attendance updates. Cancellation retains the session and booking history. The UI should clearly communicate session cancellation to affected members; delivery of email/SMS notifications is outside the initial scope.

A scheduled session becomes completed according to an explicit application operation or a bounded maintenance operation. Do not rely on a browser request to perform lifecycle maintenance.

## 3. Non-functional requirements

- Memory-safe implementation using safe Rust by default.
- Small, auditable dependency set; avoid unnecessary frameworks and services.
- Bounded request bodies, concurrency, database connections, and background work.
- Predictable timeouts and graceful shutdown.
- Explicit database transactions for multi-step state changes.
- Structured logs without passwords, session tokens, or other secrets.
- Automated unit, integration, authorization, and concurrency tests.
- Reproducible builds with `Cargo.lock` committed.
- Release binary size and runtime memory measured rather than assumed.
- Single-instance deployment with a local persistent SQLite file.

## 4. High-level architecture

```mermaid
flowchart TD
    B[Browser: HTML, CSS, minimal JS]
    B --> W[Axum HTTP boundary]
    W --> M[Middleware and request extractors]
    M --> A[Application services]
    A --> D[Domain rules and types]
    A --> R[SQLx repositories and transactions]
    R --> S[(SQLite)]
    A --> T[Askama templates]
    T --> B
```

### 4.1 Presentation

- Askama renders HTML on the server.
- Static CSS and minimal JavaScript are served by the application.
- Templates receive explicit view models rather than database rows where practical.
- User-controlled content is rendered using context-appropriate escaping.
- Forms use standard HTTP methods and progressive enhancement; core workflows must not require a JavaScript framework.

### 4.2 Web/interface layer

Axum is responsible for:

- Route registration.
- HTTP request and response handling.
- Typed extraction and basic request validation.
- Authentication/session extraction.
- Authorization boundary integration.
- Mapping application errors to safe HTTP responses.
- Rendering response templates.

Handlers should remain thin. They must not implement booking capacity logic or construct ad hoc SQL.

### 4.3 Application layer

Application services implement use cases and coordinate domain rules and persistence. Initial services:

- Authentication and session management.
- User administration.
- Timetable and schedule management.
- Session generation.
- Booking and cancellation.
- Attendance recording.

Services should accept explicit inputs and return application-level results. They should not depend on Axum request types or Askama templates.

### 4.4 Domain layer

The domain layer contains business concepts, validated types, state transitions, and invariants. It should not depend on HTTP, template, or SQLx types.

Examples include user roles, class definitions, recurring schedules, class sessions, bookings, attendance, and rules for cancellation eligibility.

### 4.5 Infrastructure layer

Infrastructure contains:

- SQLite connection and pool setup.
- SQLx queries and migrations.
- Repository implementations.
- Password hashing integration.
- Secure token generation.
- Configuration loading.
- Logging and runtime integrations.

### 4.6 Shared application state

A small `AppState` is shared with Axum handlers. It should contain only long-lived application dependencies, such as:

- Validated configuration.
- SQLite pool.
- Session/authentication services as needed.
- Any bounded shared services required by the application.

Do not place per-request mutable business state in global application state. Prefer immutable shared handles and explicit ownership.

## 5. Data model

Initial logical entities:

| Entity | Important fields and purpose |
|---|---|
| `users` | ID, normalized unique email, password hash, role, account status, timestamps |
| `class_definitions` | Name, description, duration, default capacity, status |
| `recurring_schedules` | Class, trainer, weekday, local start time, effective dates, status |
| `class_sessions` | Class, optional source schedule, trainer, UTC start/end, capacity snapshot, status |
| `bookings` | Session, member, status, booked/cancelled timestamps |
| `attendance` | Booking, present/absent status, recorder, timestamp |
| `auth_sessions` | User, token hash, creation/expiry/last-use metadata |
| `gym_settings` | Gym timezone and cancellation cutoff |

Important relational rules:

- Email is unique after normalization.
- Foreign keys are enabled on every SQLite connection.
- User roles are constrained to the known role set.
- Trainer and member references must resolve to users with the correct role; enforce this in service logic and, where practical, database constraints/triggers.
- A member has at most one confirmed booking for a session.
- A recurring schedule cannot generate duplicate sessions for the same start instant.
- A booking has at most one attendance record.
- Attendance recorder must be an owner or the trainer assigned to the relevant session.
- Deactivation and cancellation preserve historical records.

Suggested partial unique index:

```sql
CREATE UNIQUE INDEX unique_confirmed_booking
ON bookings(session_id, member_id)
WHERE status = 'confirmed';
```

Suggested generation uniqueness constraint:

```sql
CREATE UNIQUE INDEX unique_generated_session
ON class_sessions(schedule_id, starts_at)
WHERE schedule_id IS NOT NULL;
```

Use integer primary keys unless a concrete requirement justifies opaque public identifiers. Do not expose sequential IDs as authorization controls; resource authorization must be checked independently.

## 6. Booking transaction and concurrency

The booking operation is a critical consistency boundary.

A naive read-count-then-insert sequence can overbook when requests race. The operation must execute under a SQLite write transaction that serializes competing writers.

Conceptual transaction:

1. Begin an immediate write transaction.
2. Load the session and verify it is scheduled and bookable.
3. Verify the member account is active.
4. Verify the booking window and cancellation/session rules.
5. Check for an existing confirmed booking.
6. Count confirmed bookings and verify capacity remains.
7. Insert the confirmed booking.
8. Commit.

Use SQLite's single-writer behavior deliberately. Configure a bounded busy timeout and handle lock contention with a small, bounded retry policy where safe. Do not retry arbitrary failures or a transaction whose outcome is unknown.

The transaction and database constraints must jointly preserve the capacity invariant. Integration tests must issue concurrent requests against a session with limited capacity and prove that confirmed bookings never exceed capacity.

Cancellation is also transactional: verify ownership, status, cutoff, and session state, then transition the booking to cancelled and commit.

## 7. Time and scheduling model

- Store actual session instants in UTC.
- Store the gym timezone as an IANA timezone identifier.
- Store recurring local weekday and wall-clock time as local schedule values.
- Convert recurring occurrences using the gym timezone when generating sessions.
- Render times in the gym timezone.
- Use a single trusted server-side clock abstraction in business logic to make cutoff and scheduling tests deterministic.
- Define and test daylight-saving ambiguous/nonexistent-time behavior.
- Do not accept client-provided timestamps as authoritative for booking or cancellation decisions.

## 8. HTTP and route conventions

Initial route groups (exact paths may be refined during implementation):

| Area | Example routes |
|---|---|
| Public | `GET /`, `GET /health/live`, `GET /health/ready`, `GET /static/*` |
| Operations | `GET /metrics` (only when enabled; not for public access) |
| Authentication | `GET/POST /login`, `POST /logout` |
| Member | `GET /timetable`, `GET /my-bookings`, `POST /sessions/{id}/book`, `POST /bookings/{id}/cancel` |
| Trainer | `GET /trainer/sessions`, `GET /trainer/sessions/{id}/attendance`, `POST /trainer/bookings/{id}/attendance` |
| Owner | `/owner/users`, `/owner/classes`, `/owner/schedules`, `/owner/sessions`, `/owner/settings` |

Use POST for state-changing browser form actions. Do not use GET for booking, cancellation, attendance updates, or administrative mutations. Return safe, consistent error pages and status codes.

## 9. Initial Rust project organization

One Cargo package with a library and binary target is sufficient.

```text
gym-booking/
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── .gitignore
├── .env.example
├── migrations/
├── static/
│   ├── css/
│   └── js/
├── templates/
│   ├── layouts/
│   ├── auth/
│   ├── member/
│   ├── trainer/
│   └── owner/
├── src/
│   ├── main.rs
│   ├── lib.rs
│   ├── config.rs
│   ├── state.rs
│   ├── error.rs
│   ├── domain/
│   ├── application/
│   ├── infrastructure/
│   │   ├── database.rs
│   │   ├── repositories/
│   │   └── security/
│   ├── web/
│   │   ├── router.rs
│   │   ├── handlers/
│   │   ├── middleware/
│   │   └── extractors/
│   └── presentation/
└── tests/
```

Feature routing: each feature is a module under `src/web/` with its handlers and a `routes()` function returning its own `Router<AppState>`. `src/web/router.rs` merges them into the root router and applies the shared middleware from `src/web/middleware/`. Middleware needed by one feature only is attached inside that feature's `routes()` with `route_layer(middleware!(...))`.

Errors: every error type is defined in `src/error.rs`, with detailed messages for logs. `src/web/error.rs` alone decides the status and the general wording a client sees. Never send an error's own text to a client.

Static files live in `static/` (ADR-0003).

Create modules when they have a real responsibility; do not create empty abstractions merely to match this tree.

## 10. Initial technology choices

| Concern | Choice |
|---|---|
| Language | Stable Rust |
| Async runtime | Tokio |
| HTTP framework | Axum |
| Database | SQLite |
| Database access | SQLx |
| Templates | Askama |
| Serialization | Serde |
| Password hashing | Argon2id |
| HTTP middleware | Tower / tower-http |
| Date and timezone | Jiff (Chrono and chrono-tz rejected in dependency review: unmaintained) |
| Metrics | prometheus |
| Structured logs | tracing |
| Error definitions | thiserror |
| Secure randomness | OS-backed cryptographic randomness |

Use established, maintained crates and review their transitive dependencies. Do not add Redis, a frontend framework, a message broker, or microservices for this scope.

## 11. Deployment model

- One Rust application instance.
- SQLite database on a local persistent filesystem.
- HTTPS terminated by a trusted reverse proxy in production.
- Application bound to localhost or a private interface behind the proxy.
- Run under a dedicated non-root operating-system account.
- Database directory writable only by the application account.
- Application code, templates, and static assets read-only at runtime where practical.
- Secrets supplied through deployment configuration or a secret manager, never committed to source control.
- Backups must use a SQLite-consistent backup method; do not blindly copy a live database file.
- Restore procedures must be tested.
- Graceful shutdown must stop accepting new work and allow bounded in-flight operations to finish.

SQLite WAL mode is appropriate for this single-host deployment, but the database must remain on a filesystem with supported SQLite locking semantics. Do not put it on an arbitrary network filesystem.

## 12. Testing and quality gates

Test placement:

- **Unit tests** live in the module they test, in a `#[cfg(test)] mod tests` block.
- **Integration tests** live in the top-level `tests/` folder and use only the public library API.

Required tests include:

- Unit tests for domain transitions and time/cutoff rules.
- Integration tests for complete HTTP workflows.
- Database tests for constraints, migrations, and foreign keys.
- Concurrency tests proving capacity cannot be exceeded.
- Authorization tests for role and resource ownership boundaries.
- Session revocation and account suspension tests.
- Recurring schedule idempotency and timezone edge-case tests.
- Attendance permission and history tests.

Development quality commands:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets
cargo audit
```

Add dependency policy checks and fuzzing targets where they provide concrete value. Measure release binary size and memory use; do not claim optimization without measurements.

## 13. Explicit non-goals

The initial application does not include:

- Multiple gyms or tenant isolation.
- Payments, subscriptions, or billing.
- Public self-registration.
- Email/SMS delivery.
- Waitlists.
- Mobile applications.
- A JavaScript SPA.
- Microservices or distributed deployment.
- Redis or external queue infrastructure.
- AI features or AI-based attack detection.

These can be considered later through explicit requirements and architecture decisions.

## 14. Architecture acceptance criteria

The architecture is ready for implementation when:

1. The three roles and their permissions are enforced server-side.
2. Recurring schedules and individual sessions are distinct concepts.
3. Members book dated sessions, not schedule rules.
4. Session capacity is a snapshot and cannot be exceeded.
5. Booking and cancellation are transactional.
6. Attendance is separate from booking status and is restricted to authorized trainers/owners.
7. All authoritative time decisions use server-side time and the configured gym timezone.
8. Generated sessions are idempotent and existing sessions are not silently rewritten.
9. The application remains a single, testable Rust deployable with bounded resources.

---

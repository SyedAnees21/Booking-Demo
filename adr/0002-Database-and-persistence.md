# ADR-0002 — Database and Persistence Strategy

- **Status:** Accepted
- **Date:** 2026-12-28
- **Decision owners:** Anees and Chat-GPT

1. Decision
Use SQLite + SQLx.

SQLite fits our single-instance, single-gym deployment. It provides durable storage, transactions, constraints, and indexes without requiring a separate database server.

SQLite is not inherently insecure. However, it does not encrypt its database file by default. Anyone with sufficient filesystem access may read or modify that file. We must protect it through operating-system permissions, secure backups, and application-level security.
2. Database configuration

- SQLite database stored on a local persistent filesystem.
- SQLx for asynchronous database access.
- WAL journal mode.
- Foreign-key enforcement enabled on every connection.
- Bounded connection pool.
- Finite busy timeout.
- Version-controlled SQL migrations.
- No multiple application instances.
- No network filesystem for the live database.

1. Transaction strategy
Booking and cancellation must be transactional.

For booking:

1. Begin an immediate write transaction.
2. Validate the session and booking cutoff.
3. Check member eligibility and existing confirmed bookings.
4. Check available capacity.
5. Insert the confirmed booking.
6. Commit.
The immediate transaction ensures the capacity decision is made while holding SQLite's write reservation.

Additional protections:

- Partial unique index for confirmed bookings per member/session.
- Foreign keys and appropriate check constraints.
- Short write transactions.
- Bounded handling of SQLITE_BUSY.
- Never perform network calls or password hashing inside write transactions.
Critical invariant:
\[
\text{Confirmed bookings} \leq \text{Session capacity}
\]

This must hold even under concurrent booking requests.
4. Schema and migrations

- All schema changes must use versioned SQL migrations.
- Never silently recreate a production database.
- Test migrations against both fresh and existing databases.
- Use database constraints for enforceable business invariants.

1. Alternatives
Option Decision
SQLite + SQLx Selected
PostgreSQL Reconsider if deployment becomes multi-instance
rusqlite Not selected; synchronous API
ORM Not needed initially
2. Acceptance criteria

- SQLx connects successfully.
- Foreign keys and WAL are configured.
- Migrations run safely.
- Booking and cancellation use transactions.
- Concurrent booking tests prove capacity cannot be exceeded.
- Duplicate confirmed bookings are prevented.
- Lock contention is handled with bounded retries.
- Database failure does not result in unsafe application startup.

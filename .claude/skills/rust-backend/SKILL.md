---
name: rust-backend
description: Backend conventions for gym-booking - Rust style, Axum routes, SQLx/SQLite transactions, errors. Use when writing or reviewing code in src/ or migrations/.
---

# Rust backend

Layers are in `CLAUDE.md`. Match existing code before inventing a pattern.

## Rust

- Make wrong states unrepresentable: a typed ID per entity, enums for role and status, validated newtypes (`Email`, `Capacity`) built only through a fallible constructor.
- Borrow in parameters (`&str`, `&Path`), own in structs. Clone only cheap handles (pool, `Arc`).
- No `unsafe`, `unwrap`, `expect`, indexing or unchecked arithmetic on input. Convert with `try_from`.
- Never hold a `std` lock across `.await`. Run CPU-heavy work in `spawn_blocking` behind a semaphore, moving an owned permit into the task.
- Every pool, queue, cache, retry and spawned task has a limit and a way to stop.

## Generics and dispatch

Resolve types at compile time. Use the first row that fits:

| Need | Use |
|---|---|
| One type | A concrete type, no trait |
| A fixed set of cases | `enum` with an exhaustive `match` |
| Shared behaviour, type known at build | `fn f(x: &impl Trait)`, or `<T: Trait>` if `T` is named twice |
| A struct with a swappable dependency | `BookingService<C>`, made concrete once in `AppState` |
| One output type per implementation | Associated type, not another type parameter |
| Limits, or kinds that must not mix | `Text<const MAX: usize>`, `Id<Member>` with `PhantomData` |
| Returning an iterator, closure or future | `impl Trait` |
| Type known only while running | `dyn Trait` |

- Add a trait only for two real implementations or a test seam such as `Clock`.
- `dyn` only where a library requires it, for an error source, or for a mixed collection an `enum` cannot express. Never per row or in a loop. Prefer `&dyn` to `Box<dyn>`; comment the reason.
- Async trait methods: declare `fn f(&self) -> impl Future<Output = T> + Send` and implement with `async fn`. Do not add `async-trait`.
- Put bounds on the `impl`, not the struct. Keep type parameters out of handlers.
- Each concrete type compiles another copy: move large code that does not use `T` into a plain function.
- Chain iterators without a `collect` in between. Any other optimization, including `#[inline]`, needs a measurement first.

## Axum

- A feature is one module in `src/web/` with `pub fn routes() -> Router<AppState>`, merged in the root router. Paths use `{id}`.
- A handler only extracts, calls one service, and renders or redirects. After a successful POST, return 303.
- Put body-consuming extractors last. Parse forms into a struct with `deny_unknown_fields` that declares the CSRF field, then into domain types.
- The last `.layer()` added runs first. From the outside in: request ID and trace, security headers, error page, panic, timeout, body limit.
- Use `route_layer` for a feature's own guards. Routes added after it are not covered.
- Templates receive view models, never database rows.

## SQLite

- Bound parameters only. Name columns; never `SELECT *`. Lists have a `LIMIT`.
- Pages read through the read-only pool. Any decision followed by a write runs in one `BEGIN IMMEDIATE` transaction (`begin_with`) on the single-connection write pool. Read the clock after it starts, because waiting for the lock takes time.
- Retry only the `BEGIN`, on `SQLITE_BUSY`, a fixed number of times. Never retry a failed statement or commit.
- No hashing, network calls or rendering inside a transaction. Dropping it rolls back.
- Every connection: foreign keys on, WAL, busy timeout, bounded pool.
- Put ownership in the query: `WHERE id = ? AND member_id = ?`.
- Back each invariant with a constraint: `CHECK`, foreign key, or partial unique index such as one confirmed booking per member and session.
- Instants are UTC integer seconds, handled as `jiff::Timestamp`. Local schedule times stay local, with the gym's IANA zone.
- Migrations only add. A committed migration is never edited.

## Errors

- Define every error in `src/error.rs` with `thiserror`, with the IDs and values that explain it in a log. Never include secrets, emails or raw input.
- Services return `AppResult<T>`. An expected refusal is a named variant, not a string or a panic.
- `src/web/error.rs` alone maps errors to a status and fixed client text, matching every variant without a catch-all.
- Log an error once, at that boundary, inside the request span.

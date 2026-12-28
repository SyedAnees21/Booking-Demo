# ADR-0001: Modular Monolith Architecture

- **Status:** Accepted
- **Date:** 2026-12-28
- **Decision owners:** Anees and Chat-GPT

## Context

The project is a small gym class booking and timetable application for one gym, operated as a single deployed instance. It has three roles—Owner, Trainer, and Member—and needs to support recurring and one-off sessions, capacity-constrained bookings, cancellations, and attendance.

The application has meaningful security and consistency requirements. In particular, users must not access resources outside their permissions, and concurrent booking requests must never exceed a session's fixed capacity.

The initial product does not require independent service deployment, horizontal scaling, or distributed coordination. Introducing microservices or separate infrastructure now would add operational and security complexity without solving a current requirement.

We need an architecture that is straightforward to understand, test, deploy, and evolve while keeping domain rules isolated from HTTP and persistence details.

## Decision

Build the application as a **modular monolith**:

- One Rust application and one deployable executable.
- One SQLite database on a persistent local filesystem.
- One application instance in the initial deployment model.
- Clear internal boundaries between the web/presentation layer, application services, domain rules, and infrastructure.
- No microservices, distributed message brokers, Redis, or distributed locks in the initial release.

Use a single Cargo package initially. Do not introduce a multi-crate workspace until a concrete need justifies the additional boundaries and build complexity.

### Internal boundaries

The initial codebase will use the following responsibilities. These are logical boundaries, not a requirement to create a separate crate for each one.

| Area | Responsibility |
|---|---|
| `web` | Axum routes, request extraction, HTTP responses, and middleware wiring |
| `application` | Use cases and orchestration; coordinates domain rules and persistence |
| `domain` | Core entities, value types, and business invariants |
| `infrastructure` | SQLx/SQLite persistence, configuration loading, password hashing, and session implementation |
| `templates` | Askama server-rendered HTML templates |
| `config` | Typed application configuration and validation |
| `state` | Shared application state and dependency ownership |

A use case should not depend on Axum request or response types. Domain rules should not depend on SQLx, SQLite, or HTML templates. HTTP handlers should remain thin and delegate business operations to application services.

### Application state and dependency ownership

Create application dependencies during startup and pass them explicitly through a shared application state object to Axum. The state may contain validated configuration and shared infrastructure handles such as the database pool.

Avoid hidden mutable global state and avoid creating a new database pool or HTTP-independent infrastructure client per request. Shared handles should use the concurrency guarantees of their underlying types.

### Safety and implementation constraints

- Use safe Rust by default. `unsafe` is not permitted unless a specific requirement justifies it and the code receives focused review and documentation.
- Keep database transactions close to the use case that requires atomicity.
- Enforce important invariants at the persistence boundary where possible, in addition to application-level validation.
- Keep authorization checks explicit and server-side.
- Prefer small, cohesive modules over speculative abstractions or generic frameworks.

## Alternatives considered

### Microservices

Rejected. The product is single-gym and single-instance. Separate services would introduce network boundaries, distributed failure modes, deployment overhead, and more complex authorization without a current scaling or organizational need.

### A single flat application module

Rejected. It would be initially quick but would mix HTTP, business rules, and persistence. That makes security review, testing, and later changes harder as booking and scheduling behavior grows.

### Multiple crates from the beginning

Deferred. Separate crates can provide stronger compile-time boundaries, but they also introduce workspace and dependency-management overhead. A single package with clear module boundaries is sufficient at this stage. Crates can be extracted if the boundaries become valuable in practice.

### Serverless or externally managed database architecture

Rejected for the initial deployment. The agreed deployment is a single instance using SQLite on persistent local storage. A serverless or remote database model would change the operational assumptions and is not required by the current scope.

## Consequences

### Positive

- One executable and one database make deployment and local development straightforward.
- No network calls are required between internal application components.
- Domain and application behavior can be tested without starting an HTTP server.
- Booking capacity can be protected with a single SQLite transaction and database constraints.
- A smaller infrastructure footprint reduces operational complexity and the number of exposed components.
- Explicit module boundaries make future changes easier to review.

### Trade-offs and constraints

- The initial deployment is limited to one application instance.
- SQLite must reside on a persistent local filesystem; a shared network filesystem is not supported.
- Long-running or write-heavy operations must be designed around SQLite's write-concurrency model.
- The codebase relies on disciplined module boundaries rather than separate-crate enforcement.
- If multiple gyms, multiple application instances, or substantially higher write throughput become requirements, persistence and deployment decisions must be revisited through new ADRs.

## Initial project layout

The initial layout is intentionally small and may evolve as real modules are implemented:

```text
src/
  main.rs
  lib.rs
  config/
    mod.rs
  state.rs
  web/
    mod.rs
    routes.rs
  application/
    mod.rs
  domain/
    mod.rs
  infrastructure/
    mod.rs
templates/
static/
migrations/
docs/
  adr/
```

Do not create empty modules solely to match this tree. Add modules when their responsibilities are implemented.

## Implementation and verification

The first implementation increment following this ADR should:

1. Create a compiling Rust application using the selected single-package structure.
2. Load and validate typed configuration at startup.
3. Initialize structured logging.
4. Create the SQLite connection pool with foreign-key enforcement, WAL mode, a bounded pool, and a configured busy timeout.
5. Construct shared application state and pass it to the Axum router.
6. Provide a minimal health/readiness endpoint.
7. Shut down gracefully on process termination.
8. Include tests for configuration validation and basic application startup/state construction where practical.

This ADR is considered implemented when the application builds and runs as one process, the health endpoint responds, the database can be opened using the configured local path, and the internal boundaries above are reflected in the code without unnecessary empty abstractions.

## Related decisions

- ADR-0002: Async Runtime and Web Framework
- ADR-0003: Database and Data Access
- ADR-0004: Configuration and Application State

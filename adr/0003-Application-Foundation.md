# ADR-0003: Application Foundation and Cross-Cutting Concerns

- **Status:** Accepted
- **Date:** 2026-12-28
- **Decision owners:** Anees and Chat-GPT

## Context

ADR-0001 established the modular monolith and technology foundation. ADR-0002 established SQLite and SQLx.

This ADR establishes the conventions and infrastructure required to implement application features consistently, securely, and efficiently.

The objective is to complete the application foundation without introducing unnecessary abstractions or additional infrastructure.

## Decision

### 1. Configuration and application state

- Use typed application configuration loaded from environment variables.
- Support `.env` for local development only.
- Validate all required configuration during startup.
- Production startup must fail if required configuration or secrets are missing or invalid.
- Never hardcode production secrets or log configuration secrets.
- Use a shared `AppState` through Axum's `State` mechanism.
- Initialize the database pool once and share it across the application.
- Avoid unnecessary global mutable state and service-locator patterns.

### 2. Application architecture

Maintain the existing modular monolith boundaries:

- `web`: HTTP routes, handlers, extractors and response conversion.
- `application`: use cases and application services.
- `domain`: business entities, rules and invariants.
- `infrastructure`: SQLx, SQLite, configuration and external implementation details.

Handlers must remain thin. They translate HTTP requests into application operations and convert results into HTTP responses.

Business rules must not depend on Axum or HTTP-specific types. Application services coordinate operations and transaction boundaries.

Avoid creating interfaces, traits or abstractions without a concrete requirement.

### 3. Error handling

Use explicit application error types and map them to HTTP responses at the web boundary.

Suggested HTTP mapping:

| Error | Status |
| --- | ---: |
| Invalid request | 400 |
| Unauthenticated | 401 |
| Unauthorized | 403 |
| Resource not found | 404 |
| Business conflict | 409 |
| Validation failure | 422 |
| Unexpected internal error | 500 |

- Never expose database errors, stack traces, filesystem paths or internal implementation details to clients.
- Log useful diagnostic context internally.
- Return consistent and safe error responses.
- Do not use panics for expected application failures.

### 4. Logging and observability

Use `tracing` and `tracing-subscriber`.

- Structured logs with environment-controlled filtering.
- Request-level tracing and correlation/request IDs.
- Log unexpected failures with relevant context.
- Never log passwords, session tokens, authorization headers or sensitive personal information.
- Avoid excessive logging of request bodies and user-submitted data.

Keep observability lightweight. External telemetry infrastructure is not required for this demo.

### 5. HTTP infrastructure and middleware

Use Axum routing and Tower-compatible middleware.

Establish the following baseline:

- Request body size limits.
- Reasonable request timeouts.
- Bounded application/database resource usage.
- Security response headers.
- Request tracing.
- Consistent error responses.
- Explicit middleware ordering.

Security headers should include an appropriate Content Security Policy, `X-Content-Type-Options`, and frame protection through CSP. Configure HSTS when deployed over HTTPS.

Authentication, authorization and CSRF enforcement will be implemented in ADR-0004.

Do not rely exclusively on middleware for resource-level authorization.

### 6. Templates and static assets

Use Askama for server-rendered HTML.

- Templates reside under `templates/`.
- Static assets reside under `static/`.
- Preserve Askama's automatic HTML escaping.
- Never disable escaping for untrusted content.
- Keep frontend JavaScript minimal and avoid introducing an SPA or separate frontend build system.
- Serve static assets through Axum-compatible Tower HTTP facilities.
- Use appropriate content types and caching policies.

### 7. Health checks

Provide:

| Endpoint | Purpose |
| --- | --- |
| `GET /health/live` | Confirms that the process is running. |
| `GET /health/ready` | Confirms that required application dependencies, particularly SQLite, are available. |

Health responses must not disclose database details, internal errors or sensitive configuration.

### 8. Startup and shutdown

Startup must:

1. Load and validate configuration.
2. Initialize structured logging.
3. Establish the database connection pool.
4. Verify required database availability and migrations.
5. Construct shared application state.
6. Build the Axum router.
7. Start serving HTTP requests.

If a required startup operation fails, terminate safely rather than serving a partially initialized application.

Graceful shutdown must:

- Stop accepting new connections.
- Allow in-flight requests a bounded time to finish.
- Handle Ctrl+C and SIGTERM.
- Release application resources cleanly.

### 9. Testing conventions

Use unit and integration tests.

- Unit-test domain rules and application services.
- Test HTTP routes and error responses.
- Use temporary SQLite databases for integration tests.
- Verify database migrations on fresh databases.
- Test authorization and security boundaries when implemented in ADR-0004.
- Test important concurrency and booking invariants under concurrent requests.
- Keep tests deterministic and independent of production data.

Testing must be part of implementation, not postponed until the end.

### 10. Deployment and operational requirements

- Build optimized release binaries.
- Keep the database on a local persistent filesystem.
- Restrict database and backup file permissions.
- Keep database files outside publicly served directories.
- Maintain a consistent SQLite backup procedure, including WAL considerations.
- Do not run multiple application instances.
- Do not expose development configuration or debugging endpoints in production.

The deployment remains a single application process on one host.

## Alternatives considered

| Area | Decision | Alternative |
| --- | --- | --- |
| Configuration | Typed environment configuration | Full configuration framework |
| State | Axum shared state | Global mutable state |
| Error handling | Explicit application errors | Generic string errors |
| Logging | Structured tracing | `println!` |
| Templates | Askama | SPA/frontend framework |
| Observability | Local structured logs | External telemetry infrastructure |
| Deployment | Single-host application | Distributed services |

## Consequences

**Benefits**

- Predictable startup and resource management.
- Consistent HTTP behavior.
- Clear architectural boundaries.
- Secure default HTTP handling.
- Easier integration testing.
- Minimal operational complexity.

**Trade-offs**

- Configuration and error handling require explicit design.
- Middleware ordering must be maintained carefully.
- Server-rendered templates require application rebuilds.
- A single-instance deployment limits horizontal scalability by design.

## Implementation checklist

- [x] Typed configuration and startup validation.
- [x] Shared `AppState` and single database pool.
- [x] Centralized application error handling.
- [x] Structured tracing and request IDs.
- [x] Sensitive-data log redaction.
- [x] Request limits and timeouts.
- [x] Security response headers.
- [x] Askama template rendering.
- [x] Static asset serving.
- [x] Liveness and readiness endpoints.
- [x] Graceful shutdown.
- [x] Unit and integration test foundation.
- [x] Safe release and database deployment configuration.

## Scope boundary

Authentication, account provisioning, password hashing, session lifecycle, role-based authorization, resource-level permissions and CSRF enforcement are intentionally reserved for ADR-0004.

ADR-0003 establishes the infrastructure required to implement these features securely but does not duplicate their implementation.

## Revisit when

Reconsider these decisions only when concrete requirements justify a different deployment model, frontend architecture, configuration system or observability infrastructure.

---
name: security-controls
description: How gym-booking implements passwords, sessions, CSRF, access checks, throttling and safe output. Use when building, reviewing or attacking any of these.
---

# Security controls

`docs/SECURITY.md` says what is required; this says how. If they differ, the document wins: report it. Never write your own cryptography.

## Values

| Setting | Value |
|---|---|
| Password length | 12 to 128 characters, checked before hashing, never truncated |
| Argon2id | crate defaults (19 MiB, 2 passes, 1 lane) or stronger; at most 4 hashes at once |
| Session lifetime | 30 minutes idle, 12 hours absolute |
| Failed logins | 5 per account and 20 per address in 15 minutes, then a temporary delay, never a lockout |

## Passwords

- `Argon2::default().hash_password(bytes)` creates its own random salt. Store the full PHC string.
- `verify_password` uses the parameters in the stored hash, so compare them with the current ones and rehash after a successful login.
- For an unknown, suspended or passwordless account, verify against a fixed dummy hash, then return the same message and status as for a wrong password.
- Wrap passwords and tokens in a type whose `Debug` prints `[redacted]`.

## Sessions

- Token: 32 bytes from the operating system's random source, encoded for the cookie. Store only its SHA-256 hash. `nanoid` is for request IDs, not for this.
- Cookie: `HttpOnly; Secure; SameSite=Lax; Path=/`, no `Domain`, named with the `__Host-` prefix in production.
- Issue a new token at login and on a password change. Delete the row at logout. Delete all of a user's rows on suspension or credential reset.
- Load the user, role and status from the database on every request. Send `Cache-Control: no-store` on signed-in pages.

## CSRF

- GET and HEAD never change state. Every other route requires a random per-session token in a hidden field, compared in constant time.
- Reject a request whose `Origin` is present and is not ours.
- Login has no session yet, so there a matching `Origin` is required.

## Access

- Deny by default: a route is protected unless listed as public. A handler takes `Grant<P>` as an extractor and passes it to the service, which requires it. Only the permission check can create one.
- Identity and role come only from the session, never from a path, form or header.
- The grant covers the role. The service also checks the relationship to this exact record: own booking, assigned session. For a write, check inside the transaction.
- Answer 404 for another user's record, the same as for a missing one. Wrong role is 403; no session redirects to login.

## Abuse

- Use the socket address. Trust forwarded headers only from configured proxy addresses.
- Counters live in a map with a fixed maximum size and expiry, keyed by a hash of the identifier.
- Check the throttle before hashing.

## Output and logs

- Keep Askama escaping on. CSP allows only our own files, with no inline script or style.
- Clients see fixed text and a request ID: no SQL, paths, versions or internal IDs.
- Log login results, denials, throttling, account changes and session revocation by user ID. Never log passwords, tokens, cookies, emails, form bodies or query strings.

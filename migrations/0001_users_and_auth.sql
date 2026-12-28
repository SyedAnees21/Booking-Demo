-- All *_at columns are UTC instants stored as Unix seconds.

CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    email         TEXT    NOT NULL UNIQUE
                  CHECK (email = lower(trim(email)) AND length(email) BETWEEN 3 AND 254),
    -- NULL until the account is activated. The check makes storing plaintext impossible.
    password_hash TEXT    CHECK (password_hash IS NULL OR password_hash GLOB '$argon2id$*'),
    role          TEXT    NOT NULL CHECK (role IN ('owner', 'trainer', 'member')),
    status        TEXT    NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended')),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

-- The product has a single owner.
CREATE UNIQUE INDEX unique_owner ON users(role) WHERE role = 'owner';

CREATE TABLE auth_sessions (
    id           INTEGER PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users(id),
    -- 256-bit hash of the token; the token itself is never stored.
    token_hash   BLOB    NOT NULL UNIQUE CHECK (length(token_hash) = 32),
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL CHECK (expires_at > created_at)
) STRICT;

CREATE INDEX auth_sessions_by_user ON auth_sessions(user_id);
CREATE INDEX auth_sessions_by_expiry ON auth_sessions(expires_at);

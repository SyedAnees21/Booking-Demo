-- One row, enforced by the primary key check.
CREATE TABLE gym_settings (
    id                          INTEGER PRIMARY KEY CHECK (id = 1),
    timezone                    TEXT    NOT NULL CHECK (length(timezone) BETWEEN 1 AND 64),
    cancellation_cutoff_minutes INTEGER NOT NULL
                                CHECK (cancellation_cutoff_minutes BETWEEN 0 AND 10080)
) STRICT;

INSERT INTO gym_settings (id, timezone, cancellation_cutoff_minutes) VALUES (1, 'UTC', 120);

CREATE TABLE class_definitions (
    id               INTEGER PRIMARY KEY,
    name             TEXT    NOT NULL CHECK (length(trim(name)) > 0 AND length(name) <= 100),
    description      TEXT    NOT NULL DEFAULT '' CHECK (length(description) <= 2000),
    duration_minutes INTEGER NOT NULL CHECK (duration_minutes BETWEEN 1 AND 1440),
    default_capacity INTEGER NOT NULL CHECK (default_capacity BETWEEN 1 AND 1000),
    status           TEXT    NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'archived')),
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
) STRICT;

-- Local wall-clock rule in the gym time zone. One row per weekday.
CREATE TABLE recurring_schedules (
    id                 INTEGER PRIMARY KEY,
    class_id           INTEGER NOT NULL REFERENCES class_definitions(id),
    trainer_id         INTEGER NOT NULL REFERENCES users(id),
    weekday            INTEGER NOT NULL CHECK (weekday BETWEEN 1 AND 7), -- ISO: Monday = 1
    local_start_minute INTEGER NOT NULL CHECK (local_start_minute BETWEEN 0 AND 1439),
    effective_from     TEXT    NOT NULL CHECK (date(effective_from) IS effective_from),
    effective_until    TEXT    CHECK (effective_until IS NULL
                               OR (date(effective_until) IS effective_until
                                   AND effective_until >= effective_from)),
    status             TEXT    NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'inactive')),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
) STRICT;

CREATE INDEX recurring_schedules_by_class ON recurring_schedules(class_id);
CREATE INDEX recurring_schedules_by_trainer ON recurring_schedules(trainer_id);

CREATE TABLE class_sessions (
    id          INTEGER PRIMARY KEY,
    class_id    INTEGER NOT NULL REFERENCES class_definitions(id),
    schedule_id INTEGER REFERENCES recurring_schedules(id), -- NULL for one-off sessions
    trainer_id  INTEGER NOT NULL REFERENCES users(id),
    starts_at   INTEGER NOT NULL,
    ends_at     INTEGER NOT NULL CHECK (ends_at > starts_at),
    capacity    INTEGER NOT NULL CHECK (capacity BETWEEN 1 AND 1000), -- snapshot
    status      TEXT    NOT NULL DEFAULT 'scheduled'
                CHECK (status IN ('scheduled', 'cancelled', 'completed')),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
) STRICT;

-- Makes schedule generation idempotent.
CREATE UNIQUE INDEX unique_generated_session
    ON class_sessions(schedule_id, starts_at) WHERE schedule_id IS NOT NULL;
CREATE INDEX class_sessions_by_class ON class_sessions(class_id);
CREATE INDEX class_sessions_by_start ON class_sessions(starts_at);
CREATE INDEX class_sessions_by_trainer ON class_sessions(trainer_id, starts_at);

CREATE TRIGGER schedule_trainer_role_insert BEFORE INSERT ON recurring_schedules
WHEN NOT EXISTS (SELECT 1 FROM users WHERE id = NEW.trainer_id AND role = 'trainer')
BEGIN SELECT RAISE(ABORT, 'schedule trainer must have the trainer role'); END;

CREATE TRIGGER schedule_trainer_role_update BEFORE UPDATE OF trainer_id ON recurring_schedules
WHEN NOT EXISTS (SELECT 1 FROM users WHERE id = NEW.trainer_id AND role = 'trainer')
BEGIN SELECT RAISE(ABORT, 'schedule trainer must have the trainer role'); END;

CREATE TRIGGER session_trainer_role_insert BEFORE INSERT ON class_sessions
WHEN NOT EXISTS (SELECT 1 FROM users WHERE id = NEW.trainer_id AND role = 'trainer')
BEGIN SELECT RAISE(ABORT, 'session trainer must have the trainer role'); END;

CREATE TRIGGER session_trainer_role_update BEFORE UPDATE OF trainer_id ON class_sessions
WHEN NOT EXISTS (SELECT 1 FROM users WHERE id = NEW.trainer_id AND role = 'trainer')
BEGIN SELECT RAISE(ABORT, 'session trainer must have the trainer role'); END;

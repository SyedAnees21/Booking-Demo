CREATE TABLE bookings (
    id           INTEGER PRIMARY KEY,
    session_id   INTEGER NOT NULL REFERENCES class_sessions(id),
    member_id    INTEGER NOT NULL REFERENCES users(id),
    status       TEXT    NOT NULL DEFAULT 'confirmed' CHECK (status IN ('confirmed', 'cancelled')),
    booked_at    INTEGER NOT NULL,
    cancelled_at INTEGER,
    CHECK ((status = 'cancelled') = (cancelled_at IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX unique_confirmed_booking
    ON bookings(session_id, member_id) WHERE status = 'confirmed';
CREATE INDEX bookings_by_session ON bookings(session_id, status);
CREATE INDEX bookings_by_member ON bookings(member_id, booked_at);

-- Last line of defence behind the booking service:
-- confirmed_bookings(session) <= session.capacity.
CREATE TRIGGER booking_rules_insert BEFORE INSERT ON bookings
WHEN NEW.status = 'confirmed'
BEGIN
    SELECT RAISE(ABORT, 'booking requires an active member')
    WHERE NOT EXISTS (
        SELECT 1 FROM users
        WHERE id = NEW.member_id AND role = 'member' AND status = 'active');
    SELECT RAISE(ABORT, 'session is not open for booking')
    WHERE NOT EXISTS (
        SELECT 1 FROM class_sessions WHERE id = NEW.session_id AND status = 'scheduled');
    SELECT RAISE(ABORT, 'session is full')
    WHERE (SELECT count(*) FROM bookings
           WHERE session_id = NEW.session_id AND status = 'confirmed')
       >= (SELECT capacity FROM class_sessions WHERE id = NEW.session_id);
END;

-- Rebooking inserts a new row, so history is kept and the insert rules always apply.
CREATE TRIGGER booking_cancellation_is_final BEFORE UPDATE ON bookings
WHEN OLD.status = 'cancelled'
BEGIN SELECT RAISE(ABORT, 'cancelled bookings cannot change'); END;

CREATE TRIGGER booking_identity_is_fixed BEFORE UPDATE OF session_id, member_id ON bookings
BEGIN SELECT RAISE(ABORT, 'a booking cannot move to another session or member'); END;

CREATE TRIGGER booking_history_is_kept BEFORE DELETE ON bookings
BEGIN SELECT RAISE(ABORT, 'bookings are cancelled, not deleted'); END;

CREATE TRIGGER session_capacity_reduction BEFORE UPDATE OF capacity ON class_sessions
WHEN NEW.capacity < (SELECT count(*) FROM bookings
                     WHERE session_id = NEW.id AND status = 'confirmed')
BEGIN SELECT RAISE(ABORT, 'capacity is below confirmed bookings'); END;

CREATE TABLE attendance (
    id          INTEGER PRIMARY KEY,
    booking_id  INTEGER NOT NULL UNIQUE REFERENCES bookings(id),
    status      TEXT    NOT NULL CHECK (status IN ('present', 'absent')),
    recorded_by INTEGER NOT NULL REFERENCES users(id),
    recorded_at INTEGER NOT NULL
) STRICT;

CREATE INDEX attendance_by_recorder ON attendance(recorded_by);

CREATE TRIGGER attendance_rules_insert BEFORE INSERT ON attendance
WHEN NOT EXISTS (
    SELECT 1 FROM bookings b
    JOIN class_sessions s ON s.id = b.session_id
    JOIN users u ON u.id = NEW.recorded_by
    WHERE b.id = NEW.booking_id AND b.status = 'confirmed' AND s.status <> 'cancelled'
      AND u.status = 'active'
      AND (u.role = 'owner' OR (u.role = 'trainer' AND u.id = s.trainer_id)))
BEGIN SELECT RAISE(ABORT, 'attendance is not permitted for this booking and recorder'); END;

CREATE TRIGGER attendance_rules_update BEFORE UPDATE ON attendance
WHEN NOT EXISTS (
    SELECT 1 FROM bookings b
    JOIN class_sessions s ON s.id = b.session_id
    JOIN users u ON u.id = NEW.recorded_by
    WHERE b.id = NEW.booking_id AND b.status = 'confirmed' AND s.status <> 'cancelled'
      AND u.status = 'active'
      AND (u.role = 'owner' OR (u.role = 'trainer' AND u.id = s.trainer_id)))
BEGIN SELECT RAISE(ABORT, 'attendance is not permitted for this booking and recorder'); END;

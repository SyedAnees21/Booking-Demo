use jiff::{SignedDuration, Timestamp};
use sqlx::SqliteConnection;

use crate::domain::{
    booking::{BookableSession, CancellableBooking},
    id::{BookingId, MemberId, SessionId},
};

pub(crate) async fn is_active_member(
    connection: &mut SqliteConnection,
    member: MemberId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users
         WHERE id = ? AND role = 'member' AND status = 'active')",
    )
    .bind(member.get())
    .fetch_one(connection)
    .await
}

pub(crate) async fn find_bookable_session(
    connection: &mut SqliteConnection,
    session: SessionId,
    member: MemberId,
) -> Result<Option<BookableSession>, sqlx::Error> {
    let row: Option<(bool, i64, i64, i64, bool)> = sqlx::query_as(
        "SELECT s.status = 'scheduled', s.starts_at, s.capacity,
                (SELECT count(*) FROM bookings b
                 WHERE b.session_id = s.id AND b.status = 'confirmed'),
                EXISTS (SELECT 1 FROM bookings b
                        WHERE b.session_id = s.id AND b.member_id = ?
                          AND b.status = 'confirmed')
         FROM class_sessions s WHERE s.id = ?",
    )
    .bind(member.get())
    .bind(session.get())
    .fetch_optional(connection)
    .await?;

    row.map(
        |(scheduled, starts_at, capacity, confirmed_bookings, already_booked)| {
            Ok(BookableSession {
                scheduled,
                starts_at: timestamp(starts_at)?,
                capacity,
                confirmed_bookings,
                already_booked,
            })
        },
    )
    .transpose()
}

pub(crate) async fn insert_confirmed(
    connection: &mut SqliteConnection,
    session: SessionId,
    member: MemberId,
    now: Timestamp,
) -> Result<BookingId, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO bookings (session_id, member_id, status, booked_at)
         VALUES (?, ?, 'confirmed', ?) RETURNING id",
    )
    .bind(session.get())
    .bind(member.get())
    .bind(now.as_second())
    .fetch_one(connection)
    .await
    .map(BookingId::new)
}

/// Finds the booking only if it belongs to `member`.
pub(crate) async fn find_cancellable_booking(
    connection: &mut SqliteConnection,
    booking: BookingId,
    member: MemberId,
) -> Result<Option<CancellableBooking>, sqlx::Error> {
    let row: Option<(bool, bool, i64, i64)> = sqlx::query_as(
        "SELECT b.status = 'confirmed', s.status = 'scheduled', s.starts_at,
                g.cancellation_cutoff_minutes
         FROM bookings b
         JOIN class_sessions s ON s.id = b.session_id
         JOIN gym_settings g ON g.id = 1
         WHERE b.id = ? AND b.member_id = ?",
    )
    .bind(booking.get())
    .bind(member.get())
    .fetch_optional(connection)
    .await?;

    row.map(
        |(confirmed, session_scheduled, starts_at, cutoff_minutes)| {
            Ok(CancellableBooking {
                confirmed,
                session_scheduled,
                session_starts_at: timestamp(starts_at)?,
                // The schema limits the cutoff to one week, so this cannot overflow.
                cutoff: SignedDuration::from_mins(cutoff_minutes),
            })
        },
    )
    .transpose()
}

pub(crate) async fn mark_cancelled(
    connection: &mut SqliteConnection,
    booking: BookingId,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE bookings SET status = 'cancelled', cancelled_at = ? WHERE id = ?")
        .bind(now.as_second())
        .bind(booking.get())
        .execute(connection)
        .await
        .map(drop)
}

fn timestamp(seconds: i64) -> Result<Timestamp, sqlx::Error> {
    Timestamp::from_second(seconds).map_err(|error| sqlx::Error::Decode(error.into()))
}

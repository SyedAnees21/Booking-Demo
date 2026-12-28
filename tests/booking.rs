//! Booking and cancellation services against a real SQLite file.

mod common;
mod fixtures;

use std::{path::Path, time::Duration};

use common::{TestResult, fresh_database_path};
use fixtures::{FIRST_MEMBER, SESSION, SESSION_START, TRAINER, confirmed, seed};
use gym_booking::{
    application::{booking::BookingService, clock::Clock},
    domain::id::{BookingId, MemberId, SessionId},
    error::{AppError, AppResult, BookingError, CancellationError},
    infrastructure::database::Database,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tokio::task::JoinSet;

const DEFAULT_CUTOFF: i64 = 120 * 60;
const CUTOFF: SignedDuration = SignedDuration::from_secs(DEFAULT_CUTOFF);
const START: Timestamp = Timestamp::constant(SESSION_START, 0);
const ALICE: MemberId = MemberId::new(FIRST_MEMBER);
const BOB: MemberId = MemberId::new(FIRST_MEMBER + 1);
const YOGA: SessionId = SessionId::new(SESSION);

#[derive(Clone, Copy)]
struct FixedClock(Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// A service whose clock is stopped `seconds` before the session starts.
fn service_before_start(
    database: &Database,
    seconds: i64,
) -> Result<BookingService<FixedClock>, jiff::Error> {
    let now = Timestamp::from_second(SESSION_START - seconds)?;
    Ok(BookingService::new(database.clone(), FixedClock(now)))
}

fn assert_booking_rejected(result: AppResult<BookingId>, expected: BookingError) {
    match result {
        Err(AppError::Booking { reason, .. }) => assert_eq!(reason, expected),
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

fn assert_cancellation_rejected(result: AppResult<()>, expected: CancellationError) {
    match result {
        Err(AppError::Cancellation { reason, .. }) => assert_eq!(reason, expected),
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

/// Holds SQLite's write lock from outside the application's pool.
async fn hold_write_lock(path: &Path) -> Result<SqliteConnection, sqlx::Error> {
    let options = SqliteConnectOptions::new().filename(path);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut connection)
        .await?;
    Ok(connection)
}

#[tokio::test]
async fn member_can_book_cancel_and_rebook() -> TestResult {
    let database = Database::create(&fresh_database_path("booking_lifecycle")?).await?;
    seed(&database, 2, 1).await?;
    let service = service_before_start(&database, DEFAULT_CUTOFF + 1)?;

    let first = service.book(ALICE, YOGA).await?;
    assert_booking_rejected(
        service.book(BOB, YOGA).await,
        BookingError::SessionFull {
            confirmed: 1,
            capacity: 1,
        },
    );

    service.cancel(ALICE, first).await?;
    let second = service.book(ALICE, YOGA).await?;
    assert_ne!(first, second);

    let history: Vec<(i64, String, i64, Option<i64>)> =
        sqlx::query_as("SELECT id, status, booked_at, cancelled_at FROM bookings ORDER BY id")
            .fetch_all(database.pool())
            .await?;
    let now = SESSION_START - DEFAULT_CUTOFF - 1;
    assert_eq!(
        history,
        [
            (first.get(), "cancelled".to_owned(), now, Some(now)),
            (second.get(), "confirmed".to_owned(), now, None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn booking_enforces_member_and_session_rules() -> TestResult {
    let database = Database::create(&fresh_database_path("booking_rules")?).await?;
    seed(&database, 2, 2).await?;
    let service = service_before_start(&database, 1)?;

    service.book(ALICE, YOGA).await?;
    assert_booking_rejected(service.book(ALICE, YOGA).await, BookingError::AlreadyBooked);
    assert_booking_rejected(
        service.book(MemberId::new(TRAINER), YOGA).await,
        BookingError::MemberNotEligible,
    );
    assert_booking_rejected(
        service.book(BOB, SessionId::new(999)).await,
        BookingError::SessionNotFound,
    );
    let at_start = service_before_start(&database, 0)?;
    assert_booking_rejected(
        at_start.book(BOB, YOGA).await,
        BookingError::SessionStarted {
            starts_at: START,
            now: START,
        },
    );

    sqlx::query("UPDATE users SET status = 'suspended' WHERE id = ?")
        .bind(BOB.get())
        .execute(database.pool())
        .await?;
    assert_booking_rejected(
        service.book(BOB, YOGA).await,
        BookingError::MemberNotEligible,
    );

    sqlx::query("UPDATE class_sessions SET status = 'cancelled'")
        .execute(database.pool())
        .await?;
    assert_booking_rejected(
        service.book(ALICE, YOGA).await,
        BookingError::SessionNotScheduled,
    );
    assert_eq!(confirmed(&database).await?, 1);
    Ok(())
}

#[tokio::test]
async fn cancellation_uses_the_configured_cutoff() -> TestResult {
    let database = Database::create(&fresh_database_path("booking_cutoff")?).await?;
    seed(&database, 1, 1).await?;
    let at_cutoff = service_before_start(&database, DEFAULT_CUTOFF)?;
    let booking = at_cutoff.book(ALICE, YOGA).await?;

    assert_cancellation_rejected(
        at_cutoff.cancel(ALICE, booking).await,
        CancellationError::CutoffPassed {
            starts_at: START,
            cutoff: CUTOFF,
            now: START - CUTOFF,
        },
    );
    assert_eq!(confirmed(&database).await?, 1);

    sqlx::query("UPDATE gym_settings SET cancellation_cutoff_minutes = 60")
        .execute(database.pool())
        .await?;
    at_cutoff.cancel(ALICE, booking).await?;
    assert_eq!(confirmed(&database).await?, 0);
    Ok(())
}

#[tokio::test]
async fn cancellation_enforces_ownership_and_state() -> TestResult {
    let database = Database::create(&fresh_database_path("booking_ownership")?).await?;
    seed(&database, 2, 2).await?;
    let service = service_before_start(&database, DEFAULT_CUTOFF * 2)?;
    let alices = service.book(ALICE, YOGA).await?;
    let bobs = service.book(BOB, YOGA).await?;

    // Someone else's booking and a nonexistent one are indistinguishable.
    for unavailable in [alices, BookingId::new(999)] {
        assert_cancellation_rejected(
            service.cancel(BOB, unavailable).await,
            CancellationError::BookingNotFound,
        );
    }
    assert_eq!(confirmed(&database).await?, 2);

    service.cancel(ALICE, alices).await?;
    assert_cancellation_rejected(
        service.cancel(ALICE, alices).await,
        CancellationError::AlreadyCancelled,
    );

    sqlx::query("UPDATE class_sessions SET status = 'cancelled'")
        .execute(database.pool())
        .await?;
    assert_cancellation_rejected(
        service.cancel(BOB, bobs).await,
        CancellationError::SessionNotScheduled,
    );

    sqlx::query("UPDATE users SET status = 'suspended' WHERE id = ?")
        .bind(BOB.get())
        .execute(database.pool())
        .await?;
    assert_cancellation_rejected(
        service.cancel(BOB, bobs).await,
        CancellationError::MemberNotEligible,
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_members_cannot_overbook() -> TestResult {
    const CAPACITY: i64 = 3;
    const MEMBERS: i64 = 20;
    let database = Database::create(&fresh_database_path("booking_race_members")?).await?;
    seed(&database, MEMBERS, CAPACITY).await?;
    let service = service_before_start(&database, 1)?;

    let mut attempts = JoinSet::new();
    for member in FIRST_MEMBER..FIRST_MEMBER + MEMBERS {
        let service = service.clone();
        attempts.spawn(async move { service.book(MemberId::new(member), YOGA).await });
    }
    let mut succeeded = 0;
    while let Some(result) = attempts.join_next().await {
        match result? {
            Ok(_) => succeeded += 1,
            rejected => assert_booking_rejected(
                rejected,
                BookingError::SessionFull {
                    confirmed: CAPACITY,
                    capacity: CAPACITY,
                },
            ),
        }
    }
    assert_eq!(succeeded, CAPACITY);
    assert_eq!(confirmed(&database).await?, CAPACITY);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_concurrent_requests_take_effect_once() -> TestResult {
    const REQUESTS: usize = 8;
    let database = Database::create(&fresh_database_path("booking_race_repeat")?).await?;
    seed(&database, 1, 5).await?;
    let service = service_before_start(&database, DEFAULT_CUTOFF * 2)?;

    let mut bookings = JoinSet::new();
    for _ in 0..REQUESTS {
        let service = service.clone();
        bookings.spawn(async move { service.book(ALICE, YOGA).await });
    }
    let mut created = Vec::new();
    while let Some(result) = bookings.join_next().await {
        match result? {
            Ok(booking) => created.push(booking),
            rejected => assert_booking_rejected(rejected, BookingError::AlreadyBooked),
        }
    }
    let [booking] = created[..] else {
        panic!("expected one booking, got {created:?}");
    };

    let mut cancellations = JoinSet::new();
    for _ in 0..REQUESTS {
        let service = service.clone();
        cancellations.spawn(async move { service.cancel(ALICE, booking).await });
    }
    let mut cancelled = 0;
    while let Some(result) = cancellations.join_next().await {
        match result? {
            Ok(()) => cancelled += 1,
            rejected => {
                assert_cancellation_rejected(rejected, CancellationError::AlreadyCancelled);
            }
        }
    }
    assert_eq!(cancelled, 1);
    Ok(())
}

#[tokio::test]
async fn booking_retries_after_a_busy_timeout() -> TestResult {
    let path = fresh_database_path("booking_busy_recovers")?;
    let database = Database::create(&path).await?;
    seed(&database, 1, 1).await?;
    let service = service_before_start(&database, 1)?;

    let mut lock = hold_write_lock(&path).await?;
    // Longer than one busy timeout (1s), so succeeding requires a retry.
    let release = async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        sqlx::query("ROLLBACK").execute(&mut lock).await
    };
    let (booked, released) = tokio::join!(service.book(ALICE, YOGA), release);
    released?;
    booked?;
    assert_eq!(confirmed(&database).await?, 1);
    Ok(())
}

#[tokio::test]
async fn booking_gives_up_when_the_database_stays_busy() -> TestResult {
    let path = fresh_database_path("booking_busy_gives_up")?;
    let database = Database::create(&path).await?;
    seed(&database, 1, 1).await?;
    let service = service_before_start(&database, 1)?;

    let _lock = hold_write_lock(&path).await?;
    let result = tokio::time::timeout(Duration::from_secs(9), service.book(ALICE, YOGA)).await?;
    assert!(
        matches!(result, Err(AppError::DatabaseBusy(_))),
        "got {result:?}"
    );
    assert_eq!(confirmed(&database).await?, 0);
    Ok(())
}

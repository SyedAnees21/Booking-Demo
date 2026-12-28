//! Database integration tests against real SQLite files.

mod common;
mod fixtures;

use std::fs;

use common::{TestResult, fresh_database_path};
use fixtures::{FIRST_MEMBER, SESSION, TRAINER, confirmed, seed};
use gym_booking::{error::DatabaseError, infrastructure::database::Database};
use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tokio::task::JoinSet;

async fn book(database: &Database, member: i64) -> Result<(), sqlx::Error> {
    let mut tx = database.begin_write().await?;
    sqlx::query("INSERT INTO bookings (session_id, member_id, booked_at) VALUES (?, ?, 0)")
        .bind(SESSION)
        .bind(member)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// Asserts that SQLite itself rejected the statement, for the expected reason.
fn assert_rejected<T>(result: Result<T, sqlx::Error>, reason: &str) {
    match result {
        Err(sqlx::Error::Database(error)) => assert!(
            error.message().contains(reason),
            "expected {reason:?}, got {:?}",
            error.message()
        ),
        Err(error) => panic!("expected {reason:?}, got {error:?}"),
        Ok(_) => panic!("expected {reason:?}, but the statement succeeded"),
    }
}

#[tokio::test]
async fn every_pooled_connection_is_configured() -> TestResult {
    let database = Database::create(&fresh_database_path("db_pragmas")?).await?;
    let mut held = Vec::new();
    for _ in 0..database.pool().options().get_max_connections() {
        let mut connection = database.pool().acquire().await?;
        let settings: (String, i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT journal_mode FROM pragma_journal_mode),
                    (SELECT foreign_keys FROM pragma_foreign_keys),
                    (SELECT timeout FROM pragma_busy_timeout),
                    (SELECT synchronous FROM pragma_synchronous),
                    (SELECT trusted_schema FROM pragma_trusted_schema)",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(settings, ("wal".to_owned(), 1, 1000, 2, 0));
        held.push(connection); // forces the next iteration onto a new connection
    }
    Ok(())
}

#[tokio::test]
async fn data_survives_reopening() -> TestResult {
    let path = fresh_database_path("db_reopen")?;
    let database = Database::create(&path).await?;
    seed(&database, 1, 1).await?;
    book(&database, FIRST_MEMBER).await?;
    database.close().await;

    let reopened = Database::open(&path).await?;
    assert_eq!(confirmed(&reopened).await?, 1);
    Ok(())
}

#[tokio::test]
async fn opening_an_older_database_applies_pending_migrations() -> TestResult {
    let path = fresh_database_path("db_upgrade")?;
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let old = SqlitePool::connect_with(options).await?;
    sqlx::migrate!().run_to(1, &old).await?;
    sqlx::query(
        "INSERT INTO users (email, role, created_at, updated_at)
         VALUES ('owner@example.test', 'owner', 0, 0)",
    )
    .execute(&old)
    .await?;
    old.close().await;

    let database = Database::open(&path).await?;
    database.check().await?;
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(database.pool())
        .await?;
    assert_eq!(users, 1);
    Ok(())
}

#[tokio::test]
async fn creating_never_replaces_an_existing_file() -> TestResult {
    let path = fresh_database_path("db_no_overwrite")?;
    fs::write(&path, "precious")?;
    let result = Database::create(&path).await;
    assert!(matches!(result, Err(DatabaseError::AlreadyExists(_))));
    assert_eq!(fs::read_to_string(&path)?, "precious");
    Ok(())
}

#[tokio::test]
async fn opening_refuses_missing_and_blank_files() -> TestResult {
    let path = fresh_database_path("db_refuse_blank")?;
    let missing = Database::open(&path).await;
    assert!(matches!(missing, Err(DatabaseError::Missing(_))));
    assert!(!path.exists());

    fs::write(&path, "")?;
    let blank = Database::open(&path).await;
    assert!(matches!(blank, Err(DatabaseError::NotInitialised(_))));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_bookings_never_exceed_capacity() -> TestResult {
    const CAPACITY: i64 = 3;
    const MEMBERS: i64 = 20;
    let database = Database::create(&fresh_database_path("db_capacity_race")?).await?;
    seed(&database, MEMBERS, CAPACITY).await?;

    let mut attempts = JoinSet::new();
    for member in FIRST_MEMBER..FIRST_MEMBER + MEMBERS {
        let database = database.clone();
        attempts.spawn(async move { book(&database, member).await });
    }
    let mut succeeded = 0;
    while let Some(result) = attempts.join_next().await {
        match result? {
            Ok(()) => succeeded += 1,
            rejected => assert_rejected(rejected, "session is full"),
        }
    }

    assert_eq!(succeeded, CAPACITY);
    assert_eq!(confirmed(&database).await?, CAPACITY);
    Ok(())
}

#[tokio::test]
async fn cancelling_releases_the_place_and_keeps_history() -> TestResult {
    let database = Database::create(&fresh_database_path("db_cancel")?).await?;
    seed(&database, 2, 1).await?;
    book(&database, FIRST_MEMBER).await?;
    assert_rejected(book(&database, FIRST_MEMBER + 1).await, "session is full");

    sqlx::query("UPDATE bookings SET status = 'cancelled', cancelled_at = 1")
        .execute(database.pool())
        .await?;
    book(&database, FIRST_MEMBER + 1).await?;

    let reinstated =
        sqlx::query("UPDATE bookings SET status = 'confirmed', cancelled_at = NULL WHERE id = 1")
            .execute(database.pool())
            .await;
    assert_rejected(reinstated, "cancelled bookings cannot change");
    let deleted = sqlx::query("DELETE FROM bookings")
        .execute(database.pool())
        .await;
    assert_rejected(deleted, "not deleted");
    Ok(())
}

#[tokio::test]
async fn invalid_bookings_are_rejected() -> TestResult {
    let database = Database::create(&fresh_database_path("db_booking_rules")?).await?;
    seed(&database, 3, 2).await?;
    book(&database, FIRST_MEMBER).await?;
    assert_rejected(book(&database, FIRST_MEMBER).await, "UNIQUE");
    assert_rejected(book(&database, TRAINER).await, "active member");

    book(&database, FIRST_MEMBER + 1).await?;
    let reduced = sqlx::query("UPDATE class_sessions SET capacity = 1")
        .execute(database.pool())
        .await;
    assert_rejected(reduced, "below confirmed bookings");

    sqlx::query("UPDATE class_sessions SET status = 'cancelled'")
        .execute(database.pool())
        .await?;
    assert_rejected(book(&database, FIRST_MEMBER + 2).await, "not open");
    Ok(())
}

#[tokio::test]
async fn only_the_assigned_trainer_can_record_attendance() -> TestResult {
    let database = Database::create(&fresh_database_path("db_attendance")?).await?;
    seed(&database, 1, 1).await?;
    book(&database, FIRST_MEMBER).await?;
    sqlx::query(
        "INSERT INTO users (id, email, role, created_at, updated_at)
         VALUES (2, 'other@example.test', 'trainer', 0, 0)",
    )
    .execute(database.pool())
    .await?;

    let record = |recorder: i64| {
        sqlx::query(
            "INSERT INTO attendance (booking_id, status, recorded_by, recorded_at)
             VALUES (1, 'present', ?, 0)",
        )
        .bind(recorder)
        .execute(database.pool())
    };
    assert_rejected(record(2).await, "not permitted");
    assert_rejected(record(FIRST_MEMBER).await, "not permitted");
    record(TRAINER).await?;
    Ok(())
}

#[tokio::test]
async fn schema_rejects_plaintext_passwords_and_broken_references() -> TestResult {
    let database = Database::create(&fresh_database_path("db_constraints")?).await?;
    let plaintext = sqlx::query(
        "INSERT INTO users (email, password_hash, role, created_at, updated_at)
         VALUES ('a@example.test', 'hunter2', 'member', 0, 0)",
    )
    .execute(database.pool())
    .await;
    assert_rejected(plaintext, "CHECK");

    let orphan = sqlx::query(
        "INSERT INTO auth_sessions (user_id, token_hash, created_at, last_used_at, expires_at)
         VALUES (999, zeroblob(32), 0, 0, 1)",
    )
    .execute(database.pool())
    .await;
    assert_rejected(orphan, "FOREIGN KEY");
    Ok(())
}

//! Gym data shared by the tests that need a bookable session.

use gym_booking::infrastructure::database::Database;

pub const TRAINER: i64 = 1;
pub const FIRST_MEMBER: i64 = 100;
pub const SESSION: i64 = 1;
pub const SESSION_START: i64 = 1_000_000;

/// Adds one trainer, `members` members and a scheduled session.
pub async fn seed(database: &Database, members: i64, capacity: i64) -> Result<(), sqlx::Error> {
    let mut tx = database.begin_write().await?;
    sqlx::query(
        "INSERT INTO users (id, email, role, created_at, updated_at)
         VALUES (?, 'trainer@example.test', 'trainer', 0, 0)",
    )
    .bind(TRAINER)
    .execute(&mut *tx)
    .await?;
    for id in FIRST_MEMBER..FIRST_MEMBER + members {
        sqlx::query(
            "INSERT INTO users (id, email, role, created_at, updated_at)
             VALUES (?, ?, 'member', 0, 0)",
        )
        .bind(id)
        .bind(format!("member{id}@example.test"))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO class_definitions
         (id, name, duration_minutes, default_capacity, created_at, updated_at)
         VALUES (1, 'Yoga', 60, ?, 0, 0)",
    )
    .bind(capacity)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO class_sessions
         (id, class_id, trainer_id, starts_at, ends_at, capacity, created_at, updated_at)
         VALUES (?, 1, ?, ?, ?, ?, 0, 0)",
    )
    .bind(SESSION)
    .bind(TRAINER)
    .bind(SESSION_START)
    .bind(SESSION_START + 3600)
    .bind(capacity)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub async fn confirmed(database: &Database) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM bookings WHERE status = 'confirmed'")
        .fetch_one(database.pool())
        .await
}

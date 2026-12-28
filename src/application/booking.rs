//! Members booking sessions and cancelling their own bookings.

use tracing::instrument;

use crate::{
    application::clock::Clock,
    domain::id::{BookingId, MemberId, SessionId},
    error::{AppError, AppResult, BookingError, CancellationError},
    infrastructure::{database::Database, repositories::bookings},
};

/// Each operation runs in one immediate write transaction. Returning early drops
/// the transaction, which rolls it back.
///
/// `member` must come from the authenticated session, never from request data.
#[derive(Debug, Clone)]
pub struct BookingService<C> {
    database: Database,
    clock: C,
}

impl<C: Clock> BookingService<C> {
    pub fn new(database: Database, clock: C) -> Self {
        Self { database, clock }
    }

    #[instrument(name = "booking.book", skip_all, fields(%member, %session))]
    pub async fn book(&self, member: MemberId, session: SessionId) -> AppResult<BookingId> {
        let refused = |reason| AppError::Booking {
            member,
            session,
            reason,
        };
        let mut tx = self.database.begin_write().await?;
        // Read after the lock is held: waiting for it may have passed a deadline.
        let now = self.clock.now();

        if !bookings::is_active_member(&mut tx, member).await? {
            return Err(refused(BookingError::MemberNotEligible));
        }
        bookings::find_bookable_session(&mut tx, session, member)
            .await?
            .ok_or(BookingError::SessionNotFound)
            .and_then(|found| found.check(now))
            .map_err(refused)?;

        let booking = bookings::insert_confirmed(&mut tx, session, member, now).await?;
        tx.commit().await?;
        tracing::info!(%booking, "booking created");
        Ok(booking)
    }

    #[instrument(name = "booking.cancel", skip_all, fields(%member, %booking))]
    pub async fn cancel(&self, member: MemberId, booking: BookingId) -> AppResult<()> {
        let refused = |reason| AppError::Cancellation {
            member,
            booking,
            reason,
        };
        let mut tx = self.database.begin_write().await?;
        let now = self.clock.now();

        if !bookings::is_active_member(&mut tx, member).await? {
            return Err(refused(CancellationError::MemberNotEligible));
        }
        bookings::find_cancellable_booking(&mut tx, booking, member)
            .await?
            .ok_or(CancellationError::BookingNotFound)
            .and_then(|found| found.check(now))
            .map_err(refused)?;

        bookings::mark_cancelled(&mut tx, booking, now).await?;
        tx.commit().await?;
        tracing::info!("booking cancelled");
        Ok(())
    }
}

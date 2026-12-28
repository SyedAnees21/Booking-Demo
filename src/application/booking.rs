//! Members booking sessions and cancelling their own bookings.

use crate::{
    application::{clock::Clock, error::ServiceError},
    domain::{
        booking::{BookingRejection, CancellationRejection},
        id::{BookingId, MemberId, SessionId},
    },
    infrastructure::{database::Database, repositories::bookings},
};

pub type BookingError = ServiceError<BookingRejection>;
pub type CancellationError = ServiceError<CancellationRejection>;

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

    pub async fn book(
        &self,
        member: MemberId,
        session: SessionId,
    ) -> Result<BookingId, BookingError> {
        let mut tx = self.database.begin_write().await?;
        // Read after the lock is held: waiting for it may have passed a deadline.
        let now = self.clock.now();

        if !bookings::is_active_member(&mut tx, member).await? {
            return Err(ServiceError::Rejected(BookingRejection::MemberNotEligible));
        }
        bookings::find_bookable_session(&mut tx, session, member)
            .await?
            .ok_or(BookingRejection::SessionNotFound)
            .and_then(|found| found.check(now))
            .map_err(ServiceError::Rejected)?;

        let booking = bookings::insert_confirmed(&mut tx, session, member, now).await?;
        tx.commit().await?;
        tracing::info!(%booking, %session, %member, "booking created");
        Ok(booking)
    }

    pub async fn cancel(
        &self,
        member: MemberId,
        booking: BookingId,
    ) -> Result<(), CancellationError> {
        let mut tx = self.database.begin_write().await?;
        let now = self.clock.now();

        if !bookings::is_active_member(&mut tx, member).await? {
            return Err(ServiceError::Rejected(
                CancellationRejection::MemberNotEligible,
            ));
        }
        bookings::find_cancellable_booking(&mut tx, booking, member)
            .await?
            .ok_or(CancellationRejection::BookingNotFound)
            .and_then(|found| found.check(now))
            .map_err(ServiceError::Rejected)?;

        bookings::mark_cancelled(&mut tx, booking, now).await?;
        tx.commit().await?;
        tracing::info!(%booking, %member, "booking cancelled");
        Ok(())
    }
}

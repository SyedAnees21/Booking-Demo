//! Decides what a client learns about an [`AppError`]: a status and general wording.
//! The detail goes to the log only.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

use crate::error::{AppError, BookingError, CancellationError};

/// Wording for the `error_page` middleware to show. It is `&'static str` so that
/// no runtime value, such as an ID or an error's text, can reach a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientMessage(pub &'static str);

impl IntoResponse for AppError {
    /// Logs the error once, inside the request's span, then forgets the detail.
    fn into_response(self) -> Response {
        let (status, message) = client_view(&self);
        match status {
            StatusCode::INTERNAL_SERVER_ERROR => tracing::error!(error = %self, "request failed"),
            StatusCode::SERVICE_UNAVAILABLE => tracing::warn!(error = %self, "request failed"),
            _ => tracing::info!(error = %self, "request refused"),
        }

        let mut response = status.into_response();
        if let Some(message) = message {
            response.extensions_mut().insert(ClientMessage(message));
        }
        response
    }
}

/// `None` leaves the wording to the status. There is no catch-all arm: every new
/// error needs a decision here.
fn client_view(error: &AppError) -> (StatusCode, Option<&'static str>) {
    match error {
        AppError::Booking { reason, .. } => booking_view(reason),
        AppError::Cancellation { reason, .. } => cancellation_view(reason),
        AppError::DatabaseBusy(_) | AppError::NotReady(_) | AppError::Overloaded { .. } => {
            (StatusCode::SERVICE_UNAVAILABLE, None)
        }
        AppError::Database(_)
        | AppError::Template(_)
        | AppError::Metrics(_)
        | AppError::Panicked => (StatusCode::INTERNAL_SERVER_ERROR, None),
    }
}

fn booking_view(error: &BookingError) -> (StatusCode, Option<&'static str>) {
    let conflict = |message| (StatusCode::CONFLICT, Some(message));
    match error {
        BookingError::MemberNotEligible => (StatusCode::FORBIDDEN, None),
        BookingError::SessionNotFound => (StatusCode::NOT_FOUND, None),
        BookingError::SessionNotScheduled | BookingError::SessionStarted { .. } => {
            conflict("This class is no longer open for booking.")
        }
        BookingError::AlreadyBooked => conflict("You have already booked this class."),
        BookingError::SessionFull { .. } => conflict("This class is full."),
    }
}

fn cancellation_view(error: &CancellationError) -> (StatusCode, Option<&'static str>) {
    let conflict = |message| (StatusCode::CONFLICT, Some(message));
    match error {
        CancellationError::MemberNotEligible => (StatusCode::FORBIDDEN, None),
        CancellationError::BookingNotFound => (StatusCode::NOT_FOUND, None),
        CancellationError::AlreadyCancelled => conflict("This booking is already cancelled."),
        CancellationError::SessionNotScheduled | CancellationError::CutoffPassed { .. } => {
            conflict("This booking can no longer be cancelled.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::id::{BookingId, MemberId, SessionId};

    fn view(error: impl Into<AppError>) -> (StatusCode, Option<ClientMessage>) {
        let response = error.into().into_response();
        let message = response.extensions().get::<ClientMessage>().copied();
        (response.status(), message)
    }

    fn booking(reason: BookingError) -> AppError {
        AppError::Booking {
            member: MemberId::new(1),
            session: SessionId::new(2),
            reason,
        }
    }

    fn cancellation(reason: CancellationError) -> AppError {
        AppError::Cancellation {
            member: MemberId::new(1),
            booking: BookingId::new(3),
            reason,
        }
    }

    #[test]
    fn refusals_map_to_the_documented_statuses() {
        for (error, expected) in [
            (
                booking(BookingError::MemberNotEligible),
                StatusCode::FORBIDDEN,
            ),
            (
                booking(BookingError::SessionNotFound),
                StatusCode::NOT_FOUND,
            ),
            (booking(BookingError::AlreadyBooked), StatusCode::CONFLICT),
            (
                cancellation(CancellationError::BookingNotFound),
                StatusCode::NOT_FOUND,
            ),
            (
                cancellation(CancellationError::AlreadyCancelled),
                StatusCode::CONFLICT,
            ),
        ] {
            assert_eq!(view(error).0, expected);
        }
    }

    #[test]
    fn refusals_name_the_member_and_session_for_the_log() {
        let full = BookingError::SessionFull {
            confirmed: 8,
            capacity: 8,
        };
        assert_eq!(
            booking(full).to_string(),
            "member 1 cannot book session 2: session is full: 8 of 8 places taken"
        );
    }

    #[test]
    fn database_failures_tell_the_client_only_whether_to_retry() {
        assert_eq!(
            view(sqlx::Error::PoolTimedOut),
            (StatusCode::SERVICE_UNAVAILABLE, None)
        );
        assert_eq!(
            view(sqlx::Error::PoolClosed),
            (StatusCode::INTERNAL_SERVER_ERROR, None)
        );
    }
}

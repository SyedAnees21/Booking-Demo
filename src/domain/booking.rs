//! Rules deciding whether a member may book a session or cancel a booking.

use jiff::{SignedDuration, Timestamp};

use crate::error::{BookingError, CancellationError};

/// What the booking rules need to know about a session, from one member's viewpoint.
#[derive(Debug, Clone, Copy)]
pub struct BookableSession {
    pub scheduled: bool,
    pub starts_at: Timestamp,
    pub capacity: i64,
    pub confirmed_bookings: i64,
    pub already_booked: bool,
}

impl BookableSession {
    /// Booking is open until the session starts.
    pub fn check(&self, now: Timestamp) -> Result<(), BookingError> {
        if !self.scheduled {
            Err(BookingError::SessionNotScheduled)
        } else if now >= self.starts_at {
            Err(BookingError::SessionStarted {
                starts_at: self.starts_at,
                now,
            })
        } else if self.already_booked {
            Err(BookingError::AlreadyBooked)
        } else if self.confirmed_bookings >= self.capacity {
            Err(BookingError::SessionFull {
                confirmed: self.confirmed_bookings,
                capacity: self.capacity,
            })
        } else {
            Ok(())
        }
    }
}

/// What the cancellation rules need to know about a booking and its session.
#[derive(Debug, Clone, Copy)]
pub struct CancellableBooking {
    pub confirmed: bool,
    pub session_scheduled: bool,
    pub session_starts_at: Timestamp,
    pub cutoff: SignedDuration,
}

impl CancellableBooking {
    /// Cancellation must happen strictly before the cutoff.
    pub fn check(&self, now: Timestamp) -> Result<(), CancellationError> {
        if !self.confirmed {
            Err(CancellationError::AlreadyCancelled)
        } else if !self.session_scheduled {
            Err(CancellationError::SessionNotScheduled)
        } else if self.session_starts_at.duration_since(now) <= self.cutoff {
            Err(CancellationError::CutoffPassed {
                starts_at: self.session_starts_at,
                cutoff: self.cutoff,
                now,
            })
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Timestamp = Timestamp::constant(1_000_000, 0);
    const NANOSECOND: SignedDuration = SignedDuration::from_nanos(1);

    fn session() -> BookableSession {
        BookableSession {
            scheduled: true,
            starts_at: START,
            capacity: 2,
            confirmed_bookings: 1,
            already_booked: false,
        }
    }

    fn booking() -> CancellableBooking {
        CancellableBooking {
            confirmed: true,
            session_scheduled: true,
            session_starts_at: START,
            cutoff: SignedDuration::from_mins(120),
        }
    }

    #[test]
    fn booking_closes_exactly_at_session_start() {
        assert_eq!(session().check(START - NANOSECOND), Ok(()));
        assert_eq!(
            session().check(START),
            Err(BookingError::SessionStarted {
                starts_at: START,
                now: START
            })
        );
    }

    #[test]
    fn unavailable_sessions_cannot_be_booked() {
        let now = START - SignedDuration::from_hours(1);
        let cases = [
            (
                BookableSession {
                    scheduled: false,
                    ..session()
                },
                BookingError::SessionNotScheduled,
            ),
            (
                BookableSession {
                    already_booked: true,
                    ..session()
                },
                BookingError::AlreadyBooked,
            ),
            (
                BookableSession {
                    confirmed_bookings: 2,
                    ..session()
                },
                BookingError::SessionFull {
                    confirmed: 2,
                    capacity: 2,
                },
            ),
        ];
        for (session, rejection) in cases {
            assert_eq!(session.check(now), Err(rejection));
        }
    }

    #[test]
    fn cancellation_closes_exactly_at_cutoff() {
        let cutoff = START - booking().cutoff;
        assert_eq!(booking().check(cutoff - NANOSECOND), Ok(()));
        assert_eq!(
            booking().check(cutoff),
            Err(CancellationError::CutoffPassed {
                starts_at: START,
                cutoff: booking().cutoff,
                now: cutoff
            })
        );
    }

    #[test]
    fn zero_cutoff_still_closes_at_session_start() {
        let booking = CancellableBooking {
            cutoff: SignedDuration::ZERO,
            ..booking()
        };
        assert_eq!(booking.check(START - NANOSECOND), Ok(()));
        assert_eq!(
            booking.check(START),
            Err(CancellationError::CutoffPassed {
                starts_at: START,
                cutoff: SignedDuration::ZERO,
                now: START
            })
        );
    }

    #[test]
    fn inactive_bookings_cannot_be_cancelled() {
        let now = START - SignedDuration::from_hours(24);
        let cancelled = CancellableBooking {
            confirmed: false,
            ..booking()
        };
        let session_cancelled = CancellableBooking {
            session_scheduled: false,
            ..booking()
        };
        assert_eq!(
            cancelled.check(now),
            Err(CancellationError::AlreadyCancelled)
        );
        assert_eq!(
            session_cancelled.check(now),
            Err(CancellationError::SessionNotScheduled)
        );
    }
}

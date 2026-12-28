//! Rules deciding whether a member may book a session or cancel a booking.

use std::{error::Error, fmt};

use jiff::{SignedDuration, Timestamp};

/// What the booking rules need to know about a session, from one member's viewpoint.
#[derive(Debug, Clone, Copy)]
pub struct BookableSession {
    pub scheduled: bool,
    pub starts_at: Timestamp,
    pub capacity: i64,
    pub confirmed_bookings: i64,
    pub already_booked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookingRejection {
    MemberNotEligible,
    SessionNotFound,
    SessionNotScheduled,
    SessionStarted,
    AlreadyBooked,
    SessionFull,
}

impl BookableSession {
    /// Booking is open until the session starts.
    pub fn check(&self, now: Timestamp) -> Result<(), BookingRejection> {
        if !self.scheduled {
            Err(BookingRejection::SessionNotScheduled)
        } else if now >= self.starts_at {
            Err(BookingRejection::SessionStarted)
        } else if self.already_booked {
            Err(BookingRejection::AlreadyBooked)
        } else if self.confirmed_bookings >= self.capacity {
            Err(BookingRejection::SessionFull)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancellationRejection {
    MemberNotEligible,
    /// Also covers other members' bookings, so their existence is not revealed.
    BookingNotFound,
    AlreadyCancelled,
    SessionNotScheduled,
    CutoffPassed,
}

impl CancellableBooking {
    /// Cancellation must happen strictly before the cutoff.
    pub fn check(&self, now: Timestamp) -> Result<(), CancellationRejection> {
        if !self.confirmed {
            Err(CancellationRejection::AlreadyCancelled)
        } else if !self.session_scheduled {
            Err(CancellationRejection::SessionNotScheduled)
        } else if self.session_starts_at.duration_since(now) <= self.cutoff {
            Err(CancellationRejection::CutoffPassed)
        } else {
            Ok(())
        }
    }
}

impl fmt::Display for BookingRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MemberNotEligible => "only active members can book",
            Self::SessionNotFound => "session not found",
            Self::SessionNotScheduled => "session is not open for booking",
            Self::SessionStarted => "session has already started",
            Self::AlreadyBooked => "session is already booked",
            Self::SessionFull => "session is full",
        })
    }
}

impl fmt::Display for CancellationRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MemberNotEligible => "only active members can cancel",
            Self::BookingNotFound => "booking not found",
            Self::AlreadyCancelled => "booking is already cancelled",
            Self::SessionNotScheduled => "session is no longer scheduled",
            Self::CutoffPassed => "the cancellation cutoff has passed",
        })
    }
}

impl Error for BookingRejection {}
impl Error for CancellationRejection {}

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
            Err(BookingRejection::SessionStarted)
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
                BookingRejection::SessionNotScheduled,
            ),
            (
                BookableSession {
                    already_booked: true,
                    ..session()
                },
                BookingRejection::AlreadyBooked,
            ),
            (
                BookableSession {
                    confirmed_bookings: 2,
                    ..session()
                },
                BookingRejection::SessionFull,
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
            Err(CancellationRejection::CutoffPassed)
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
            Err(CancellationRejection::CutoffPassed)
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
            Err(CancellationRejection::AlreadyCancelled)
        );
        assert_eq!(
            session_cancelled.check(now),
            Err(CancellationRejection::SessionNotScheduled)
        );
    }
}

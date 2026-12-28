//! Typed identifiers, so one kind of ID cannot be passed where another is expected.

use std::{fmt, marker::PhantomData};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id<T> {
    value: i64,
    kind: PhantomData<T>,
}

impl<T> Id<T> {
    pub const fn new(value: i64) -> Self {
        Self {
            value,
            kind: PhantomData,
        }
    }

    pub const fn get(&self) -> i64 {
        self.value
    }
}

impl<T> fmt::Display for Id<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.value.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassSession {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Booking {}

pub type MemberId = Id<Member>;
pub type SessionId = Id<ClassSession>;
pub type BookingId = Id<Booking>;

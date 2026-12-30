//! Gym class booking demo. The layers are described in `docs/ARCHITECTURE.md`.

pub mod config;
pub mod error;
pub mod infrastructure;
pub mod server;
pub mod state;
pub mod web;

#[cfg(test)]
mod test_support;

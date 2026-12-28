//! Helpers shared by the integration tests.

use std::{error::Error, fs, io, path::PathBuf};

pub type TestResult = Result<(), Box<dyn Error>>;

/// Returns a database path in a clean directory under `target/tmp`.
/// `name` must be unique across all tests.
pub fn fresh_database_path(name: &str) -> io::Result<PathBuf> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    match fs::remove_dir_all(&directory) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => fs::create_dir_all(&directory)?,
    }
    Ok(directory.join("gym.db"))
}

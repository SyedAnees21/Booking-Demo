//! `init-db` that is interrupted, or run twice at once, with real processes.

mod common;

use {
    common::{Finished, Folder, Process, TestResult, gym},
    sqlx::{ConnectOptions, Connection, sqlite::SqliteConnectOptions},
    std::{
        fs,
        path::Path,
        thread,
        time::{Duration, Instant},
    },
};

/// Only so that a broken program fails instead of hanging.
const GIVE_UP: Duration = Duration::from_secs(20);

fn init_db(folder: &Folder) -> TestResult<Process> {
    Process::spawn(gym(folder, &["init-db"]))
}

/// The main file at `path` alone is a whole database of ours. Looks at a copy,
/// so that the file is not touched.
async fn assert_complete(path: &Path) -> TestResult {
    let folder = Folder::new()?;
    fs::copy(path, folder.file())?;
    let mut database = SqliteConnectOptions::new()
        .filename(folder.file())
        .connect()
        .await?;
    let mark: i64 = sqlx::query_scalar("PRAGMA application_id")
        .fetch_one(&mut database)
        .await?;
    assert_eq!(mark, 0x4759_4D42, "not marked as ours");
    let migrations: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM _sqlx_migrations WHERE success",
    )
    .fetch_one(&mut database)
    .await?;
    assert!(migrations > 0);
    let check: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut database)
        .await?;
    assert_eq!(check, "ok");
    database.close().await?;
    Ok(())
}

fn assert_refused(finished: &Finished) {
    let stderr = &finished.stderr;
    assert_eq!(finished.code, Some(1), "{stderr}");
    assert!(stderr.contains("already exists and was left unchanged"));
}

/// Where to interrupt a run. Which state it is in by then does not matter for
/// what must hold afterwards.
#[derive(Debug)]
enum Moment {
    /// As soon as this name, or one ending in it, is in the data folder.
    Seen(&'static str),
    After(Duration),
    /// Not at all.
    Never,
}

/// Runs `init-db`, kills it at `moment` unless it ends first, runs it again and
/// checks both. Returns whether the first run left unfinished files.
async fn interrupted(moment: &Moment) -> TestResult<bool> {
    let folder = Folder::new()?;
    let data = folder.0.join("data");
    let path = data.join("gym.db");

    let started = Instant::now();
    let mut first = init_db(&folder)?;
    let reached = || match moment {
        Moment::Seen(end) => fs::read_dir(&data).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().ends_with(end))
        }),
        Moment::After(delay) => started.elapsed() >= *delay,
        Moment::Never => false,
    };
    // Spins rather than sleeps, to hit moments that last under a millisecond.
    while !reached() && !first.has_ended()? {
        assert!(started.elapsed() < GIVE_UP, "{moment:?}: still running");
        thread::yield_now();
    }
    let first = first.kill()?;

    let published = path.try_exists()?;
    let unfinished = !published && data.try_exists()?;
    if first.code == Some(0) {
        assert!(published, "{moment:?}: success without a database");
    }
    let before = if published {
        assert_complete(&path).await?;
        Some(fs::read(&path)?)
    } else {
        None
    };

    let second = init_db(&folder)?.finish()?;
    match before {
        Some(bytes) => {
            assert_refused(&second);
            assert!(fs::read(&path)? == bytes, "{moment:?}: changed");
        }
        None => {
            assert_eq!(second.code, Some(0), "{moment:?}: {}", second.stderr);
        }
    }
    assert_complete(&path).await?;
    Ok(unfinished)
}

#[tokio::test]
async fn a_killed_init_db_never_leaves_a_partial_database_in_the_way()
-> TestResult {
    // How long a whole run takes here, to spread the kills over it.
    let folder = Folder::new()?;
    let started = Instant::now();
    assert_eq!(init_db(&folder)?.finish()?.code, Some(0));
    let whole = started.elapsed();

    let mut moments = vec![
        Moment::After(Duration::ZERO),
        // The unfinished file, its journal, and the real name.
        Moment::Seen(".db"),
        Moment::Seen(".db"),
        Moment::Seen("-wal"),
        Moment::Seen("-wal"),
        Moment::Seen("gym.db"),
        Moment::Never,
    ];
    moments.extend((1..=12).map(|part| Moment::After(whole * part / 12)));
    let mut unfinished = 0;
    for moment in &moments {
        unfinished += usize::from(interrupted(moment).await?);
    }
    println!("{unfinished} of {} runs left files behind", moments.len());
    Ok(())
}

#[tokio::test]
async fn of_two_init_db_processes_at_once_exactly_one_succeeds() -> TestResult {
    for _ in 0..10 {
        let folder = Folder::new()?;
        let (one, other) = (init_db(&folder)?, init_db(&folder)?);
        let mut runs = [one.finish()?, other.finish()?];
        runs.sort_by_key(|run| run.code);
        let [created, refused] = &runs;
        assert_eq!(created.code, Some(0), "{}", created.stderr);
        assert_refused(refused);
        assert_eq!(folder.contents()?, ["data", "data/gym.db"]);
        assert_complete(&folder.0.join("data").join("gym.db")).await?;
    }
    Ok(())
}

//! The real program: its commands, settings, startup and stop.
//!
//! Every run has a cleared environment and a working folder of its own, so
//! nothing of the machine it is tested on is read or changed.

mod common;

use {
    common::{
        Finished,
        Folder,
        NOT_CACHED,
        Process,
        Reply,
        TestResult,
        assert_error_page,
        assert_safe_headers,
        gym,
        without_log_ids,
    },
    gym_booking::infrastructure::database::Database,
    sqlx::{ConnectOptions, Connection, sqlite::SqliteConnectOptions},
    std::{
        collections::HashSet,
        fs,
        io::{Read, Write},
        net::{SocketAddr, TcpListener, TcpStream},
        sync::mpsc::{self, RecvTimeoutError},
        thread,
        time::Duration,
    },
};

const MARKER: &str = "marker-7f3a";

/// As `docs/ARCHITECTURE.md` section 3 states it.
const CONNECTION_LIMIT: usize = 512;
/// Real time, only so that a broken server fails instead of hanging.
const GIVE_UP: Duration = Duration::from_secs(5);
/// A request that leaves its connection open.
const KEPT_OPEN: &[u8] = b"GET /health HTTP/1.1\r\nHost: test\r\n\r\n";

fn run(folder: &Folder, arguments: &[&str]) -> TestResult<Finished> {
    Process::spawn(gym(folder, arguments))?.finish()
}

fn run_with(
    folder: &Folder,
    arguments: &[&str],
    settings: &[(&str, &str)],
) -> TestResult<Finished> {
    let mut command = gym(folder, arguments);
    command.envs(settings.iter().copied());
    Process::spawn(command)?.finish()
}

/// Ended with status 1 and said `expected` on stderr, and nothing on stdout.
fn assert_refused(finished: &Finished, expected: &str) {
    let stderr = &finished.stderr;
    assert_eq!(finished.code, Some(1), "{stderr}");
    assert!(stderr.starts_with("gym-booking: "), "{stderr}");
    assert!(stderr.contains(expected), "{expected} not in {stderr}");
    assert_eq!(finished.stdout, "");
}

/// Starts the server on a port of the system's choice and returns once it is
/// listening. The line is written after the port is bound and names it, so a
/// connection made now is accepted.
fn start(
    folder: &Folder,
    settings: &[(&str, &str)],
) -> TestResult<(Process, SocketAddr)> {
    const LISTENING: &str = "listening address=";
    let mut command = gym(folder, &[]);
    command
        .env("GYM_BIND_ADDR", "127.0.0.1:0")
        .envs(settings.iter().copied());
    let mut server = Process::spawn(command)?;
    let line = server.wait_for(LISTENING)?;
    let address: SocketAddr = line
        .split_once(LISTENING)
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .ok_or("no address")?
        .parse()?;
    assert_ne!(address.port(), 0, "{line}");
    Ok((server, address))
}

/// How many rows the long journal holds, about 4 KiB each.
const BALLAST: i64 = 8_000;

/// Puts a database in `folder` as a server that was killed leaves it: with a
/// long journal that is not yet in the main file. Folding it in takes long
/// enough that only a program which waits for its database to close gets it
/// done before it ends.
async fn leave_a_long_journal(folder: &Folder) -> TestResult {
    let source = Folder::new()?;
    Database::create(&source.file()).await?;
    let mut writer = SqliteConnectOptions::new()
        .filename(source.file())
        .pragma("wal_autocheckpoint", "0")
        .connect()
        .await?;
    sqlx::query("CREATE TABLE ballast (data BLOB)")
        .execute(&mut writer)
        .await?;
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE \
         i < ?) INSERT INTO ballast SELECT zeroblob(4000) FROM n",
    )
    .bind(BALLAST)
    .execute(&mut writer)
    .await?;

    // Copied while the writer is still open, so nothing has been folded in.
    let data = folder.0.join("data");
    fs::create_dir(&data)?;
    fs::copy(source.file(), data.join("gym.db"))?;
    fs::copy(source.0.join("gym.db-wal"), data.join("gym.db-wal"))?;
    writer.close().await?;
    assert!(fs::metadata(data.join("gym.db-wal"))?.len() > 30_000_000);
    assert!(fs::metadata(data.join("gym.db"))?.len() < 1_000_000);
    Ok(())
}

/// The journal of `leave_a_long_journal` is gone and all of it is in the main
/// file.
async fn assert_closed_in_order(folder: &Folder) -> TestResult {
    // Before anything here opens the database.
    assert_eq!(folder.contents()?, ["data", "data/gym.db"]);
    let database =
        Database::open(&folder.0.join("data").join("gym.db")).await?;
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ballast")
        .fetch_one(database.read())
        .await?;
    assert_eq!(rows, BALLAST);
    database.close().await;
    Ok(())
}

fn exchange(address: SocketAddr, sent: &str) -> TestResult<Reply> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(GIVE_UP))?;
    stream.write_all(sent.as_bytes())?;
    let mut received = Vec::new();
    stream.read_to_end(&mut received)?;
    Reply::parse(&received)
}

/// One response from a connection that stays open.
fn read_reply(stream: &mut TcpStream) -> TestResult<Reply> {
    let mut received = Vec::new();
    let mut chunk = [0; 1024];
    while !Reply::is_complete(&received) {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        received.extend_from_slice(&chunk[..read]);
    }
    Reply::parse(&received)
}

fn round_trip(stream: &mut TcpStream) -> TestResult<Reply> {
    stream.write_all(KEPT_OPEN)?;
    read_reply(stream)
}

fn fetch(address: SocketAddr, method: &str, path: &str) -> TestResult<Reply> {
    exchange(
        address,
        &format!(
            "{method} {path} HTTP/1.1\r\nHost: test\r\nX-Request-Id: \
             {MARKER}\r\nUser-Agent: {MARKER}\r\nCookie: \
             id={MARKER}\r\nConnection: close\r\n\r\n"
        ),
    )
}

#[test]
fn without_a_database_the_server_does_not_start_or_create_one() -> TestResult {
    let folder = Folder::new()?;
    let finished = run(&folder, &[])?;
    // It gets as far as logging, so stderr is checked alone.
    let stderr = &finished.stderr;
    assert_eq!(finished.code, Some(1), "{stderr}");
    assert!(stderr.contains("there is no database at"), "{stderr}");
    assert!(stderr.contains("create it with init-db"), "{stderr}");
    assert!(!finished.stdout.contains("listening"));
    assert_eq!(folder.contents()?, [""; 0]);
    Ok(())
}

#[test]
fn port_0_is_logged_as_the_port_the_system_chose_and_answers() -> TestResult {
    let folder = Folder::new()?;
    assert_eq!(run(&folder, &["init-db"])?.code, Some(0));
    let (server, address) = start(&folder, &[])?;
    assert_ne!(address.port(), 0);
    assert_eq!(fetch(address, "GET", "/health")?.status, 200);
    let stopped = server.kill()?;
    assert!(stopped.stdout.contains(&format!("address={address} ")));
    Ok(())
}

// The one way through the orderly close that every system can reach: the
// database is open when binding fails.
#[tokio::test]
async fn a_server_that_cannot_listen_closes_its_database_before_it_ends()
-> TestResult {
    let folder = Folder::new()?;
    leave_a_long_journal(&folder).await?;
    let taken = TcpListener::bind(("127.0.0.1", 0))?;
    let address = taken.local_addr()?.to_string();

    let setting = [("GYM_BIND_ADDR", address.as_str())];
    let finished = run_with(&folder, &[], &setting)?;
    let stderr = &finished.stderr;
    assert_eq!(finished.code, Some(1), "{stderr}");
    assert!(stderr.contains(&format!("cannot listen on {address}")));
    assert!(!finished.stdout.contains("listening address="));
    assert_closed_in_order(&folder).await
}

#[test]
fn init_db_creates_the_database_and_never_replaces_it() -> TestResult {
    let folder = Folder::new()?;
    let first = run(&folder, &["init-db"])?;
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    assert!(first.stdout.contains("created the database at"));
    assert_eq!(first.stderr, "");
    assert_eq!(folder.contents()?, ["data", "data/gym.db"]);
    let path = folder.0.join("data").join("gym.db");
    let created = fs::read(&path)?;
    assert!(created.starts_with(b"SQLite format 3\0"));

    let second = run(&folder, &["init-db"])?;
    assert_refused(&second, "already exists and was left unchanged");
    assert!(fs::read(&path)? == created, "the file was changed");
    assert_eq!(folder.contents()?, ["data", "data/gym.db"]);
    Ok(())
}

#[test]
fn an_unknown_argument_shows_the_usage_and_does_nothing() -> TestResult {
    let folder = Folder::new()?;
    for arguments in [
        &[MARKER][..],
        &["--help"],
        &["serve"],
        &["INIT-DB"],
        &["init-db", "--force"],
        &["init-db", "init-db"],
        &[""],
    ] {
        let finished = run(&folder, arguments)?;
        assert_eq!(finished.code, Some(2), "{arguments:?}");
        let stderr = &finished.stderr;
        assert!(stderr.starts_with("usage: gym-booking [init-db]"));
        assert!(!stderr.contains(MARKER), "{stderr}");
        assert_eq!(finished.stdout, "", "{arguments:?}");
        assert_eq!(folder.contents()?, [""; 0], "{arguments:?}");
    }
    Ok(())
}

#[test]
fn an_invalid_setting_is_named_but_its_value_is_not_repeated() -> TestResult {
    let folder = Folder::new()?;
    for (name, value) in [
        ("GYM_ENV", MARKER),
        ("GYM_BIND_ADDR", MARKER),
        ("GYM_LOG_LEVEL", MARKER),
        // Blank is the one unusable path that every system can pass on.
        ("GYM_DATABASE_PATH", "   "),
    ] {
        for arguments in [&[][..], &["init-db"]] {
            let finished = run_with(&folder, arguments, &[(name, value)])?;
            assert_refused(&finished, &format!("{name} is invalid: expected"));
            assert!(!finished.stderr.contains(MARKER), "{}", finished.stderr);
            assert_eq!(folder.contents()?, [""; 0], "{name}");
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_unicode_is_refused_without_repeating_it() -> TestResult {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let folder = Folder::new()?;
    let mut command = gym(&folder, &["init-db"]);
    command.env("GYM_DATABASE_PATH", OsStr::from_bytes(b"marker-7f3a\xff"));
    let finished = Process::spawn(command)?.finish()?;
    assert_refused(&finished, "GYM_DATABASE_PATH is invalid");
    assert!(!finished.stderr.contains(MARKER), "{}", finished.stderr);
    assert_eq!(folder.contents()?, [""; 0]);
    Ok(())
}

#[test]
fn production_does_not_start_without_a_database_path() -> TestResult {
    let folder = Folder::new()?;
    let production = ("GYM_ENV", "production");
    for arguments in [&[][..], &["init-db"]] {
        let finished = run_with(&folder, arguments, &[production])?;
        assert_refused(
            &finished,
            "GYM_DATABASE_PATH must be set in production",
        );
        assert_eq!(folder.contents()?, [""; 0]);
    }
    let settings = [production, ("GYM_DATABASE_PATH", "live.db")];
    let finished = run_with(&folder, &["init-db"], &settings)?;
    assert_eq!(finished.code, Some(0), "{}", finished.stderr);
    assert_eq!(folder.contents()?, ["live.db"]);
    Ok(())
}

#[test]
fn production_ignores_the_env_file_that_development_reads() -> TestResult {
    let folder = Folder::new()?;
    let env_file = folder.0.join(".env");
    let production = ("GYM_ENV", "production");
    let live = ("GYM_DATABASE_PATH", "live.db");

    // Development reads it: its path is used.
    fs::write(&env_file, "GYM_DATABASE_PATH=from-file.db\n")?;
    let development = run(&folder, &["init-db"])?;
    assert_eq!(development.code, Some(0), "{}", development.stderr);
    assert_eq!(folder.contents()?, [".env", "from-file.db"]);

    // Production does not: the path in it does not count as set.
    let unset = run_with(&folder, &["init-db"], &[production])?;
    assert_refused(&unset, "GYM_DATABASE_PATH must be set in production");

    // Nor does it even parse it.
    fs::write(&env_file, format!("not a setting {MARKER}\n"))?;
    let development = run(&folder, &["init-db"])?;
    assert_refused(&development, "the .env file has a line");
    assert!(!development.stderr.contains(MARKER));
    let created = run_with(&folder, &["init-db"], &[production, live])?;
    assert_eq!(created.code, Some(0), "{}", created.stderr);
    assert_eq!(folder.contents()?, [".env", "from-file.db", "live.db"]);

    // A running server: the log level in the file would hide the "listening"
    // line that `start` waits for.
    fs::write(&env_file, "GYM_LOG_LEVEL=error\n")?;
    let (server, address) = start(&folder, &[production, live])?;
    let home = fetch(address, "GET", "/")?;
    assert_eq!(home.status, 200);
    assert_safe_headers(&home, true, NOT_CACHED);
    let stopped = server.kill()?;
    assert!(stopped.stdout.contains("environment=Production"));
    Ok(())
}

#[test]
fn the_server_serves_requests_and_logs_nothing_the_client_wrote() -> TestResult
{
    let folder = Folder::new()?;
    assert_eq!(run(&folder, &["init-db"])?.code, Some(0));
    let (server, address) = start(&folder, &[])?;

    let health = fetch(address, "GET", "/health")?;
    assert_eq!((health.status, health.body.as_str()), (200, "ok"));
    let home = fetch(address, "GET", "/")?;
    assert_eq!(home.status, 200);
    assert!(home.body.contains("Classes and timetables for one gym"));
    let style = fetch(address, "GET", "/static/app.css")?;
    assert_eq!(style.status, 200);
    let head = fetch(address, "HEAD", "/")?;
    assert_eq!((head.status, head.body.as_str()), (200, ""));
    let missing = fetch(
        address,
        "GET",
        "/%0d%0aERROR%20marker-7f3a%3Cscript%3E?q=%0amarker-7f3a",
    )?;
    assert_error_page(&missing, 404, &folder.0);
    let posted = fetch(address, "POST", "/health")?;
    assert_error_page(&posted, 405, &folder.0);
    assert_eq!(posted.header("allow"), "GET,HEAD");

    let replies = [&health, &home, &style, &head, &missing, &posted];
    for reply in replies {
        let cache = if reply.header("content-type").starts_with("text/css") {
            "public, max-age=300"
        } else {
            NOT_CACHED
        };
        assert_safe_headers(reply, false, cache);
        assert!(!reply.body_without_id().contains(MARKER));
    }
    let ids: HashSet<_> =
        replies.iter().map(|reply| reply.request_id()).collect();
    assert_eq!(ids.len(), replies.len());

    // Not HTTP that can be routed: refused before the application sees it,
    // and nothing is sent back.
    let malformed =
        exchange(address, "GET /<marker-7f3a> HTTP/1.1\r\nHost: test\r\n\r\n")?;
    assert_eq!((malformed.status, malformed.body.as_str()), (400, ""));

    let stopped = server.kill()?;
    assert_eq!(stopped.stderr, "");
    let log = stopped.stdout;
    let finished = log.lines().filter(|l| l.contains("request finished"));
    assert_eq!(finished.count(), replies.len(), "{log}");
    for id in ids {
        let lines = log.lines().filter(|line| line.contains(id));
        assert_eq!(lines.count(), 1, "{id} in {log}");
    }
    // Without the request IDs, which are random and could spell these.
    let searched = without_log_ids(&log);
    for written in [MARKER, "script", "%0", "Cookie"] {
        assert!(!searched.contains(written), "{written} in {log}");
    }
    // Refused requests are not failures of the server.
    assert!(!searched.contains("ERROR"), "{log}");
    Ok(())
}

#[test]
fn development_refuses_an_address_that_other_machines_could_reach() -> TestResult
{
    let folder = Folder::new()?;
    for (address, value) in [
        ("0.0.0.0:3000", "0.0.0.0"),
        ("[::]:3000", "[::]"),
        ("203.0.113.7:3000", "203.0.113"),
        ("[2001:db8::1]:3000", "2001:db8"),
    ] {
        // `init-db` first: it never opens a port, so a server without this
        // check would fail here before it could listen to anyone.
        for arguments in [&["init-db"][..], &[]] {
            let setting = [("GYM_BIND_ADDR", address)];
            let finished = run_with(&folder, arguments, &setting)?;
            assert_refused(
                &finished,
                "GYM_BIND_ADDR is invalid: expected a loopback address",
            );
            assert!(!finished.stderr.contains(value), "{}", finished.stderr);
            assert_eq!(folder.contents()?, [""; 0], "{address}");
        }
    }

    // The same from the .env file.
    fs::write(folder.0.join(".env"), "GYM_BIND_ADDR=0.0.0.0:3000\n")?;
    let from_file = run(&folder, &["init-db"])?;
    assert_refused(&from_file, "GYM_BIND_ADDR is invalid");
    assert_eq!(folder.contents()?, [".env"]);

    // Production accepts the address. Nothing listens: only the setting is
    // read.
    let settings = [
        ("GYM_ENV", "production"),
        ("GYM_DATABASE_PATH", "live.db"),
        ("GYM_BIND_ADDR", "0.0.0.0:3000"),
    ];
    let production = run_with(&folder, &["init-db"], &settings)?;
    assert_eq!(production.code, Some(0), "{}", production.stderr);
    Ok(())
}

#[test]
fn init_db_refuses_a_leftover_journal_and_leaves_it_unchanged() -> TestResult {
    const BYTES: &[u8] = b"committed rows that must not be lost";
    for name in ["gym.db-wal", "gym.db-shm", "gym.db-journal"] {
        let folder = Folder::new()?;
        let data = folder.0.join("data");
        fs::create_dir(&data)?;
        fs::write(data.join(name), BYTES)?;

        let finished = run(&folder, &["init-db"])?;
        assert_refused(&finished, "already exists and was left unchanged");
        assert!(finished.stderr.contains(name), "{}", finished.stderr);
        assert_eq!(fs::read(data.join(name))?, BYTES, "{name}");
        assert_eq!(folder.contents()?, [
            "data".to_owned(),
            format!("data/{name}")
        ]);
    }
    Ok(())
}

#[test]
fn at_trace_level_nothing_a_client_sends_reaches_the_log() -> TestResult {
    // In every part of each request, so one search covers them all.
    const HEADERS: &str = "Host: zqzq-host\r\nUser-Agent: zqzq-agent\r\nReferer: \
                           http://zqzq-referer/\r\nOrigin: http://zqzq-origin\r\n\
                           Cookie: zqzq-cookie=zqzq-session\r\nAuthorization: \
                           Bearer zqzq-token\r\nContent-Type: zqzq/type\r\n\
                           X-Zqzq-Name: zqzq-value\r\nX-Request-Id: \
                           zqzq-request-id\r\nConnection: close\r\n";
    let folder = Folder::new()?;
    assert_eq!(run(&folder, &["init-db"])?.code, Some(0));
    let (server, address) = start(&folder, &[("GYM_LOG_LEVEL", "trace")])?;

    let body = "zqzq-field=zqzq-body";
    let mut replies = Vec::new();
    for (method, path, status) in [
        ("GET", "/?zqzq-name=zqzq-query", 200),
        ("GET", "/health?zqzq=zqzq", 200),
        ("GET", "/static/app.css?zqzq=zqzq", 200),
        ("GET", "/zqzq-path", 404),
        ("GET", "/%7A%71%7A%71-encoded", 404),
        ("POST", "/", 405),
        ("POST", "/zqzq-path?zqzq=zqzq", 404),
        ("ZQZQMETHOD", "/health", 405),
    ] {
        let sent = format!(
            "{method} {path} HTTP/1.1\r\n{HEADERS}Content-Length: \
             {}\r\n\r\n{body}",
            body.len()
        );
        let reply = exchange(address, &sent)?;
        assert_eq!(reply.status, status, "{method} {path}");
        replies.push(reply);
    }
    // Refused on the declared length, so no body follows.
    let oversized = format!(
        "POST /zqzq-path HTTP/1.1\r\n{HEADERS}Content-Length: 70000\r\n\r\n"
    );
    replies.push(exchange(address, &oversized)?);
    assert_eq!(replies.last().map(|reply| reply.status), Some(413));
    // Refused before the application sees it.
    let malformed = format!("GET /<zqzq> HTTP/1.1\r\n{HEADERS}\r\n");
    assert_eq!(exchange(address, &malformed)?.status, 400);

    let stopped = server.kill()?;
    let log = format!("{}{}", stopped.stdout, stopped.stderr);
    // The level really is on: a query is logged inside its request.
    assert!(
        log.lines().any(|line| line.contains("DEBUG request{")
            && line.contains("sqlx::query")),
        "{log}"
    );
    let finished = log.lines().filter(|l| l.contains("request finished"));
    assert_eq!(finished.count(), replies.len(), "{log}");
    let searched = without_log_ids(&log).to_lowercase();
    for sent in ["zqzq", "%7a%71"] {
        assert!(!searched.contains(sent), "{sent} in {log}");
    }
    for reply in &replies {
        let answer = reply.body_without_id().to_lowercase();
        assert!(!answer.contains("zqzq"), "{answer}");
    }
    Ok(())
}

#[test]
fn the_server_holds_512_connections_and_serves_the_next_when_one_closes()
-> TestResult {
    let folder = Folder::new()?;
    assert_eq!(run(&folder, &["init-db"])?.code, Some(0));
    let (server, address) = start(&folder, &[])?;

    // Each one is answered, so it is accepted, and then left open and idle.
    let mut held = Vec::with_capacity(CONNECTION_LIMIT);
    for number in 1..=CONNECTION_LIMIT {
        let mut stream = TcpStream::connect(address)?;
        stream.set_read_timeout(Some(GIVE_UP))?;
        let reply = round_trip(&mut stream)
            .map_err(|error| format!("connection {number}: {error}"))?;
        assert_eq!(reply.status, 200);
        held.push(stream);
    }

    // The system takes the connection; the server must not.
    let mut extra = TcpStream::connect(address)?;
    extra.write_all(KEPT_OPEN)?;
    let (sender, answer) = mpsc::channel();
    // Ends when the server answers or, at the latest, is killed.
    thread::spawn(move || {
        let status = read_reply(&mut extra).map(|reply| reply.status);
        let _ = sender.send(status.map_err(|error| error.to_string()));
    });
    // The server is at work all the while.
    for stream in held.iter_mut().step_by(64) {
        assert_eq!(round_trip(stream)?.status, 200);
    }
    // This wait only decides how surely a missing limit is noticed. It cannot
    // make a server that has the limit fail.
    let early = answer.recv_timeout(Duration::from_secs(1));
    assert_eq!(early, Err(RecvTimeoutError::Timeout), "one too many");

    drop(held.pop());
    assert_eq!(answer.recv_timeout(GIVE_UP)?, Ok(200));

    // The server first, so that it is the side that closes and the ports used
    // here are free again at once.
    server.kill()?;
    drop(held);
    Ok(())
}

/// Sends a signal with the system's own `kill`, so no crate is needed.
#[cfg(unix)]
fn signal(server: &Process, signal: &str) -> TestResult {
    let sent = std::process::Command::new("kill")
        .args([signal, &server.id().to_string()])
        .status()?;
    assert!(sent.success(), "kill failed");
    Ok(())
}

/// Ctrl+C cannot be sent to another process on Windows without unsafe code,
/// so a signal to the real program is only tested on Unix.
#[cfg(unix)]
#[tokio::test]
async fn a_stop_signal_ends_the_server_cleanly_with_status_0() -> TestResult {
    for name in ["-TERM", "-INT"] {
        let folder = Folder::new()?;
        leave_a_long_journal(&folder).await?;
        let (server, address) = start(&folder, &[])?;

        // A connection that stays open afterwards must not delay the stop.
        let mut idle = TcpStream::connect(address)?;
        idle.set_read_timeout(Some(GIVE_UP))?;
        assert_eq!(round_trip(&mut idle)?.status, 200);

        signal(&server, name)?;
        let stopped = server.finish()?;
        let log = &stopped.stdout;
        assert_eq!(stopped.code, Some(0), "{name}: {log}{}", stopped.stderr);
        assert!(log.contains("shutting down"), "{name}: {log}");
        assert!(log.contains("stopped"), "{name}: {log}");
        // Within the limit, not because of it.
        assert!(!log.contains("stopped before"), "{name}: {log}");
        assert_eq!(stopped.stderr, "");
        assert!(
            TcpListener::bind(address).is_ok(),
            "the port is still taken"
        );
        assert_closed_in_order(&folder).await?;
    }
    Ok(())
}

/// Takes the 10 seconds of the drain limit. Its name puts it among the first
/// tests to start, so it runs beside the others.
#[cfg(unix)]
#[tokio::test]
async fn a_client_still_sending_its_headers_does_not_hold_up_a_stop()
-> TestResult {
    // Drain, cancel and close, as `docs/ARCHITECTURE.md` section 3 has them.
    const BOUND: Duration = Duration::from_secs(10 + 2 + 5);

    let folder = Folder::new()?;
    leave_a_long_journal(&folder).await?;
    let (server, address) = start(&folder, &[])?;

    let mut slow = TcpStream::connect(address)?;
    slow.set_read_timeout(Some(GIVE_UP))?;
    slow.write_all(b"GET /health HTTP/1.1\r\nHo")?;
    // Connections are accepted in order, so an answer to a later one shows
    // that the server has the first one too.
    assert_eq!(fetch(address, "GET", "/health")?.status, 200);

    let asked = std::time::Instant::now();
    signal(&server, "-TERM")?;
    let stopped = server.finish()?;
    let waited = asked.elapsed();
    let log = &stopped.stdout;
    assert_eq!(stopped.code, Some(0), "{log}{}", stopped.stderr);
    assert!(waited < BOUND, "waited {waited:?}");
    // The request really was in the way until the drain limit.
    assert!(log.contains("stopped before every request"), "{log}");
    assert!(!log.contains("database had closed"), "{log}");
    assert_eq!(stopped.stderr, "");
    // The server hung up without an answer.
    let mut answer = Vec::new();
    let _ = slow.read_to_end(&mut answer);
    assert_eq!(answer, b"");
    assert_closed_in_order(&folder).await
}

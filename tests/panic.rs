//! A panic in a handler, with the logging and the panic hook of the real
//! server.
//!
//! `logging::init` changes the whole process and writes to its stdout. So this
//! file starts itself again as a child, and reads what the child wrote.

mod common;

use {
    axum::{Router, routing::get as on_get},
    common::{
        NOT_CACHED,
        Process,
        TestApp,
        TestResult,
        assert_error_page,
        assert_safe_headers,
        get,
    },
    gym_booking::{infrastructure::logging, web},
    std::{env, process::Command},
    tracing::Level,
};

const IN_CHILD: &str = "GYM_TEST_PANIC_CHILD";
/// What the handler panics with: a secret, then an attempt at a new log line. A
/// panic message can hold what a user sent, so neither may be shown anywhere.
const SECRET: &str = "marker-7f3a";
const FORGED: &str = "FORGED log line";
const ID_PREFIX: &str = "request-id-was=";

#[allow(clippy::panic)]
async fn panics() -> &'static str {
    let (secret, forged) = (SECRET, FORGED);
    panic!("{secret}\r\n{forged}")
}

/// Does nothing in a normal run. In the child it serves a request that panics,
/// checks what the client got and prints the request ID. With the hook of the
/// server installed, a failed assertion here shows only its file and line.
#[tokio::test]
async fn child_serves_a_panicking_request() -> TestResult {
    if env::var_os(IN_CHILD).is_none() {
        return Ok(());
    }
    // The strictest level: the request ID must be on the line even so.
    logging::init(Level::ERROR)?;
    let test = TestApp::new("development").await?;
    let app = web::with_middleware(
        Router::new()
            .route("/panic", on_get(panics))
            .route("/fine", on_get(async || "fine")),
        test.state.clone(),
    );

    let failed = get(&app, "/panic").await?;
    assert_error_page(&failed, 500, &test.folder.0);
    assert_safe_headers(&failed, false, NOT_CACHED);
    let mut headers = failed.headers.clone();
    headers.remove("x-request-id");
    let sent = format!("{headers:?}{}", failed.body_without_id());
    assert!(!sent.contains(SECRET), "{sent}");
    assert!(!sent.contains(FORGED), "{sent}");
    assert!(failed.body.contains("Something went wrong"));

    // The server carries on, and the panic did not keep a place.
    assert_eq!(get(&app, "/fine").await?.body, "fine");
    let mut places = Vec::new();
    while let Some(place) = test.state.try_request_slot() {
        places.push(place);
    }
    assert_eq!(places.len(), 256);
    drop(places);

    println!("{ID_PREFIX}{}", failed.request_id());
    test.close().await;
    Ok(())
}

#[test]
fn a_panic_shows_a_safe_page_and_is_logged_with_its_request_id() -> TestResult {
    let mut command = Command::new(env::current_exe()?);
    command
        .args(["--exact", "child_serves_a_panicking_request", "--nocapture"])
        .env(IN_CHILD, "1");
    let child = Process::spawn(command)?.finish()?;
    let (stdout, stderr) = (&child.stdout, &child.stderr);
    assert_eq!(child.code, Some(0), "stdout: {stdout}\nstderr: {stderr}");

    // Printed only when the child really ran and its own checks passed.
    let id = stdout
        .split_once(ID_PREFIX)
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .ok_or_else(|| format!("the child did not run: {stdout}"))?;

    let logged: Vec<_> = stdout
        .lines()
        .filter(|line| line.contains("location="))
        .collect();
    assert_eq!(logged.len(), 1, "{stdout}");
    let line = logged[0];
    for expected in ["ERROR", id, "panic", "location=", "panic.rs:"] {
        assert!(line.contains(expected), "{expected} not in {line}");
    }
    // The ID is random, so it is taken out before anything is searched for.
    let stdout_without_id = stdout.replace(id, "ID");
    for output in [&stdout_without_id, stderr] {
        let lower = output.to_lowercase();
        for part in [SECRET, FORGED] {
            assert!(!lower.contains(&part.to_lowercase()), "{output}");
        }
    }
    // Logged once, and not also by the standard message on stderr.
    let errors = stdout_without_id
        .lines()
        .filter(|line| line.contains("ERROR"));
    assert_eq!(errors.count(), 1, "{stdout}");
    assert!(!stderr.contains("panicked at"), "{stderr}");
    Ok(())
}

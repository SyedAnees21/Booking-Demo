//! The whole application, as `web::router` assembles it, on a real database.

mod common;

use {
    axum::{Router, http::Method},
    common::{
        Logs,
        NOT_CACHED,
        Reply,
        TestApp,
        TestResult,
        assert_error_page,
        assert_no_internals,
        assert_safe_headers,
        check_page,
        get,
        internal_in,
        request,
        send,
        without_log_ids,
    },
    gym_booking::web,
    std::collections::{BTreeSet, HashSet},
    tracing::Level,
};

struct Route {
    path: &'static str,
    content_type: &'static str,
    cache: &'static str,
    /// Text that shows the right handler answered.
    holds: &'static str,
}

/// Every route of the application. A new route gets a row here, and
/// `the_table_lists_every_route` fails until it has one. All are public and
/// only readable; once there is sign-in, who may use a route belongs here too.
const ROUTES: [Route; 3] = [
    Route {
        path: "/",
        content_type: "text/html; charset=utf-8",
        cache: NOT_CACHED,
        holds: "Classes and timetables for one gym",
    },
    Route {
        path: "/health",
        content_type: "text/plain; charset=utf-8",
        cache: NOT_CACHED,
        holds: "ok",
    },
    Route {
        path: "/static/app.css",
        content_type: "text/css; charset=utf-8",
        cache: "public, max-age=300",
        holds: "--color-accent",
    },
];

/// Addresses where there is nothing. None of them may be answered differently.
const MISSING: [&str; 30] = [
    "/missing",
    // Near misses of real routes.
    "/health/",
    "/HEALTH",
    "//",
    "//health",
    "/static",
    "/static/",
    "/static//app.css",
    "/static/app.css/",
    "/static/app.CSS",
    // Climbing out of the static folder, which does not exist on disk.
    "/static/../Cargo.toml",
    "/static/%2e%2e/Cargo.toml",
    "/static/%2e%2e%2f%2e%2e%2fCargo.toml",
    "/static/..%2f..%2fsrc%2fmain.rs",
    "/static/..%5c..%5cCargo.toml",
    "/static/app.css/../../Cargo.toml",
    "/static/app.css%00",
    "/../data/gym.db",
    "/%2e%2e/%2e%2e/etc/passwd",
    "/C:/Windows/win.ini",
    // Markup.
    "/%3Cscript%3Ealert(1)%3C/script%3E",
    "/%22%3E%3Cimg%20src=x%20onerror=alert(1)%3E",
    "/static/%3C/style%3E",
    "/{{7*7}}",
    // Line breaks, to add a header or a log line.
    "/%0d%0aSet-Cookie:%20marker=1",
    "/health%0a",
    "/static/app.css%0d%0a%0d%0a%3Chtml%3E",
    "/%0aERROR%20forged%20log%20line",
    // Bytes that are not UTF-8, and a long address.
    "/%ff%fe%c0%af",
    "/health%2f",
];

async fn app() -> TestResult<(TestApp, Router)> {
    let test = TestApp::new("development").await?;
    let app = web::router(test.state.clone());
    Ok((test, app))
}

/// Every method a route does not offer, including one the client made up.
fn refused_methods() -> TestResult<[Method; 8]> {
    Ok([
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
        Method::TRACE,
        Method::CONNECT,
        Method::from_bytes(b"MARKER")?,
    ])
}

/// The paths that the router has registered. Axum has no way to list them
/// other than its `Debug` output; if that changes, the test fails.
fn registered_paths(app: &Router) -> TestResult<BTreeSet<String>> {
    let debug = format!("{app:?}");
    let routes = debug
        .split_once("fallback_router")
        .ok_or("the Debug output of Router has changed")?
        .0;
    let paths = routes
        .split_once("paths: {")
        .and_then(|(_, rest)| rest.split_once("} }"))
        .ok_or("the Debug output of Router has changed")?
        .0;
    Ok(paths
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect())
}

#[tokio::test]
async fn the_table_lists_every_route() -> TestResult {
    let (test, app) = app().await?;
    let listed: BTreeSet<_> =
        ROUTES.iter().map(|route| route.path.to_owned()).collect();
    assert_eq!(registered_paths(&app)?, listed);
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn every_route_answers_get_and_head_with_the_security_headers()
-> TestResult {
    for environment in ["development", "production"] {
        let production = environment == "production";
        let test = TestApp::new(environment).await?;
        let app = web::router(test.state.clone());
        for route in &ROUTES {
            let got = get(&app, route.path).await?;
            assert_eq!(got.status, 200, "{}", route.path);
            assert_safe_headers(&got, production, route.cache);
            assert_eq!(got.header("content-type"), route.content_type);
            assert!(got.body.contains(route.holds), "{}", route.path);
            assert_no_internals(&got, &test.folder.0);

            let head = send(&app, request(Method::HEAD, route.path)?).await?;
            assert_eq!(head.status, 200, "{}", route.path);
            assert_safe_headers(&head, production, route.cache);
            assert_eq!(head.header("content-type"), route.content_type);
            assert_eq!(
                head.header("content-length"),
                got.body.len().to_string(),
                "{}",
                route.path
            );
            assert_eq!(head.body, "", "{}", route.path);
        }
        test.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn every_route_refuses_other_methods_and_says_which_it_allows()
-> TestResult {
    let (test, app) = app().await?;
    let mut pages = HashSet::new();
    for route in &ROUTES {
        for method in refused_methods()? {
            let refused =
                send(&app, request(method.clone(), route.path)?).await?;
            assert_error_page(&refused, 405, &test.folder.0);
            assert_safe_headers(&refused, false, NOT_CACHED);
            assert_eq!(
                refused.header("allow"),
                "GET,HEAD",
                "{method} {}",
                route.path
            );
            pages.insert(refused.body_without_id());
        }
    }
    // Neither the address nor the method shows on the page.
    assert_eq!(pages.len(), 1);
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn an_unknown_address_gets_one_safe_404_page_whatever_it_holds()
-> TestResult {
    let (test, app) = app().await?;
    let long = format!("/{}", "a".repeat(8 * 1024));
    let paths = MISSING.iter().copied().chain([long.as_str()]);
    let mut pages = HashSet::new();
    for path in paths {
        for method in [Method::GET, Method::POST] {
            let missing = send(&app, request(method, path)?).await?;
            assert_error_page(&missing, 404, &test.folder.0);
            assert_safe_headers(&missing, false, NOT_CACHED);
            assert!(!missing.headers.contains_key("allow"), "{path}");
            pages.insert(missing.body_without_id());
        }
        let head = send(&app, request(Method::HEAD, path)?).await?;
        assert_eq!(head.status, 404, "{path}");
        assert_safe_headers(&head, false, NOT_CACHED);
        assert_eq!(head.body, "", "{path}");
    }
    // Nothing from the address is on the page, and no file was read.
    assert_eq!(pages.len(), 1, "{pages:?}");
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn a_query_string_changes_nothing_in_the_answer() -> TestResult {
    let (test, app) = app().await?;
    for route in &ROUTES {
        let plain = get(&app, route.path).await?;
        let path = format!(
            "{}?q=%3Cscript%3Emarker%3C/script%3E&x=%0d%0a..%2f..",
            route.path
        );
        let queried = get(&app, &path).await?;
        assert_eq!(queried.status, 200, "{path}");
        assert_safe_headers(&queried, false, route.cache);
        assert_eq!(queried.body, plain.body, "{path}");
    }
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn each_response_has_a_new_request_id_that_the_client_cannot_choose()
-> TestResult {
    const CHOSEN: &str = "marker-chosen-by-them";
    assert_eq!(CHOSEN.len(), 21, "it must look like a real ID");

    let (test, app) = app().await?;
    let mut ids = HashSet::new();
    let paths = ROUTES.iter().map(|route| route.path).chain(["/missing"]);
    for path in paths {
        for method in [Method::GET, Method::HEAD, Method::POST] {
            // Twice, so that the same request gets two IDs.
            for _ in 0..2 {
                let mut sent = request(method.clone(), path)?;
                for name in ["x-request-id", "request-id", "traceparent"] {
                    sent.headers_mut().append(name, CHOSEN.parse()?);
                }
                let reply = send(&app, sent).await?;
                assert_eq!(
                    reply.headers.get_all("x-request-id").iter().count(),
                    1
                );
                assert_ne!(reply.request_id(), CHOSEN);
                assert!(!reply.body.contains(CHOSEN), "{method} {path}");
                assert!(
                    ids.insert(reply.request_id().to_owned()),
                    "{method} {path} got an ID again"
                );
            }
        }
    }
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn a_hostile_request_adds_no_header_and_no_log_line() -> TestResult {
    let (test, app) = app().await?;
    let logs = Logs::default();
    let guard = logs.capture(Level::INFO);
    let mut ids = Vec::new();
    for path in [
        "/%0d%0aSet-Cookie:%20marker=1",
        "/%0aERROR%20marker%20forged",
        "/marker%0d%0a?marker=%0d%0aERROR",
        "/%3Cscript%3Emarker%3C/script%3E",
    ] {
        let reply = get(&app, path).await?;
        assert_eq!(reply.status, 404, "{path}");
        assert!(!reply.headers.contains_key("set-cookie"), "{path}");
        // The request ID is random, so it is not part of the search.
        let mut headers = reply.headers.clone();
        headers.remove("x-request-id");
        assert!(!format!("{headers:?}").contains("marker"), "{path}");
        ids.push(reply.request_id().to_owned());
    }
    drop(guard);

    let logs = logs.text();
    let lines: Vec<_> = logs.lines().collect();
    assert_eq!(lines.len(), ids.len(), "{logs}");
    for (line, id) in lines.iter().zip(&ids) {
        assert!(line.contains(id.as_str()), "{line}");
        assert!(line.contains("route=\"none\" status=404"), "{line}");
    }
    let searched = without_log_ids(&logs);
    for written in ["marker", "Set-Cookie", "forged", "script", "%0"] {
        assert!(!searched.contains(written), "{written} in {logs}");
    }
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn a_failed_health_check_is_as_safe_as_any_other_response() -> TestResult
{
    let (test, app) = app().await?;
    test.database.close().await;
    let failed = get(&app, "/health").await?;
    assert_eq!(failed.status, 503);
    assert_eq!(failed.body, "unavailable");
    assert_safe_headers(&failed, false, NOT_CACHED);
    // The pages that need no database still work.
    assert_eq!(get(&app, "/").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn a_request_id_that_spells_a_forbidden_word_is_not_a_leak() -> TestResult
{
    // As unlucky as a random ID can be, in the alphabet and length of one.
    const UNLUCKY: &str = "sqlx-panic-axum-cargo";
    assert_eq!(UNLUCKY.len(), 21);

    let (test, app) = app().await?;
    let mut page = get(&app, "/missing").await?;
    page.body = page.body.replace(page.request_id(), UNLUCKY);
    page.headers.insert("x-request-id", UNLUCKY.parse()?);
    assert!(page.body.contains(UNLUCKY));

    assert_eq!(internal_in(&page, &test.folder.0), None);
    assert_error_page(&page, 404, &test.folder.0);
    // The same words anywhere else on the page are still found.
    let safe = page.body.clone();
    for word in ["sqlx", "panic", "axum", "cargo"] {
        page.body = format!("{safe}<p>{word}</p>");
        assert_eq!(internal_in(&page, &test.folder.0).as_deref(), Some(word));
    }

    let log = format!("INFO request{{id=\"{UNLUCKY}\"}}: request finished");
    assert!(!without_log_ids(&log).contains("sqlx"));
    for kept in ["ERROR sqlx", "request{id=\"sqlx\"}: x"] {
        assert_eq!(without_log_ids(kept), kept);
    }
    test.close().await;
    Ok(())
}

/// The addresses that a page loads its stylesheets from.
fn stylesheets(page: &str) -> Vec<String> {
    page.split("<link rel=\"stylesheet\" href=\"")
        .skip(1)
        .filter_map(|rest| rest.split_once('"'))
        .map(|(href, _)| href.to_owned())
        .collect()
}

#[tokio::test]
async fn the_pages_work_under_their_own_content_security_policy() -> TestResult
{
    let (test, app) = app().await?;
    let pages: [Reply; 3] = [
        get(&app, "/").await?,
        get(&app, "/missing").await?,
        send(&app, request(Method::POST, "/")?).await?,
    ];
    for page in &pages {
        assert_eq!(check_page(&page.body), Ok(()), "{}", page.body);
        // The one thing a page loads is served, and as a stylesheet, which
        // `nosniff` requires.
        let linked = stylesheets(&page.body);
        assert_eq!(linked, ["/static/app.css"], "{}", page.body);
        for href in linked {
            let style = get(&app, &href).await?;
            assert_eq!(style.status, 200);
            assert_eq!(style.header("content-type"), "text/css; charset=utf-8");
            // The policy blocks every font and image, and nothing may come
            // from another site.
            for loads in ["url(", "@import", "@font-face", "http:", "https:"] {
                assert!(!style.body.contains(loads), "{loads}");
            }
        }
    }
    test.close().await;
    Ok(())
}

#[test]
fn the_page_check_refuses_what_the_policy_would_block() {
    for bad in [
        "<script src=\"/app.js\"></script>",
        "<p><SCRIPT>alert(1)</SCRIPT></p>",
        "<style>p { color: red }</style>",
        "<p style=\"color: red\">text</p>",
        "<button onclick=\"go()\">go</button>",
        "<body onload=go()>",
        "<a href=\"javascript:go()\">go</a>",
        "<a href=\"https://example.test/\">out</a>",
        "<a href='//example.test/'>out</a>",
        "<a href=\"/\\example.test\">out</a>",
        "<link rel=\"stylesheet\" href=\"http://example.test/a.css\">",
        "<form action=\"https://example.test/\" method=\"post\">",
        "<img src=\"/logo.png\" alt=\"logo\">",
        "<iframe src=\"/\"></iframe>",
        "<meta http-equiv=\"refresh\" content=\"0\">",
        "<base href=\"/\">",
    ] {
        assert!(check_page(bad).is_err(), "accepted {bad}");
    }
    let good = "<!doctype html><a class=\"x\" href=\"#main\">skip</a><form \
                method=\"post\" action=\"/login\"></form><meta \
                charset=\"utf-8\"><br/>";
    assert_eq!(check_page(good), Ok(()));
}

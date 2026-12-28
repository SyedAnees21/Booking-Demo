//! HTTP integration tests: requests through the public router and a real SQLite file.

mod app;
mod common;

use std::error::Error;

use app::{TestApp, test_app, text};
use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use common::TestResult;
use tower::ServiceExt;

async fn get(app: &TestApp, path: &str) -> Result<Response, Box<dyn Error>> {
    let request = Request::get(path).body(Body::empty())?;
    Ok(app.router.clone().oneshot(request).await?)
}

fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response.headers().get(name)?.to_str().ok()
}

#[tokio::test]
async fn health_checks_pass_when_the_database_is_readable() -> TestResult {
    let app = test_app("http_health_ok", |_| ()).await?;
    for path in ["/health/live", "/health/ready"] {
        let response = get(&app, path).await?;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(text(response).await?, "ok");
    }
    Ok(())
}

#[tokio::test]
async fn losing_the_database_affects_readiness_but_not_liveness() -> TestResult {
    let app = test_app("http_health_down", |_| ()).await?;
    app.database.close().await;

    assert_eq!(get(&app, "/health/live").await?.status(), StatusCode::OK);
    let ready = get(&app, "/health/ready").await?;
    assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = text(ready).await?.to_lowercase();
    for detail in ["pool", "sqlite", "database", "gym.db"] {
        assert!(!page.contains(detail), "{detail} in {page}");
    }
    Ok(())
}

#[tokio::test]
async fn every_response_has_security_headers() -> TestResult {
    let app = test_app("http_security_headers", |_| ()).await?;
    for path in ["/", "/static/css/app.css", "/health/live", "/missing"] {
        let response = get(&app, path).await?;
        let csp = header(&response, "content-security-policy").unwrap_or_default();
        for directive in [
            "default-src 'none'",
            "script-src 'self'",
            "object-src 'none'",
            "base-uri 'none'",
            "frame-ancestors 'none'",
        ] {
            assert!(csp.contains(directive), "{path}: {csp}");
        }
        assert!(!csp.contains("unsafe"), "{path}: {csp}");
        assert_eq!(header(&response, "x-content-type-options"), Some("nosniff"));
        assert_eq!(header(&response, "x-frame-options"), Some("DENY"));
        assert_eq!(header(&response, "referrer-policy"), Some("same-origin"));
        assert!(header(&response, "permissions-policy").is_some());
        assert_eq!(header(&response, "strict-transport-security"), None);
    }
    Ok(())
}

#[tokio::test]
async fn hsts_is_sent_only_when_enabled() -> TestResult {
    let app = test_app("http_hsts", |config| config.hsts_enabled = true).await?;
    let response = get(&app, "/").await?;
    assert_eq!(
        header(&response, "strict-transport-security"),
        Some("max-age=31536000")
    );
    Ok(())
}

#[tokio::test]
async fn pages_are_html_and_not_cached() -> TestResult {
    let app = test_app("http_home", |_| ()).await?;
    let response = get(&app, "/").await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header(&response, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(header(&response, "cache-control"), Some("no-store"));
    let page = text(response).await?;
    assert!(page.contains("<h1>Gym class booking</h1>"));
    // The content security policy would block these.
    assert!(!page.contains("<style") && !page.contains("<script>") && !page.contains("style="));
    Ok(())
}

#[tokio::test]
async fn assets_are_typed_and_revalidated() -> TestResult {
    let app = test_app("http_assets", |_| ()).await?;
    let response = get(&app, "/static/css/app.css").await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some("text/css"));
    assert_eq!(header(&response, "cache-control"), Some("no-cache"));

    let modified = header(&response, "last-modified").ok_or("no last-modified")?;
    let request = Request::get("/static/css/app.css")
        .header(header::IF_MODIFIED_SINCE, modified)
        .body(Body::empty())?;
    let unchanged = app.router.clone().oneshot(request).await?;
    assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
    Ok(())
}

#[tokio::test]
async fn files_outside_the_asset_directory_are_not_served() -> TestResult {
    let app = test_app("http_traversal", |_| ()).await?;
    for path in [
        "/static/../Cargo.toml",
        "/static/%2e%2e/Cargo.toml",
        "/static/..%2fCargo.toml",
        "/static/..%5cCargo.toml",
        "/static/css/..%2f..%2fCargo.toml",
        "/static//etc/passwd",
        "/static/C:%5cWindows%5cwin.ini",
        "/static/css",
        "/static/",
    ] {
        let response = get(&app, path).await?;
        assert!(response.status().is_client_error(), "{path}");
        assert!(!text(response).await?.contains("[package]"), "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn errors_share_one_page_with_a_matching_reference() -> TestResult {
    let app = test_app("http_errors", |_| ()).await?;
    let wrong_method = Request::post("/").body(Body::empty())?;
    let responses = [
        (get(&app, "/missing").await?, StatusCode::NOT_FOUND),
        (get(&app, "/static/missing").await?, StatusCode::NOT_FOUND),
        (
            app.router.clone().oneshot(wrong_method).await?,
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ];
    for (response, expected) in responses {
        assert_eq!(response.status(), expected);
        assert_eq!(
            header(&response, "content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(header(&response, "cache-control"), Some("no-store"));
        if expected == StatusCode::METHOD_NOT_ALLOWED {
            assert_eq!(header(&response, "allow"), Some("GET,HEAD"));
        }
        let id = header(&response, "x-request-id")
            .ok_or("no request ID")?
            .to_owned();
        assert!(text(response).await?.contains(&id));
    }
    Ok(())
}

#[tokio::test]
async fn request_ids_are_never_taken_from_the_client() -> TestResult {
    let app = test_app("http_request_id", |_| ()).await?;
    let mut seen = Vec::new();
    for _ in 0..2 {
        let request = Request::get("/")
            .header("x-request-id", "client-chosen")
            .body(Body::empty())?;
        let response = app.router.clone().oneshot(request).await?;
        seen.push(
            header(&response, "x-request-id")
                .ok_or("no request ID")?
                .to_owned(),
        );
    }
    assert_ne!(seen[0], seen[1]);
    assert!(seen.iter().all(|id| id.len() == 12), "{seen:?}");
    Ok(())
}

#[tokio::test]
async fn metrics_are_hidden_unless_enabled() -> TestResult {
    let app = test_app("http_metrics_off", |_| ()).await?;
    assert_eq!(get(&app, "/metrics").await?.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn metrics_labels_cannot_be_multiplied_by_clients() -> TestResult {
    let app = test_app("http_metrics_on", |config| config.metrics_enabled = true).await?;
    for path in ["/", "/static/css/app.css", "/made-up-1", "/made-up-2"] {
        get(&app, path).await?;
    }
    for method in ["INVENTED", "MADEUP"] {
        let request = Request::builder()
            .method(Method::from_bytes(method.as_bytes())?)
            .uri("/made-up-3")
            .body(Body::empty())?;
        app.router.clone().oneshot(request).await?;
    }

    let response = get(&app, "/metrics").await?;
    assert_eq!(response.status(), StatusCode::OK);
    let metrics = text(response).await?;
    for line in [
        r#"http_requests_total{method="GET",route="/",status="200"} 1"#,
        r#"http_requests_total{method="GET",route="/static/{*path}",status="200"} 1"#,
        r#"http_requests_total{method="GET",route="unmatched",status="404"} 2"#,
        r#"http_requests_total{method="OTHER",route="unmatched",status="404"} 2"#,
    ] {
        assert!(metrics.contains(line), "{line} missing in\n{metrics}");
    }
    assert!(!metrics.contains("made-up"), "{metrics}");
    Ok(())
}

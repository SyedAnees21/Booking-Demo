//! Correlates everything that happens while one request is handled.

use std::{sync::Arc, time::Instant};

use axum::{
    extract::{MatchedPath, Request, State},
    http::{HeaderName, HeaderValue, Method},
    middleware::Next,
    response::Response,
};
use nanoid::nanoid;
use tracing::{field::Empty, instrument};

use crate::{infrastructure::telemetry::metrics::Metrics, record, web::assets};

const ID_LENGTH: usize = 12;
const ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// Identifies one request in logs and error reports. Generated here, never taken
/// from the client, and not stored. It is not a secret and grants nothing.
#[derive(Debug, Clone)]
pub(crate) struct RequestId(Arc<str>);

impl RequestId {
    fn generate() -> Self {
        Self(nanoid!(ID_LENGTH).into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Opens the request's span, which every log line below inherits, and records its
/// outcome. Logs the route pattern rather than the path or query, which may hold
/// tokens or personal data. Headers and bodies are never logged.
#[instrument(
    name = "http.request",
    skip_all,
    fields(
        request.id = Empty,
        http.method = Empty,
        http.route = Empty,
        http.status = Empty,
    )
)]
pub(crate) async fn trace(
    State(metrics): State<Metrics>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let id = RequestId::generate();
    let method = method_label(request.method());
    let matched = request.extensions().get::<MatchedPath>().cloned();
    let route = match &matched {
        Some(path) => path.as_str(),
        None if is_asset(request.uri().path()) => "/static/{*path}",
        None => "unmatched",
    };
    record!("request.id", id.as_str());
    record!("http.method", method);
    record!("http.route", route);

    request.extensions_mut().insert(id.clone());
    let mut response = next.run(request).await;

    let status = response.status().as_u16();
    let elapsed = started.elapsed();
    record!("http.status", status);
    metrics.record_request(method, route, status, elapsed);
    tracing::info!(
        duration_ms = elapsed.as_secs_f64() * 1000.0,
        "request completed"
    );

    if let Ok(value) = HeaderValue::from_str(id.as_str()) {
        response.headers_mut().insert(ID_HEADER, value);
    }
    response
}

/// Clients can invent methods, so unknown ones share a single label.
fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::OPTIONS => "OPTIONS",
        _ => "OTHER",
    }
}

/// Axum gives nested services such as the asset directory no matched path.
fn is_asset(path: &str) -> bool {
    path.strip_prefix(assets::PREFIX)
        .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn request_ids_are_short_distinct_and_valid_in_a_header() {
        let ids: HashSet<String> = (0..1000)
            .map(|_| RequestId::generate().as_str().to_owned())
            .collect();
        assert_eq!(ids.len(), 1000);
        assert!(ids.iter().all(|id| {
            id.len() == ID_LENGTH
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        }));
    }

    #[test]
    fn unknown_methods_share_one_label() -> Result<(), axum::http::method::InvalidMethod> {
        assert_eq!(method_label(&Method::POST), "POST");
        assert_eq!(method_label(&Method::from_bytes(b"INVENTED")?), "OTHER");
        Ok(())
    }

    #[test]
    fn only_paths_below_the_asset_directory_are_assets() {
        assert!(is_asset("/static/css/app.css"));
        assert!(!is_asset("/statics"));
    }
}

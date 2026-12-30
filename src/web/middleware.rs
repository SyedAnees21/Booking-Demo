//! What happens to every request before and after its handler.

use {
    crate::{
        config::Environment,
        error::{AppError, AppResult},
        state::AppState,
    },
    axum::{
        extract::{MatchedPath, Request, State},
        http::{
            HeaderName,
            HeaderValue,
            Method,
            header::{
                CACHE_CONTROL,
                CONTENT_SECURITY_POLICY,
                REFERRER_POLICY,
                STRICT_TRANSPORT_SECURITY,
                X_CONTENT_TYPE_OPTIONS,
                X_FRAME_OPTIONS,
            },
        },
        middleware::Next,
        response::Response,
    },
    nanoid::nanoid,
    std::{sync::Arc, time::Instant},
    tracing::{Instrument, Value},
};

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Sent with every response. The policy allows only what the pages use: our own
/// stylesheet and forms.
const SECURITY_HEADERS: [(HeaderName, HeaderValue); 5] = [
    (
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'self'; form-action 'self'; \
             base-uri 'none'; frame-ancestors 'none'",
        ),
    ),
    (X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
    (REFERRER_POLICY, HeaderValue::from_static("same-origin")),
    (X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
    (
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(
            "accelerometer=(), camera=(), display-capture=(), geolocation=(), \
             gyroscope=(), magnetometer=(), microphone=(), midi=(), \
             payment=(), usb=()",
        ),
    ),
];

/// Links a response to its log lines. Made here for each request and never
/// taken from the client.
#[derive(Clone)]
pub struct RequestId(Arc<str>);

impl RequestId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Logs one line for a request when it is dropped, because a request whose
/// client has gone is dropped without reaching any later code. The line holds
/// nothing that the client wrote.
struct FinishedLine {
    started: Instant,
    method: &'static str,
    route: Option<MatchedPath>,
    /// Stays `None` if there never was a response.
    status: Option<u16>,
}

impl Drop for FinishedLine {
    fn drop(&mut self) {
        // `dyn` because the field is a number or a text.
        let status: &dyn Value = match &self.status {
            Some(status) => status,
            None => &"no response",
        };
        tracing::info!(
            method = self.method,
            route = self.route.as_ref().map_or("none", MatchedPath::as_str),
            status,
            duration_ms = self.started.elapsed().as_millis(),
            "request finished"
        );
    }
}

/// Gives the request its ID and span, and logs one line when it ends.
pub async fn identify_and_log(mut request: Request, next: Next) -> Response {
    let id = RequestId(nanoid!().into());
    // An error span, so that the ID is on the line at every log level.
    let span = tracing::error_span!("request", id = id.as_str());
    request.extensions_mut().insert(id.clone());
    let line = FinishedLine {
        started: Instant::now(),
        method: method_name(request.method()),
        route: request.extensions().get::<MatchedPath>().cloned(),
        status: None,
    };

    // The span is also entered when this is dropped before it completes.
    async move {
        // Moves in the whole line; using one field would move only that.
        let mut line = line;
        let mut response = next.run(request).await;
        line.status = Some(response.status().as_u16());
        if let Ok(value) = HeaderValue::from_str(id.as_str()) {
            response.headers_mut().insert(REQUEST_ID, value);
        }
        response
    }
    .instrument(span)
    .await
}

/// A client can invent a method, so an unknown one is not repeated.
fn method_name(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::OPTIONS => "OPTIONS",
        _ => "other",
    }
}

pub async fn security_headers(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    // Not `extend`, which would leave a value set by a handler next to ours.
    for (name, value) in SECURITY_HEADERS {
        headers.insert(name, value);
    }
    if state.config().environment == Environment::Production {
        headers.insert(
            STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    headers
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// Refuses a request at once when too many are running. Queueing it would only
/// hold more memory.
pub async fn limit_requests(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> AppResult<Response> {
    let _slot = state.try_request_slot().ok_or(AppError::Overloaded)?;
    Ok(next.run(request).await)
}

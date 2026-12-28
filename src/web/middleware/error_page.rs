//! Gives every error response the same safe page, whichever layer produced it.

use std::borrow::Cow;

use askama::Template;
use axum::{
    extract::Request,
    http::{StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Response},
};

use crate::web::{error::PublicMessage, middleware::request::RequestId};

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage<'a> {
    status: u16,
    title: &'a str,
    message: &'a str,
    request_id: &'a str,
}

/// Replaces the body of every error. Text written by Axum or an extractor is
/// discarded; only a [`PublicMessage`] is shown.
pub(crate) async fn render(request: Request, next: Next) -> Response {
    let request_id = request.extensions().get::<RequestId>().cloned();
    let response = next.run(request).await;
    let status = response.status();
    if !status.is_client_error() && !status.is_server_error() {
        return response;
    }

    let (mut parts, _) = response.into_parts();
    let message = parts
        .extensions
        .remove::<PublicMessage>()
        .map_or(Cow::Borrowed(default_message(status)), |public| public.0);
    let title = status.canonical_reason().unwrap_or("Error");
    let page = ErrorPage {
        status: status.as_u16(),
        title,
        message: &message,
        request_id: request_id.as_ref().map_or("", RequestId::as_str),
    };
    let body = match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(error) => {
            tracing::error!(%error, "cannot render the error page");
            title.into_response()
        }
    };

    // Keep headers such as Allow, but none that described the discarded body.
    for name in [
        header::CONTENT_LENGTH,
        header::CONTENT_ENCODING,
        header::CONTENT_TYPE,
        header::CACHE_CONTROL,
    ] {
        parts.headers.remove(name);
    }
    (status, parts.headers, body).into_response()
}

fn default_message(status: StatusCode) -> &'static str {
    match status {
        StatusCode::UNAUTHORIZED => "Please sign in to continue.",
        StatusCode::FORBIDDEN => "You are not allowed to do that.",
        StatusCode::NOT_FOUND => "This page does not exist.",
        StatusCode::PAYLOAD_TOO_LARGE => "The request is too large.",
        StatusCode::REQUEST_TIMEOUT => "The request took too long. Please try again.",
        StatusCode::SERVICE_UNAVAILABLE => "The service is busy. Please try again shortly.",
        status if status.is_client_error() => "The request could not be processed.",
        _ => "Something went wrong. Please try again later.",
    }
}

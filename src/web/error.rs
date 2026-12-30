//! The only place that decides what a client sees when something fails.

use {
    super::{middleware::RequestId, page},
    crate::error::{AppError, DatabaseError},
    askama::Template,
    axum::{
        Extension,
        body::Body,
        extract::Request,
        http::{
            HeaderValue,
            Method,
            StatusCode,
            header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE},
        },
        middleware::Next,
        response::{IntoResponse, Response},
    },
    std::any::Any,
};

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage<'a> {
    status: u16,
    title: &'a str,
    message: &'a str,
    request_id: &'a str,
}

/// Marks an error response that already has its final, safe body. Without it,
/// the body is replaced by the error page.
#[derive(Clone, Copy)]
pub struct KeepBody;

/// The fixed wording for a failure.
#[derive(Clone, Copy)]
struct Failure {
    status: StatusCode,
    title: &'static str,
    message: &'static str,
}

const INTERNAL: Failure = Failure {
    status: StatusCode::INTERNAL_SERVER_ERROR,
    title: "Something went wrong",
    message: "The server could not complete your request. Please try again \
              later.",
};

const BUSY: Failure = Failure {
    status: StatusCode::SERVICE_UNAVAILABLE,
    title: "The server is busy",
    message: "Please wait a moment, then try again.",
};

impl Failure {
    /// For responses that Axum or a layer made without an [`AppError`].
    fn from_status(status: StatusCode) -> Self {
        let (title, message) = match status {
            StatusCode::NOT_FOUND => {
                ("Page not found", "There is no page at this address.")
            }
            StatusCode::METHOD_NOT_ALLOWED => (
                "Action not available",
                "This page does not support that kind of request.",
            ),
            StatusCode::REQUEST_TIMEOUT => (
                "The request took too long",
                "The request could not be finished in time. Please try again \
                 later.",
            ),
            StatusCode::PAYLOAD_TOO_LARGE => (
                "The request is too large",
                "Please send less text, then try again.",
            ),
            StatusCode::SERVICE_UNAVAILABLE => (BUSY.title, BUSY.message),
            _ if status.is_client_error() => (
                "The request was not accepted",
                "Please go back, check what you entered and try again.",
            ),
            _ => (INTERNAL.title, INTERNAL.message),
        };
        Self {
            status,
            title,
            message,
        }
    }
}

impl AppError {
    fn failure(&self) -> Failure {
        match self {
            Self::Overloaded | Self::Database(DatabaseError::Busy(_)) => BUSY,
            Self::Database(
                DatabaseError::Missing { .. }
                | DatabaseError::AlreadyExists { .. }
                | DatabaseError::Blank { .. }
                | DatabaseError::NotOurs { .. }
                | DatabaseError::File { .. }
                | DatabaseError::Publish { .. }
                | DatabaseError::Migration(_)
                | DatabaseError::Failed(_),
            )
            | Self::Render(_)
            | Self::Panicked => INTERNAL,
        }
    }

    /// Writes the detail to the log, inside the span of the request.
    pub(super) fn log(&self) {
        match self {
            // The panic hook has already logged where it happened.
            Self::Panicked => {}
            Self::Overloaded | Self::Database(DatabaseError::Busy(_)) => {
                tracing::warn!(error = %self, "request refused");
            }
            Self::Database(_) | Self::Render(_) => {
                tracing::error!(error = %self, "request failed");
            }
        }
    }
}

impl IntoResponse for AppError {
    /// Logs the error and leaves only its fixed wording, for [`show_page`].
    fn into_response(self) -> Response {
        self.log();
        let failure = self.failure();
        (failure.status, Extension(failure)).into_response()
    }
}

/// Answers for a handler that panicked.
pub fn panicked(_: Box<dyn Any + Send + 'static>) -> Response {
    AppError::Panicked.into_response()
}

/// Gives every failed request the same page, whoever made the response. Other
/// headers, such as `Allow`, are kept.
pub async fn show_page(
    Extension(id): Extension<RequestId>,
    request: Request,
    next: Next,
) -> Response {
    let is_head = request.method() == Method::HEAD;
    let response = next.run(request).await;
    let status = response.status();
    let is_error = status.is_client_error() || status.is_server_error();
    if !is_error || response.extensions().get::<KeepBody>().is_some() {
        return response;
    }

    let (mut parts, _) = response.into_parts();
    let failure = parts
        .extensions
        .remove::<Failure>()
        .unwrap_or_else(|| Failure::from_status(status));
    let (body, content_type) = match page::render(&ErrorPage {
        status: status.as_u16(),
        title: failure.title,
        message: failure.message,
        request_id: id.as_str(),
    }) {
        Ok(page) => (page.0, "text/html; charset=utf-8"),
        Err(error) => {
            error.log();
            (failure.title.to_owned(), "text/plain; charset=utf-8")
        }
    };

    let headers = &mut parts.headers;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(CONTENT_LENGTH, body.len().into());
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = if is_head {
        Body::empty()
    } else {
        Body::from(body)
    };
    Response::from_parts(parts, body)
}

#[cfg(test)]
mod tests {
    use {super::*, sqlx::migrate::MigrateError, std::io};

    #[test]
    fn each_error_has_its_status() {
        let path = || "gym.db".into();
        let failed = || sqlx::Error::PoolClosed;
        for (error, status) in [
            (AppError::Overloaded, 503),
            (DatabaseError::Busy(sqlx::Error::PoolTimedOut).into(), 503),
            (DatabaseError::Missing { path: path() }.into(), 500),
            (DatabaseError::AlreadyExists { path: path() }.into(), 500),
            (DatabaseError::Blank { path: path() }.into(), 500),
            (DatabaseError::NotOurs { path: path() }.into(), 500),
            (
                DatabaseError::File {
                    path: path(),
                    source: io::ErrorKind::Other.into(),
                }
                .into(),
                500,
            ),
            (
                DatabaseError::Publish {
                    path: path(),
                    source: io::ErrorKind::Other.into(),
                }
                .into(),
                500,
            ),
            (DatabaseError::Migration(MigrateError::Dirty(1)).into(), 500),
            (DatabaseError::Failed(failed()).into(), 500),
            (AppError::Render(askama::Error::Fmt), 500),
            (AppError::Panicked, 500),
        ] {
            let name = format!("{error:?}");
            assert_eq!(error.into_response().status(), status, "{name}");
        }
    }

    #[test]
    fn a_page_escapes_markup_in_a_value() -> Result<(), AppError> {
        let markup = "<script>alert('x')</script>";
        let page = page::render(&ErrorPage {
            status: 500,
            title: markup,
            message: markup,
            request_id: markup,
        })?;
        assert!(!page.0.contains("<script"));
        assert_eq!(page.0.matches("&#60;script&#62;").count(), 4);
        Ok(())
    }

    #[test]
    fn the_timeout_page_does_not_blame_the_connection() {
        let failure = Failure::from_status(StatusCode::REQUEST_TIMEOUT);
        assert_eq!(
            failure.message,
            "The request could not be finished in time. Please try again \
             later."
        );
    }
}

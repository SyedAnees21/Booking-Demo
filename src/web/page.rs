//! Turns Askama templates into HTML responses.

use askama::Template;
use axum::response::{Html, IntoResponse, Response};

use crate::error::AppError;

/// An HTML page rendered from a template that escapes its values.
pub(crate) struct Page<T>(pub T);

impl<T: Template> IntoResponse for Page<T> {
    fn into_response(self) -> Response {
        match self.0.render() {
            Ok(html) => Html(html).into_response(),
            Err(error) => AppError::from(error).into_response(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Template)]
    #[template(source = "<p>{{ name }}</p>", ext = "html")]
    struct Greeting<'a> {
        name: &'a str,
    }

    #[test]
    fn values_are_escaped() -> Result<(), askama::Error> {
        let html = Greeting { name: "<script>" }.render()?;
        assert!(!html.contains("<script>"), "{html}");
        Ok(())
    }
}

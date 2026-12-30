//! Turns a template into a response.

use {crate::error::AppResult, askama::Template, axum::response::Html};

/// Renders a page. Askama escapes every value.
pub fn render(template: &impl Template) -> AppResult<Html<String>> {
    Ok(Html(template.render()?))
}

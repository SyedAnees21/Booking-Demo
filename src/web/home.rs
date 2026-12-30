//! The public home page.

use {
    super::page,
    crate::{error::AppResult, state::AppState},
    askama::Template,
    axum::{Router, response::Html, routing::get},
};

#[derive(Template)]
#[template(path = "home.html")]
struct HomePage;

pub fn routes() -> Router<AppState> {
    Router::new().route("/", get(home))
}

async fn home() -> AppResult<Html<String>> {
    page::render(&HomePage)
}

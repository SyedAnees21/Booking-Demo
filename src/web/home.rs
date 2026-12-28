//! The public landing page.

use askama::Template;
use axum::{Router, routing::get};

use crate::{state::AppState, web::page::Page};

#[derive(Template)]
#[template(path = "home.html")]
struct Home;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/", get(home))
}

async fn home() -> Page<Home> {
    Page(Home)
}

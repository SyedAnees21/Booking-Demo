use std::{
    env,
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    process::ExitCode,
};

use gym_booking::{
    config::Config, infrastructure::database::Database, state::AppState, web::router,
};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

/// Loopback only: production traffic arrives through a local reverse proxy.
const BIND_ADDR: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 3000);

#[tokio::main]
async fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "gym-booking failed");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let config = Config::from_env()?;
    match env::args().nth(1).as_deref() {
        None => serve(&config).await,
        Some("init-db") => init_database(&config).await,
        Some(_) => Err("unknown command; usage: gym-booking [init-db]".into()),
    }
}

async fn init_database(config: &Config) -> Result<(), Box<dyn Error>> {
    let database = Database::create(config.database_path()).await?;
    database.close().await;
    tracing::info!(path = %config.database_path().display(), "database created");
    Ok(())
}

async fn serve(config: &Config) -> Result<(), Box<dyn Error>> {
    let database = Database::open(config.database_path()).await?;
    let listener = TcpListener::bind(BIND_ADDR).await?;
    tracing::info!(address = %listener.local_addr()?, "server listening");

    let served = axum::serve(listener, router(AppState::new(database.clone())))
        .with_graceful_shutdown(shutdown_signal())
        .await;
    database.close().await;
    Ok(served?)
}

async fn shutdown_signal() {
    match tokio::signal::ctrl_c().await {
        Ok(()) => tracing::info!("shutdown requested"),
        Err(error) => tracing::error!(%error, "cannot listen for shutdown signal; stopping"),
    }
}

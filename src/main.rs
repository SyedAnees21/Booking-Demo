use std::{env, process::ExitCode, time::Duration};

use gym_booking::{
    config::Config,
    error::StartupError,
    infrastructure::{
        database::Database,
        telemetry::{logging, metrics::Metrics},
    },
    server::{self, Shutdown},
    state::AppState,
    web,
};
use tokio::{net::TcpListener, time::timeout};

/// Slightly longer than the request timeout, so ordinary requests always finish.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(12);
const DATABASE_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> ExitCode {
    // Logging depends on the configuration, so failures before it go to stderr.
    let config = match Config::load() {
        Ok(config) => config,
        Err(error) => return startup_failure(&error.into()),
    };
    let _log_guard = match logging::init(&config) {
        Ok(guard) => guard,
        Err(error) => return startup_failure(&error.into()),
    };

    match run(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "gym-booking failed");
            ExitCode::FAILURE
        }
    }
}

fn startup_failure(error: &StartupError) -> ExitCode {
    eprintln!("gym-booking cannot start: {error}");
    ExitCode::FAILURE
}

async fn run(config: Config) -> Result<(), StartupError> {
    match env::args().nth(1).as_deref() {
        None => serve(config).await,
        Some("init-db") => init_database(&config).await,
        Some(_) => Err(StartupError::UnknownCommand),
    }
}

async fn init_database(config: &Config) -> Result<(), StartupError> {
    let database = Database::create(&config.database_path).await?;
    database.close().await;
    tracing::info!(path = %config.database_path.display(), "database created");
    Ok(())
}

async fn serve(config: Config) -> Result<(), StartupError> {
    if !config.static_dir.is_dir() {
        return Err(StartupError::MissingStaticDir(config.static_dir));
    }
    let metrics = Metrics::new()?;
    let database = Database::open(&config.database_path).await?;
    let address = config.bind_address;
    let listen_failed = |source| StartupError::Listen { address, source };
    let listener = TcpListener::bind(address).await.map_err(listen_failed)?;
    tracing::info!(
        address = %listener.local_addr().map_err(listen_failed)?,
        environment = ?config.environment,
        "server listening"
    );

    let router = web::router(AppState::new(config, database.clone(), metrics));
    let served = server::serve(listener, router, server::shutdown_signal(), SHUTDOWN_GRACE).await;
    if timeout(DATABASE_CLOSE_TIMEOUT, database.close())
        .await
        .is_err()
    {
        tracing::warn!("database connections were still in use at shutdown");
    }
    match served.map_err(StartupError::Serve)? {
        Shutdown::Drained => tracing::info!("server stopped"),
        Shutdown::TimedOut => tracing::warn!("server stopped with connections still open"),
    }
    Ok(())
}

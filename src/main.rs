use {
    gym_booking::{
        config::Config,
        error::ServerError,
        infrastructure::{database::Database, logging},
        server::{self, DRAIN_LIMIT, Shutdown},
        state::AppState,
        web,
    },
    std::{
        env,
        ffi::OsString,
        net::SocketAddr,
        process::ExitCode,
        time::Duration,
    },
    tokio::{net::TcpListener, runtime::Runtime, time},
};

const USAGE: &str = "usage: gym-booking [init-db]

Without a command, it runs the server.
  init-db   create the database";

/// How long closing the database may take. A statement that was running when
/// its request was cancelled may still hold a connection.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve,
    InitDb,
}

impl Command {
    /// Returns `None` for anything but the exact known commands.
    fn parse(mut arguments: impl Iterator<Item = OsString>) -> Option<Self> {
        match (arguments.next(), arguments.next()) {
            (None, _) => Some(Self::Serve),
            (Some(name), None) if name == "init-db" => Some(Self::InitDb),
            _ => None,
        }
    }
}

fn main() -> ExitCode {
    let Some(command) = Command::parse(env::args_os().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Logging may not have started, so this goes straight to stderr.
            eprintln!("gym-booking: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), ServerError> {
    let runtime = Runtime::new().map_err(ServerError::Runtime)?;
    let result = runtime.block_on(async {
        match command {
            Command::Serve => run_server().await,
            Command::InitDb => init_db().await,
        }
    });
    // Dropping the runtime would wait without a limit for a blocked thread.
    runtime.shutdown_background();
    result
}

async fn init_db() -> Result<(), ServerError> {
    let path = Config::load()?.database_path;
    Database::create(&path).await?;
    println!("created the database at {}", path.display());
    Ok(())
}

async fn run_server() -> Result<(), ServerError> {
    let config = Config::load()?;
    logging::init(config.log_level)?;

    let database = Database::open(&config.database_path).await?;
    let result = serve(AppState::new(config, database.clone())).await;
    if time::timeout(CLOSE_LIMIT, database.close()).await.is_err() {
        tracing::warn!(
            limit_seconds = CLOSE_LIMIT.as_secs(),
            "stopped before the database had closed"
        );
    }
    result
}

async fn serve(state: AppState) -> Result<(), ServerError> {
    let address = state.config().bind_addr;
    let environment = state.config().environment;
    let router = web::router(state);

    let shutdown =
        server::shutdown_signal().map_err(ServerError::ShutdownSignal)?;
    let (listener, address) = bind(address).await?;
    tracing::info!(%address, ?environment, "listening");

    match server::serve(listener, router, shutdown, DRAIN_LIMIT)
        .await
        .map_err(ServerError::Serve)?
    {
        Shutdown::Drained => tracing::info!("stopped"),
        Shutdown::LimitReached => tracing::warn!(
            limit_seconds = DRAIN_LIMIT.as_secs(),
            "stopped before every request had finished"
        ),
    }
    Ok(())
}

/// Returns the real address as well: port 0 lets the system choose one.
async fn bind(
    address: SocketAddr,
) -> Result<(TcpListener, SocketAddr), ServerError> {
    let error = |source| ServerError::Bind { address, source };
    let listener = TcpListener::bind(address).await.map_err(error)?;
    let address = listener.local_addr().map_err(error)?;
    Ok((listener, address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn port_0_is_reported_as_the_port_the_system_chose()
    -> Result<(), ServerError> {
        let (listener, address) =
            bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        assert_ne!(address.port(), 0);
        // The port is really taken, and an error names what was asked for.
        assert!(matches!(
            bind(address).await,
            Err(ServerError::Bind { address: asked, .. }) if asked == address
        ));
        drop(listener);
        Ok(())
    }

    #[test]
    fn only_the_exact_commands_are_accepted() {
        let parse = |arguments: &[&str]| {
            Command::parse(arguments.iter().map(OsString::from))
        };
        assert_eq!(parse(&[]), Some(Command::Serve));
        assert_eq!(parse(&["init-db"]), Some(Command::InitDb));
        for refused in
            [&["serve"][..], &[""], &["INIT-DB"], &["init-db", "--force"]]
        {
            assert_eq!(parse(refused), None, "{refused:?}");
        }
    }
}

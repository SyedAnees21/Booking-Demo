//! Shared by the integration tests.

// Each file in `tests/` is its own crate and uses only a part of this.
#![allow(dead_code)]

use {
    axum::{
        Router,
        body::{Body, to_bytes},
        http::{HeaderMap, HeaderName, HeaderValue, Method, Request},
    },
    gym_booking::{
        config::Config,
        infrastructure::database::Database,
        state::AppState,
    },
    std::{
        env,
        error::Error,
        ffi::OsString,
        fs,
        io::{self, BufRead, BufReader, Read, Write},
        path::{Path, PathBuf},
        process::{self, Child, Command, Stdio},
        sync::{
            Arc,
            Mutex,
            OnceLock,
            PoisonError,
            atomic::{AtomicU32, Ordering},
            mpsc::{self, Receiver, RecvTimeoutError},
        },
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    },
    tower::ServiceExt,
    tracing::{Dispatch, Level, subscriber::DefaultGuard},
};

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

// ---------------------------------------------------------------- database

/// A folder of its own for each test, removed at the end.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> TestResult<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = env::temp_dir().join(format!(
            "gym-booking-it-{}-{}-{}",
            process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub fn file(&self) -> PathBuf {
        self.0.join("gym.db")
    }

    /// Every file and folder below this one, sorted.
    pub fn contents(&self) -> TestResult<Vec<String>> {
        fn walk(
            root: &Path,
            folder: &Path,
            found: &mut Vec<String>,
        ) -> TestResult {
            for entry in fs::read_dir(folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    walk(root, &path, found)?;
                }
                let name = path.strip_prefix(root)?.to_string_lossy();
                found.push(name.replace('\\', "/"));
            }
            Ok(())
        }
        let mut found = Vec::new();
        walk(&self.0, &self.0, &mut found)?;
        found.sort();
        Ok(found)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An application state on a new, migrated database file.
pub struct TestApp {
    pub state: AppState,
    pub database: Database,
    pub folder: Folder,
}

impl TestApp {
    /// `environment` is `development` or `production`.
    pub async fn new(environment: &str) -> TestResult<Self> {
        let folder = Folder::new()?;
        Database::create(&folder.file()).await?;
        let database = Database::open(&folder.file()).await?;
        let config = Config::from_lookup(|name| match name {
            "GYM_ENV" => Some(OsString::from(environment)),
            "GYM_DATABASE_PATH" => Some(folder.file().into()),
            _ => None,
        })?;
        Ok(Self {
            state: AppState::new(config, database.clone()),
            database,
            folder,
        })
    }

    /// Closes the database, so that the folder can be removed.
    pub async fn close(self) {
        self.database.close().await;
    }
}

// ---------------------------------------------------------------- responses

/// A response, whether it came from the router or over a socket.
pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

impl Reply {
    /// Empty when the header is absent.
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }

    pub fn request_id(&self) -> &str {
        self.header("x-request-id")
    }

    /// The body with the one part that differs between requests taken out.
    pub fn body_without_id(&self) -> String {
        match self.request_id() {
            "" => self.body.clone(),
            id => self.body.replace(id, "ID"),
        }
    }

    /// Reads an HTTP/1.1 response as it arrived.
    pub fn parse(bytes: &[u8]) -> TestResult<Self> {
        let end = find(bytes, b"\r\n\r\n").ok_or_else(|| {
            format!("no response: {:?}", String::from_utf8_lossy(bytes))
        })?;
        let head = std::str::from_utf8(&bytes[..end])?;
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .ok_or("no status")?
            .parse()?;
        let mut headers = HeaderMap::new();
        for line in lines {
            let (name, value) = line.split_once(':').ok_or("bad header")?;
            headers.append(
                HeaderName::from_bytes(name.as_bytes())?,
                HeaderValue::from_str(value.trim())?,
            );
        }
        let body = String::from_utf8(bytes[end + 4..].to_vec())?;
        Ok(Self {
            status,
            headers,
            body,
        })
    }

    /// Whether `bytes` already holds the whole of a response with a body.
    pub fn is_complete(bytes: &[u8]) -> bool {
        let Some(end) = find(bytes, b"\r\n\r\n") else {
            return false;
        };
        Self::parse(bytes).is_ok_and(|reply| {
            reply
                .header("content-length")
                .parse::<usize>()
                .is_ok_and(|length| bytes.len() - end - 4 >= length)
        })
    }
}

fn find(bytes: &[u8], part: &[u8]) -> Option<usize> {
    bytes.windows(part.len()).position(|window| window == part)
}

pub fn request(method: Method, path: &str) -> TestResult<Request<Body>> {
    Ok(Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())?)
}

/// Runs a request through every layer of `app`.
pub async fn send(app: &Router, request: Request<Body>) -> TestResult<Reply> {
    let response = app.clone().oneshot(request).await?;
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, usize::MAX).await?;
    Ok(Reply {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body: String::from_utf8(body.to_vec())?,
    })
}

pub async fn get(app: &Router, path: &str) -> TestResult<Reply> {
    // Bound first, so that the future can be sent between threads.
    let request = request(Method::GET, path)?;
    send(app, request).await
}

// ---------------------------------------------------------------- checks

pub const NOT_CACHED: &str = "no-store";

const POLICY: &str = "default-src 'none'; style-src 'self'; form-action \
                      'self'; base-uri 'none'; frame-ancestors 'none'";

/// The full set of headers that every response of the application has.
/// `production` says whether HTTPS must be demanded too.
pub fn assert_safe_headers(reply: &Reply, production: bool, cache: &str) {
    let permissions = "accelerometer=(), camera=(), display-capture=(), \
                       geolocation=(), gyroscope=(), magnetometer=(), \
                       microphone=(), midi=(), payment=(), usb=()";
    let strict = production.then_some("max-age=31536000");
    for (name, expected) in [
        ("content-security-policy", Some(POLICY)),
        ("x-content-type-options", Some("nosniff")),
        ("referrer-policy", Some("same-origin")),
        ("x-frame-options", Some("DENY")),
        ("permissions-policy", Some(permissions)),
        ("strict-transport-security", strict),
        ("cache-control", Some(cache)),
        // Nothing here sets a cookie, names the server or opens up to other
        // origins.
        ("set-cookie", None),
        ("server", None),
        ("x-powered-by", None),
        ("access-control-allow-origin", None),
        ("location", None),
    ] {
        let values: Vec<_> = reply.headers.get_all(name).iter().collect();
        let expected: Vec<_> = expected.into_iter().collect();
        assert_eq!(values, expected, "{name} of a {}", reply.status);
    }
    assert_eq!(reply.headers.get_all("x-request-id").iter().count(), 1);
    let id = reply.request_id();
    assert!(is_request_id(id), "not a request ID: {id:?}");
}

/// The first sign in the body of how or where the server is built or run.
///
/// The request ID is left out: it is random, so it sometimes spells one of
/// these words.
pub fn internal_in(reply: &Reply, folder: &Path) -> Option<String> {
    let body = reply.body_without_id().to_lowercase();
    let folder = folder.to_string_lossy().to_lowercase();
    [
        folder.as_str(),
        "sqlite",
        "sqlx",
        "gym.db",
        "gym-booking",
        "database",
        "panic",
        "axum",
        "hyper",
        "tower",
        ".rs",
        "src/",
        "src\\",
        "cargo",
        "[package]",
        "backtrace",
    ]
    .into_iter()
    .find(|internal| body.contains(internal))
    .map(str::to_owned)
}

pub fn assert_no_internals(reply: &Reply, folder: &Path) {
    let found = internal_in(reply, folder);
    assert_eq!(found, None, "{}", reply.body);
}

/// The safe page that every refused or failed request gets.
pub fn assert_error_page(reply: &Reply, status: u16, folder: &Path) {
    assert_eq!(reply.status, status, "{}", reply.body);
    assert_eq!(reply.header("content-type"), "text/html; charset=utf-8");
    assert_eq!(reply.header("content-length"), reply.body.len().to_string());
    assert!(reply.body.contains(&format!("Error {status}.")));
    assert!(reply.body.contains(reply.request_id()));
    assert_eq!(check_page(&reply.body), Ok(()), "{}", reply.body);
    assert_no_internals(reply, folder);
}

/// Refuses whatever the Content Security Policy would block or whatever leaves
/// our own origin: scripts, inline styles, event handlers and outside files.
pub fn check_page(html: &str) -> Result<(), String> {
    const BLOCKED: [&str; 12] = [
        "script", "style", "iframe", "frame", "object", "embed", "applet",
        "base", "img", "video", "audio", "svg",
    ];
    const ADDRESSES: [&str; 8] = [
        "href",
        "src",
        "action",
        "formaction",
        "data",
        "poster",
        "background",
        "ping",
    ];

    let lower = html.to_ascii_lowercase();
    if lower.contains("javascript:") {
        return Err("a javascript: address".to_owned());
    }
    for piece in lower.split('<').skip(1) {
        let Some((tag, _)) = piece.split_once('>') else {
            return Err("an unfinished tag".to_owned());
        };
        if tag.starts_with(['!', '/']) {
            continue;
        }
        let tag = tag.trim_end_matches('/');
        let (name, mut rest) = tag
            .split_once(char::is_whitespace)
            .unwrap_or((tag, Default::default()));
        if BLOCKED.contains(&name) {
            return Err(format!("a <{name}> element"));
        }
        while !rest.trim().is_empty() {
            let (attribute, value, after) = next_attribute(rest.trim_start());
            rest = after;
            if attribute == "style"
                || attribute == "srcdoc"
                || attribute == "srcset"
                || attribute == "http-equiv"
                || attribute.starts_with("on")
            {
                return Err(format!("{attribute} on <{name}>"));
            }
            let own = value.starts_with('#')
                || (value.starts_with('/')
                    && !value.starts_with("//")
                    && !value.starts_with("/\\"));
            if ADDRESSES.contains(&attribute) && !own {
                return Err(format!("{attribute}={value:?} on <{name}>"));
            }
        }
    }
    Ok(())
}

/// Splits `name="value" more` into name, value and the rest.
fn next_attribute(text: &str) -> (&str, &str, &str) {
    let end = text
        .find(|c: char| c == '=' || c.is_whitespace())
        .unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    let Some(rest) = rest.trim_start().strip_prefix('=') else {
        return (name, "", rest);
    };
    let rest = rest.trim_start();
    for quote in ['"', '\''] {
        if let Some(quoted) = rest.strip_prefix(quote) {
            let (value, after) =
                quoted.split_once(quote).unwrap_or((quoted, ""));
            return (name, value, after);
        }
    }
    let (value, after) =
        rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (name, value, after)
}

// ---------------------------------------------------------------- logs

/// Collects what is logged on this thread.
#[derive(Clone, Default)]
pub struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    pub fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn capture(&self, level: Level) -> DefaultGuard {
        // While only one subscriber exists, tracing lets whichever thread
        // reaches a log line first decide for all of them whether it is
        // enabled. A second one that always exists prevents that.
        static SECOND: OnceLock<Dispatch> = OnceLock::new();
        SECOND.get_or_init(|| {
            Dispatch::new(
                tracing_subscriber::fmt()
                    .with_max_level(Level::TRACE)
                    .with_writer(io::sink)
                    .finish(),
            )
        });

        let logs = self.clone();
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_writer(move || logs.clone())
                .finish(),
        )
    }
}

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The log with the request IDs blanked, for a search that must find nothing:
/// an ID is random and can spell a short word. Only what has the form of an ID
/// is blanked, so a client's own text that was logged as one still shows.
pub fn without_log_ids(log: &str) -> String {
    const START: &str = "request{id=\"";
    let mut parts = log.split(START);
    let mut blanked = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        blanked.push_str(START);
        match part.split_once('"') {
            Some((id, rest)) if is_request_id(id) => {
                blanked.push_str("ID\"");
                blanked.push_str(rest);
            }
            _ => blanked.push_str(part),
        }
    }
    blanked
}

fn is_request_id(text: &str) -> bool {
    text.len() == 21
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

// ---------------------------------------------------------------- processes

/// The real program in `folder`, with a cleared environment.
pub fn gym(folder: &Folder, arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_gym-booking"));
    command.env_clear().current_dir(&folder.0).args(arguments);
    // Windows cannot load its socket library without this one.
    #[cfg(windows)]
    if let Some(root) = env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command
}

/// How long a child process may take over one step before the test gives up.
const CHILD_LIMIT: Duration = Duration::from_secs(20);

enum Line {
    Out(String),
    Err(String),
}

/// A child process that is killed when this is dropped, so that a failing test
/// leaves nothing behind. Its output is collected line by line.
pub struct Process {
    child: Child,
    lines: Receiver<Line>,
    stdout: String,
    stderr: String,
}

/// What a finished process left.
pub struct Finished {
    /// `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Process {
    pub fn spawn(mut command: Command) -> TestResult<Self> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (sender, lines) = mpsc::channel();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        // Owned from here on, so it is killed if anything below fails.
        let process = Self {
            child,
            lines,
            stdout: String::new(),
            stderr: String::new(),
        };
        let to_stderr = sender.clone();
        forward(stdout.ok_or("no stdout")?, move |line| {
            let _ = sender.send(Line::Out(line));
        });
        forward(stderr.ok_or("no stderr")?, move |line| {
            let _ = to_stderr.send(Line::Err(line));
        });
        Ok(process)
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn has_ended(&mut self) -> TestResult<bool> {
        Ok(self.child.try_wait()?.is_some())
    }

    /// Waits until a line of stdout contains `text` and returns that line.
    pub fn wait_for(&mut self, text: &str) -> TestResult<String> {
        let deadline = Instant::now() + CHILD_LIMIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let found = match &line {
                        Line::Out(out) if out.contains(text) => {
                            Some(out.clone())
                        }
                        _ => None,
                    };
                    self.keep(line);
                    if let Some(found) = found {
                        return Ok(found);
                    }
                }
                Err(_) => {
                    return Err(format!(
                        "no line with {text:?}\nstdout: {}\nstderr: {}",
                        self.stdout, self.stderr
                    )
                    .into());
                }
            }
        }
    }

    /// Waits for the process to end by itself. Both pipes close when it does.
    pub fn finish(mut self) -> TestResult<Finished> {
        let deadline = Instant::now() + CHILD_LIMIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => self.keep(line),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "the process did not end\nstdout: {}\nstderr: {}",
                        self.stdout, self.stderr
                    )
                    .into());
                }
            }
        }
        let status = self.child.wait()?;
        Ok(Finished {
            code: status.code(),
            stdout: std::mem::take(&mut self.stdout),
            stderr: std::mem::take(&mut self.stderr),
        })
    }

    /// Ends the process at once and returns what it had written.
    pub fn kill(mut self) -> TestResult<Finished> {
        self.child.kill()?;
        self.finish()
    }

    fn keep(&mut self, line: Line) {
        match line {
            Line::Out(line) => self.stdout.push_str(&line),
            Line::Err(line) => self.stderr.push_str(&line),
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Both do nothing harmful when the process has already been waited for.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn forward(
    pipe: impl Read + Send + 'static,
    send: impl Fn(String) + Send + 'static,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        while reader
            .read_until(b'\n', &mut line)
            .is_ok_and(|read| read > 0)
        {
            send(String::from_utf8_lossy(&line).into_owned());
            line.clear();
        }
    });
}

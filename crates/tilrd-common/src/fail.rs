//! Fault injection, for the tests of what happens when an update or a reload
//! goes wrong halfway.
//!
//! The code names the places where something can go wrong; a test says what
//! happens there with `TILR_FAILPOINTS`, a `;`-separated list of
//! `name=action`:
//!
//! - `error` — the step fails, as if the system had refused it;
//! - `panic`, `exit` — the process ends there on its own;
//! - `kill` — the process is killed there, as by `kill -9` or a power cut;
//! - `sleep:MS` — the process stops there for a while, logging
//!   `failpoint NAME: sleeping MS ms` first.
//! - `pause` — connect to the Unix stream socket `TILR_FAILPOINTS_SOCKET`,
//!   write `NAME\n`, then wait for exactly the byte `r` before returning.
//!   A successful release logs `failpoint NAME: released`.
//!   Each hit opens its own connection: a release never carries to another
//!   hit. Missing configuration, I/O errors, EOF and other bytes fail the
//!   point; disconnecting the controller does not silently release it.
//!
//! Bind the control socket before triggering a point. Tests use
//! `common::PauseController::bind(&server.dir)`, `wait("NAME").await`, then
//! `PausedPoint::release().await`. The harness sets the socket environment.
//! Keep the returned point alive while checking the state in the pause.
//! Release `supervisor-resume` and `pane-resume*` before the successor check's
//! `CHECK_TIMEOUT` (10 seconds), which terminates that check even while paused.
//!
//! `point` blocks its calling thread, with no timeout. In a Tokio task that
//! must leave the runtime responsive, use an owned name on a blocking thread:
//! `tokio::task::spawn_blocking(move || fail::point(&name)).await??`.
//! Do not hold a lock needed by the test or other tasks across the pause.
//! Aborting that task does not cancel its blocking thread: the controller
//! must release or close the connection (or terminate the test process).
//!
//! The start of a child the bus runner names ([`spawning`]) has points of its
//! own: `spawn:<name>` before it waits for its turn, `spawn-waits:<name>` when
//! another start holds the turn, and on macOS `spawn-pipe-<n>:<name>` right
//! after the `n`th pipe the standard library makes for it (tilrd's `pipe`
//! hook), before that pipe is marked close-on-exec.
//!
//! A test that only learns the name of a point once the server runs (the id of
//! a pane, say) puts more of the same into the file `TILR_FAILPOINTS_FILE`
//! names; it is read every time a point is passed.
//!
//! Compiled in with the `failpoints` feature only. A release has none of it.

use anyhow::Result;

/// Hold a test stage without blocking a Tokio runtime worker. A controller
/// failure must fail the operation rather than silently advance its ordering.
#[cfg(feature = "failpoints")]
pub async fn point_async(name: String) {
    tokio::task::spawn_blocking(move || point(&name))
        .await
        .expect("failpoint task panicked")
        .expect("failpoint failed");
}

/// Set on the `state-formats` child of a process with a scope ([`set_scope`]):
/// that child's point is `<scope>-state-formats-before-startup`.
pub const SCOPE_ENV: &str = "TILR_FAILPOINTS_SCOPE";

#[cfg(feature = "failpoints")]
static SCOPE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Give the successor checks of this process names of their own, for a process
/// whose reload runs alongside the server's in one test (the pane provider:
/// `panes`): the deadlines `<scope>-check-formats` and `<scope>-check-successor`,
/// the point `<scope>-state-formats-before-startup` of its `state-formats` child
/// and no startup handshake of it. The points the process passes itself keep
/// their names.
pub fn set_scope(scope: &str) {
    #[cfg(feature = "failpoints")]
    let _ = SCOPE.set(scope.to_owned());
    #[cfg(not(feature = "failpoints"))]
    let _ = scope;
}

/// The scope [`set_scope`] gave this process.
#[cfg(feature = "failpoints")]
pub fn scope() -> Option<&'static str> {
    SCOPE.get().map(String::as_str)
}

/// `name` in this process's scope: `<scope>-<name>`, or `name` without one.
#[cfg(feature = "failpoints")]
pub fn scoped(name: &str) -> String {
    match scope() {
        Some(scope) => format!("{scope}-{name}"),
        None => name.to_owned(),
    }
}

/// A place where a test may make things go wrong.
#[cfg(not(feature = "failpoints"))]
#[inline(always)]
pub fn point(_name: &str) -> Result<()> {
    Ok(())
}

/// The child a thread is starting, named for the points of its start
/// ([`spawning`]), and how many pipes the thread made for it.
#[cfg(feature = "failpoints")]
struct Start {
    name: String,
    pipes: usize,
}

#[cfg(feature = "failpoints")]
thread_local! {
    static START: std::cell::RefCell<Option<Start>> = const { std::cell::RefCell::new(None) };
}

/// While it lives, the points of a start on this thread ([`spawn_point`],
/// [`spawn_pipe`]) carry the name it was made with.
pub struct Spawning(());

/// Name what this thread starts until the returned guard is dropped: its points
/// are `<point>:<name>`.
pub fn spawning(name: &str) -> Spawning {
    #[cfg(feature = "failpoints")]
    START.with(|start| {
        *start.borrow_mut() = Some(Start {
            name: name.to_owned(),
            pipes: 0,
        });
    });
    #[cfg(not(feature = "failpoints"))]
    let _ = name;
    Spawning(())
}

impl Drop for Spawning {
    fn drop(&mut self) {
        #[cfg(feature = "failpoints")]
        let _ = START.try_with(|start| start.borrow_mut().take());
    }
}

/// The point `<point>:<name>` of the start this thread is in ([`spawning`]); none
/// outside one.
#[cfg(feature = "failpoints")]
pub fn spawn_point(point: &str) -> Result<()> {
    let name = START
        .try_with(|start| start.borrow().as_ref().map(|start| start.name.clone()))
        .ok()
        .flatten();
    match name {
        Some(name) => self::point(&format!("{point}:{name}")),
        None => Ok(()),
    }
}

#[cfg(not(feature = "failpoints"))]
#[inline(always)]
pub fn spawn_point(_point: &str) -> Result<()> {
    Ok(())
}

/// A pipe was just made on this thread: in a start ([`spawning`]) the point
/// `spawn-pipe-<n>:<name>` of its `n`th pipe.
#[cfg(feature = "failpoints")]
pub fn spawn_pipe() -> Result<()> {
    let numbered = START
        .try_with(|start| {
            start.borrow_mut().as_mut().map(|start| {
                start.pipes += 1;
                format!("spawn-pipe-{}:{}", start.pipes, start.name)
            })
        })
        .ok()
        .flatten();
    match numbered {
        Some(point) => self::point(&point),
        None => Ok(()),
    }
}

/// What the test set for the point `name`, if anything.
#[cfg(feature = "failpoints")]
fn action(name: &str) -> Option<String> {
    let mut points = std::env::var("TILR_FAILPOINTS").unwrap_or_default();
    if let Some(file) = std::env::var_os("TILR_FAILPOINTS_FILE") {
        points.push(';');
        points.push_str(std::fs::read_to_string(file).unwrap_or_default().trim());
    }
    points
        .split(';')
        .filter_map(|point| point.split_once('='))
        .find_map(|(point, action)| (point == name).then(|| action.to_owned()))
}

/// Whether a test set an action for the point `name`, without passing it: for a
/// caller that must not block where it is and takes a detour to the point (a
/// task of its own) only when a test asks for it.
#[cfg(feature = "failpoints")]
pub fn armed(name: &str) -> bool {
    action(name).is_some()
}

#[cfg(feature = "failpoints")]
pub fn point(name: &str) -> Result<()> {
    let action = action(name);
    match action.as_deref() {
        None => Ok(()),
        Some("error") => anyhow::bail!("failpoint {name}"),
        Some("pause") => pause(name),
        Some("panic") => panic!("failpoint {name}"),
        Some("exit") => std::process::exit(1),
        Some("kill") => {
            // SAFETY: kill has no memory-safety preconditions.
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            unreachable!("killed")
        }
        Some(action) => match action.strip_prefix("sleep:").map(str::parse) {
            Some(Ok(ms)) => {
                // A test waits for this line to act while the process sleeps.
                tracing::info!("failpoint {name}: sleeping {ms} ms");
                std::thread::sleep(std::time::Duration::from_millis(ms));
                Ok(())
            }
            _ => panic!("failpoint {name}: unknown action {action}"),
        },
    }
}

#[cfg(feature = "failpoints")]
fn pause(name: &str) -> Result<()> {
    use anyhow::Context;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let wait = || -> Result<()> {
        let path = std::env::var_os("TILR_FAILPOINTS_SOCKET")
            .context("TILR_FAILPOINTS_SOCKET is not set")?;
        let mut socket = UnixStream::connect(path).context("connect to pause controller")?;
        writeln!(socket, "{name}").context("announce paused point")?;
        let mut release = [0];
        socket
            .read_exact(&mut release)
            .context("wait for release")?;
        anyhow::ensure!(release == *b"r", "expected pause release byte r");
        Ok(())
    };
    wait().with_context(|| format!("failpoint {name}: pause"))?;
    tracing::info!("failpoint {name}: released");
    Ok(())
}

#[cfg(feature = "failpoints")]
pub(crate) const PROBE_STARTED: &[u8] = b"tilrd-state-formats-started\n";

/// Announce entry into user code for a test-only compatibility probe. The
/// parent starts the execution deadline before acknowledging this event.
#[cfg(feature = "failpoints")]
pub fn probe_started() -> Result<()> {
    use std::io::{Read, Write};
    if std::env::var_os("TILR_TEST_STATE_FORMATS_STARTUP").as_deref()
        == Some(std::ffi::OsStr::new("child"))
    {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(PROBE_STARTED)?;
        stdout.flush()?;
        drop(stdout);
        let mut ack = [0; 9];
        std::io::stdin().read_exact(&mut ack)?;
        anyhow::ensure!(&ack == b"continue\n", "invalid startup acknowledgment");
    }
    Ok(())
}

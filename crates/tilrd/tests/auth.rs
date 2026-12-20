//! Use cases: who may use a server.

mod common;

use common::*;

/// What the server answers a hello carrying `token` with: the refusal, or
/// `None` if it was let in.
async fn refusal(server: &Server, token: &str) -> Option<String> {
    let mut client = Client::connect_silent(server).await;
    client.token = token.to_owned();
    client.hello_as(PROTOCOL_VERSION).await;
    match client.next().await {
        Some(server_message::Msg::Error(error)) => {
            assert!(client.next().await.is_none(), "connection left open");
            Some(error.message)
        }
        Some(server_message::Msg::HelloAck(_)) => None,
        other => panic!("unexpected answer to hello: {other:?}"),
    }
}

#[tokio::test]
async fn a_client_needs_the_access_token() {
    let server = Server::start(&[]);
    let token = server.token();
    assert_eq!(token.len(), 64);

    assert_eq!(
        refusal(&server, "").await.as_deref(),
        Some("this server asks for its access token")
    );
    let mut wrong = token.clone();
    wrong.replace_range(..1, if token.starts_with('0') { "1" } else { "0" });
    assert_eq!(
        refusal(&server, &wrong).await.as_deref(),
        Some("wrong access token")
    );
    assert_eq!(refusal(&server, &token).await, None);

    // A client turned away got nothing done.
    let mut client = Client::connect(&server).await;
    assert!(client.list_panes().await.is_empty());
}

#[tokio::test]
async fn the_token_is_kept_for_the_user_only_and_across_restarts() {
    use std::os::unix::fs::PermissionsExt;

    let mut server = Server::start(&[]);
    let token = server.token();
    let file = server.dir.join("state/token");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // In a directory of the user's alone, made by the server.
    assert_eq!(
        std::fs::metadata(server.dir.join("state"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // `tilrd token` prints the same one.
    let printed = Command::new(env!("CARGO_BIN_EXE_tilrd"))
        .env_remove("RUST_LOG")
        .arg("token")
        .env("TILR_STATE_DIR", server.dir.join("state"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(printed.stdout).unwrap().trim(), token);

    let dir = server.dir.clone();
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    // Dropping the server would remove its directory.
    std::mem::forget(server);
    let again = Server::start_in(dir, Path::new(env!("CARGO_BIN_EXE_tilrd")), &[]);
    assert_eq!(again.token(), token);
}

/// A scratch directory with `state` and `runtime` made as the server makes
/// them (0700); removed when dropped.
struct Dirs(PathBuf);

impl Dirs {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = Server::scratch_dir();
        for name in ["state", "runtime"] {
            std::fs::create_dir(dir.join(name)).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        Self(dir)
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// What `tilrd ARGS` (a server) prints when it refuses to run, in `dir`.
/// Fails the test if it still runs after the harness timeout.
fn refused_start(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tilrd"));
    command.args(["--listen", "127.0.0.1:0"]).args(args);
    Server::environment(&mut command, dir, "");
    command.stdin(Stdio::null()).stderr(Stdio::piped());
    let mut child = spawn_copied(&mut command);
    let deadline = std::time::Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the server did not refuse to start");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut log = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut log).unwrap();
    assert!(!status.success(), "{status}: {log}");
    log
}

#[test]
fn a_loose_token_file_stops_the_server_and_tilrd_token() {
    let dirs = Dirs::new();
    let token = dirs.0.join("state/token");
    std::fs::write(&token, format!("{}\n", "ab".repeat(32))).unwrap();
    set_mode(&token, 0o644);
    let log = refused_start(&dirs.0, &[]);
    for text in [
        &token.display().to_string(),
        "0644",
        &format!("chmod 600 {}", token.display()),
    ] {
        assert!(log.contains(text), "{text}: {log}");
    }

    let printed = Command::new(env!("CARGO_BIN_EXE_tilrd"))
        .env_remove("RUST_LOG")
        .arg("token")
        .env("TILR_STATE_DIR", dirs.0.join("state"))
        .output()
        .unwrap();
    assert!(!printed.status.success());
    assert!(printed.stdout.is_empty(), "the token was not printed");
    let err = String::from_utf8_lossy(&printed.stderr);
    assert!(err.contains("0644") && err.contains("chmod 600"), "{err}");
    assert_eq!(
        std::fs::metadata(&token).unwrap().len(),
        65,
        "the file is left as it is"
    );
}

#[test]
fn a_linked_token_file_is_refused() {
    let dirs = Dirs::new();
    let real = dirs.0.join("real-token");
    std::fs::write(&real, format!("{}\n", "ab".repeat(32))).unwrap();
    set_mode(&real, 0o600);
    std::os::unix::fs::symlink(&real, dirs.0.join("state/token")).unwrap();
    let log = refused_start(&dirs.0, &[]);
    assert!(log.contains("is a symbolic link"), "{log}");
}

#[tokio::test]
async fn a_loose_state_directory_is_refused() {
    let dirs = Dirs::new();
    let state = dirs.0.join("state");
    // Left 0755 by hand, with an id and a token in it.
    set_mode(&state, 0o755);
    let token = "ab".repeat(32);
    std::fs::write(state.join("token"), format!("{token}\n")).unwrap();
    set_mode(&state.join("token"), 0o600);

    let log = refused_start(&dirs.0, &[]);
    assert!(
        log.contains(&format!(
            "the state directory {} is open to other users (mode 0755); it must be 0700: run `chmod 700 {}`",
            state.display(),
            state.display()
        )),
        "{log}"
    );
    assert_eq!(mode_of(&state), 0o755, "not changed");

    // Once the user has made it private, the same token lets the client in.
    set_mode(&state, 0o700);
    let server = Server::start_in(dirs.0.clone(), Path::new(env!("CARGO_BIN_EXE_tilrd")), &[]);
    assert_eq!(server.token(), token, "the same token");
    assert_eq!(refusal(&server, &token).await, None);
}

#[test]
fn a_loose_runtime_directory_is_refused() {
    let dirs = Dirs::new();
    let runtime = dirs.0.join("runtime");
    set_mode(&runtime, 0o755);
    let log = refused_start(&dirs.0, &[]);
    assert!(
        log.contains(&format!(
            "the runtime directory {} is open to other users (mode 0755); it must be 0700: run `chmod 700 {}`",
            runtime.display(),
            runtime.display()
        )),
        "{log}"
    );
    assert_eq!(mode_of(&runtime), 0o755, "not changed");
}

#[test]
fn a_state_directory_of_a_link_is_refused() {
    let dirs = Dirs::new();
    let real = dirs.0.join("real-state");
    std::fs::rename(dirs.0.join("state"), &real).unwrap();
    std::os::unix::fs::symlink(&real, dirs.0.join("state")).unwrap();
    let log = refused_start(&dirs.0, &[]);
    assert!(log.contains("is a symbolic link"), "{log}");
}

#[tokio::test]
async fn strict_modes_off_lets_a_loose_directory_start_with_a_warning() {
    let dirs = Dirs::new();
    let config = dirs.0.join("my.toml");
    std::fs::write(&config, "strict_modes = false\n").unwrap();
    set_mode(&dirs.0.join("state"), 0o755);
    set_mode(&dirs.0.join("runtime"), 0o755);
    let args = ["--config", config.to_str().unwrap()];
    let server = Server::start_in(
        dirs.0.clone(),
        Path::new(env!("CARGO_BIN_EXE_tilrd")),
        &args,
    );
    for kind in ["state", "runtime"] {
        let dir = dirs.0.join(kind);
        assert!(
            server.logged(&format!("the {kind} directory {} is open", dir.display())),
            "{kind}"
        );
    }
    assert!(server.logged("is open to other users (mode 0755)"));
    assert_eq!(refusal(&server, &server.token()).await, None);

    // `tilrd token` reads the same file and lets the same directory go.
    let printed = Command::new(env!("CARGO_BIN_EXE_tilrd"))
        .env_remove("RUST_LOG")
        .args(["--config", config.to_str().unwrap(), "token"])
        .env("TILR_STATE_DIR", dirs.0.join("state"))
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&printed.stderr);
    assert!(printed.status.success(), "{err}");
    assert_eq!(
        String::from_utf8_lossy(&printed.stdout).trim(),
        server.token(),
        "{err}"
    );
}

#[test]
fn strict_modes_off_lets_go_of_the_directory_mode_only() {
    let dirs = Dirs::new();
    let config = dirs.0.join("my.toml");
    std::fs::write(&config, "strict_modes = false\n").unwrap();
    let args = ["--config", config.to_str().unwrap()];
    set_mode(&dirs.0.join("state"), 0o755);
    let token = dirs.0.join("state/token");
    std::fs::write(&token, format!("{}\n", "ab".repeat(32))).unwrap();
    set_mode(&token, 0o644);
    let log = refused_start(&dirs.0, &args);
    assert!(
        log.contains("chmod 600"),
        "a loose secret file is refused: {log}"
    );

    set_mode(&dirs.0.join("state"), 0o700);
    let real = dirs.0.join("real-state");
    std::fs::rename(dirs.0.join("state"), &real).unwrap();
    std::os::unix::fs::symlink(&real, dirs.0.join("state")).unwrap();
    let log = refused_start(&dirs.0, &args);
    assert!(
        log.contains("is a symbolic link"),
        "a link is refused: {log}"
    );
}

#[tokio::test]
async fn a_server_started_without_authentication_asks_for_no_token() {
    let server = Server::start(&["--no-auth"]);
    assert_eq!(server.token(), "");
    assert_eq!(refusal(&server, "").await, None);
    server.wait_logged("no authentication").await;
}

#[cfg(feature = "failpoints")]
#[tokio::test]
async fn a_connection_that_never_says_hello_is_closed_with_4002_and_counted_as_no_hello() {
    // No client timeout: only the Hello deadline lets the silent one go.
    let dir = Server::scratch_dir();
    let clock = dir.join("clock");
    const START_US: u64 = 1_700_000_000_000_000;
    set_test_time(&clock, START_US);
    let server = Server::start_with_env(
        dir,
        &["--client-timeout", "0"],
        &[("TILR_TEST_TIME_FILE", clock.to_str().unwrap())],
    );
    let url = format!("/metrics?token={}", server.token());
    let (_, text) = http_get(&server, &url, &[]).await;
    for reason in ["superseded", "too_slow", "silent", "no_pong", "no_hello"] {
        assert_eq!(
            sample(
                &text,
                &format!("tilrd_client_drops_total{{reason=\"{reason}\"}}")
            ),
            Some(0.0),
            "{text}"
        );
    }
    let mut silent = Client::connect_silent(&server).await;
    let silent_deadline = hello_deadline(&silent);
    server
        .wait_logged(&format!("test deadline ready: {silent_deadline}"))
        .await;
    let mut greets = Client::connect_silent(&server).await;
    greets.hello().await;
    let greeted_deadline = hello_deadline(&greets);
    server
        .wait_logged(&format!("test deadline ready: {greeted_deadline}"))
        .await;
    set_test_time(&clock, START_US + 9_999_999);
    signal_before_deadline(&clock, &silent_deadline).await;
    set_test_time(&clock, START_US + 10_000_000);
    signal_deadline(&clock, &silent_deadline).await;
    signal_deadline(&clock, &greeted_deadline).await;

    // Reading answers the server's pings, should it send any.
    let close = loop {
        match tokio::time::timeout(TIMEOUT, silent.ws.next()).await {
            Ok(Some(Ok(Message::Close(frame)))) => break frame,
            Ok(Some(Ok(_))) => {}
            other => panic!("connection ended without a close frame: {other:?}"),
        }
    };
    let frame = close.expect("a close frame with a code");
    assert_eq!(u16::from(frame.code), 4002);
    assert_eq!(frame.reason.as_str(), "timeout");
    server.wait_logged("client sent no Hello in 10s").await;

    // Both test-clock deadlines were processed; the greeted client stays.
    assert!(greets.list_panes().await.is_empty());

    // Only the silent one is counted, and as no_hello.
    let (status, text) = http_get(&server, &url, &[]).await;
    assert_eq!(status, 200);
    assert_eq!(
        sample(&text, "tilrd_client_drops_total{reason=\"no_hello\"}"),
        Some(1.0),
        "{text}"
    );
    for reason in ["superseded", "too_slow", "silent", "no_pong"] {
        assert_eq!(
            sample(
                &text,
                &format!("tilrd_client_drops_total{{reason=\"{reason}\"}}")
            ),
            Some(0.0),
            "{text}"
        );
    }
}

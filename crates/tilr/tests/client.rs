//! Use cases of `tilr` with a real tilrd: starting the server tmux-style,
//! one server for many clients, kill-server, what is found at the socket's
//! path, server commands, `tilr edit` in a pane, attaching in a terminal.
//!
//! tilrd is the one next to the tilr under test (the workspace's target
//! directory), as `tilr` finds it.

#[path = "../../tilrd/tests/common/manifest.rs"]
mod manifest;

#[path = "../../tilr-bus/tests/common/mod.rs"]
mod bus_peer;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

#[path = "../../../tests/support/server_owner.rs"]
mod server_owner;

const TILR: &str = env!("CARGO_BIN_EXE_tilr");

/// Keep destination writers out of this multithreaded test process. A
/// concurrent fork (e.g. a terminal test's pre_exec) otherwise inherits the
/// writer until exec, making a freshly copied executable ETXTBSY on Linux.
fn copy_program(source: &Path, destination: &Path) {
    let output = Command::new("/bin/cp")
        .arg(source)
        .arg(destination)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "copy {} to {}: {}",
        source.display(),
        destination.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[path = "../../../tests/support/fifo.rs"]
mod fifo;

#[cfg(target_os = "linux")]
#[test]
fn copying_a_program_does_not_leak_its_writer_into_an_unrelated_fork() {
    use std::ffi::CString;
    use std::os::unix::net::UnixStream;

    let machine = Machine::new();
    let fifo = machine.dir.join("copy.fifo");
    let name = CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: name is a NUL-terminated path, and mkfifo retains no pointers.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let source = machine.dir.join("source");
    // Larger than a Linux pipe's capacity; copying cannot finish after the
    // first byte is read. The FIFO exposes the exact open-writer window.
    let length = 4 * 1024 * 1024;
    std::fs::write(&source, vec![b'x'; length]).unwrap();
    let destination = fifo.clone();
    let copier = std::thread::spawn(move || copy_program(&source, &destination));
    let mut reader = std::fs::File::open(&fifo).unwrap();
    // SAFETY: fcntl queries an owned FIFO descriptor.
    let capacity = unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_GETPIPE_SZ) };
    assert!(capacity > 0 && (capacity as usize) < length - 1);
    reader.read_exact(&mut [0]).unwrap();

    // Positive control for the reported errno: the same inherited-writer
    // mechanism makes a regular executable busy even after its parent closes it.
    let executable = machine.dir.join("busy-program");
    copy_program(Path::new("/bin/true"), &executable);
    let writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&executable)
        .unwrap();
    let (release, held) = UnixStream::pair().unwrap();
    let held_fd = held.as_raw_fd();
    // SAFETY: the child only calls async-signal-safe read and _exit. In
    // particular it never runs Rust destructors or touches allocator locks.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        unsafe {
            let mut byte = 0u8;
            libc::read(held_fd, (&raw mut byte).cast(), 1);
            libc::_exit(0);
        }
    }
    struct HeldFork(i32, UnixStream);
    impl Drop for HeldFork {
        fn drop(&mut self) {
            let _ = self.1.write_all(b"r");
            // SAFETY: this is our own child, which exits on release.
            unsafe { libc::waitpid(self.0, std::ptr::null_mut(), 0) };
        }
    }
    let _child = HeldFork(pid, release);
    drop(held);
    let drained = std::io::copy(
        &mut (&mut reader).take((length - 1) as u64),
        &mut std::io::sink(),
    )
    .unwrap();
    assert_eq!(drained, (length - 1) as u64);
    copier.join().unwrap();
    drop(writer);
    assert_eq!(
        Command::new(&executable)
            .status()
            .unwrap_err()
            .raw_os_error(),
        Some(libc::ETXTBSY)
    );
    // SAFETY: set nonblocking on our reader so a leaked writer reports
    // WouldBlock immediately instead of hanging the test waiting for EOF.
    unsafe {
        let flags = libc::fcntl(reader.as_raw_fd(), libc::F_GETFL);
        assert_eq!(
            libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK),
            0
        );
    }
    assert_eq!(
        reader
            .read(&mut [0])
            .expect("copier left an inherited writer open"),
        0
    );
}

/// A machine of the test's own: the runtime, state and config directories
/// of a user who runs nothing yet.
struct Machine {
    owner: server_owner::Owner,
    dir: PathBuf,
    tilr: PathBuf,
}

impl Machine {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // Short: the socket's path must fit in sun_path (macOS: 103 bytes).
        let dir = PathBuf::from(format!(
            "/tmp/tilr-ct-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(
            Path::new(TILR).with_file_name("tilrd").exists(),
            "tilrd is not built next to tilr: run the tests of the workspace"
        );
        Self {
            owner: server_owner::Owner::new(&dir),
            dir,
            tilr: PathBuf::from(TILR),
        }
    }

    /// Run an installation private to this test, since update replaces both
    /// programs next to one another.
    fn install_copy(&mut self) -> PathBuf {
        let bin = self.dir.join("bin");
        std::fs::create_dir(&bin).unwrap();
        self.tilr = bin.join("tilr");
        copy_program(Path::new(TILR), &self.tilr);
        let server = bin.join("tilrd");
        copy_program(&Path::new(TILR).with_file_name("tilrd"), &server);
        server
    }

    /// Wait until the client's local server answers. The bound counts from
    /// `alive`, the first sign of life of what was launched: until then the
    /// system is still launching the executable (the first run of a new file
    /// can take seconds on macOS), which no bound on the answer covers. Each
    /// poll of that stage reads the clock, so a test drives its held launcher
    /// from it. A child that ends meanwhile is reported at once.
    fn wait_for_launch(
        &self,
        child: &mut std::process::Child,
        alive: impl Fn() -> bool,
        ready: impl Fn() -> bool,
        now: &mut impl FnMut() -> Instant,
    ) {
        let ended = |child: &mut std::process::Child| {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("tilr ended ({status}) before connecting: {}", self.log());
            }
        };
        while !alive() {
            ended(child);
            now();
            std::thread::sleep(POLL);
        }
        eventually_with_clock("the client reaches its local server", now, || {
            if ready() {
                return true;
            }
            ended(child);
            false
        });
    }

    fn attach(&self) -> Terminal {
        self.attach_with_clock(&mut Instant::now)
    }

    /// Attach, where the server's first log line is its first sign of life
    /// (`tilr` creates the log file empty before it starts `tilrd`).
    fn attach_with_clock(&self, now: &mut impl FnMut() -> Instant) -> Terminal {
        let mut terminal = Terminal::spawn(self.command(&[]));
        self.wait_for_launch(
            &mut terminal.child,
            || !self.log().is_empty(),
            || std::os::unix::net::UnixStream::connect(self.socket()).is_ok(),
            now,
        );
        terminal
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("runtime/tilrd.sock")
    }

    /// The runtime directory made beforehand, private as `tilr` makes it.
    fn make_runtime_dir(&self) -> PathBuf {
        use std::os::unix::fs::DirBuilderExt;
        let dir = self.dir.join("runtime");
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.tilr);
        command
            .args(args)
            .env("TILR_RUNTIME_DIR", self.dir.join("runtime"))
            .env("TILR_STATE_DIR", self.dir.join("state"))
            .env("TILR_CONFIG_DIR", self.dir.join("config"))
            .env("HOME", &self.dir)
            // Not the default port: the tests run at once, and next to a
            // Tilr app's server.
            .env("TILR_LISTEN", "127.0.0.1:0")
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/sh")
            .env("PS1", "$ ")
            .env("TERM", "xterm-256color")
            .env_remove("ENV")
            .env_remove("TILR_SOCKET")
            .env_remove("TILR_CONNECT")
            .env_remove("TILR_PANE")
            .env_remove("TILR_SOCK")
            .env_remove("SSH_AUTH_SOCK")
            // The tilrd it starts logs at its default level.
            .env_remove("RUST_LOG")
            .stdin(Stdio::null());
        self.owner.configure(&mut command);
        command
    }

    fn tilr(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// `tilr ARGS`, which must succeed: its stdout.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.tilr(args);
        assert!(
            output.status.success(),
            "tilr {args:?}: {}\n{}\n--- log ---\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr),
            self.log()
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// The pid of the server holding the socket's lock.
    fn server_pid(&self) -> i32 {
        let lock = tilr_proto::local::lock_path(&self.socket());
        std::fs::read_to_string(lock)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("runtime/tilrd.log")).unwrap_or_default()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.owner.close();
        if std::thread::panicking() {
            eprintln!("--- tilrd.log ---\n{}", self.log());
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Make the socket unavailable for new connections while preserving the
/// server's open listener across a reload. The path is restored on panic too.
struct HiddenSocket {
    path: PathBuf,
    hidden: PathBuf,
    restored: bool,
}

impl HiddenSocket {
    fn hide(path: PathBuf) -> Self {
        let hidden = path.with_extension("held");
        std::fs::rename(&path, &hidden).unwrap();
        Self {
            path,
            hidden,
            restored: false,
        }
    }

    fn restore(&mut self) {
        std::fs::rename(&self.hidden, &self.path).unwrap();
        self.restored = true;
    }
}

impl Drop for HiddenSocket {
    fn drop(&mut self) {
        if !self.restored {
            let _ = std::fs::rename(&self.hidden, &self.path);
        }
    }
}

fn release_archive(server: &[u8], client: &[u8]) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (name, bytes) in [("tilrd", server), ("tilr", client)] {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, name, bytes).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

/// A loopback CDN with a gate on the archive response. Receiving `requested`
/// proves the server's update command reached the archive before the test
/// blocks new connections to the local socket.
fn serve_release(root: PathBuf) -> (String, Receiver<()>, Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (requested_tx, requested) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                request.push(byte[0]);
            }
            let request = String::from_utf8_lossy(&request);
            let path = request.split(' ').nth(1).unwrap_or("/");
            if path.ends_with(".tar.gz") {
                requested_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }
            let response = match std::fs::read(root.join(path.trim_start_matches('/'))) {
                Ok(body) => (
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    ),
                    body,
                ),
                Err(_) => (
                    "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        .into(),
                    Vec::new(),
                ),
            };
            let _ = stream
                .write_all(response.0.as_bytes())
                .and_then(|()| stream.write_all(&response.1));
        }
    });
    (url, requested, release)
}

fn alive(pid: i32) -> bool {
    // SAFETY: kill with signal 0 only checks.
    if unsafe { libc::kill(pid, 0) } != 0 {
        return false;
    }
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|stat| !stat.contains(") Z "))
        .unwrap_or(true)
}

/// How long a wait lasts, and the interval of its polls.
const WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(20);

fn eventually(what: &str, done: impl FnMut() -> bool) {
    eventually_with_clock(what, &mut Instant::now, done);
}

/// [`eventually`] against a clock of the test's: the deadline is taken at
/// the first read, and every poll reads it again.
fn eventually_with_clock(
    what: &str,
    now: &mut impl FnMut() -> Instant,
    mut done: impl FnMut() -> bool,
) {
    let deadline = now() + WAIT;
    while !done() {
        assert!(now() < deadline, "{what}");
        std::thread::sleep(POLL);
    }
}

/// [`eventually`] for a message: its value, or a panic with `what`.
fn recv_with_clock<T>(messages: &Receiver<T>, what: &str, now: &mut impl FnMut() -> Instant) -> T {
    let deadline = now() + WAIT;
    loop {
        match messages.recv_timeout(POLL) {
            Ok(message) => return message,
            Err(mpsc::RecvTimeoutError::Timeout) => assert!(now() < deadline, "{what}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("{what}: sender gone"),
        }
    }
}

/// The clock of a test that holds a launcher: the first read is the real
/// time, the second releases the launcher and from then on the clock is
/// `2 * WAIT` ahead, as if the launch had taken that long. A wait whose
/// deadline was taken before the release expires; a wait started after the
/// launch got its full bound.
fn clock_releasing_the_launcher_on_the_second_read(
    mut gate: std::fs::File,
) -> impl FnMut() -> Instant {
    let mut reads = 0;
    let mut skew = Duration::ZERO;
    move || {
        reads += 1;
        if reads == 2 {
            gate.write_all(b"go\n").unwrap();
            skew = WAIT * 2;
        }
        Instant::now() + skew
    }
}

#[test]
fn version_reports_the_configured_update_channel() {
    let server_version = Command::new(Path::new(TILR).with_file_name("tilrd"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(server_version.status.success());
    let build = String::from_utf8(server_version.stdout).unwrap();
    let build = build.split_whitespace().nth(1).unwrap();
    for (config, channel) in [
        ("", "stable"),
        ("update_channel = \"stable\"\n", "stable"),
        ("update_channel = \"beta\"\n", "beta"),
    ] {
        let machine = Machine::new();
        std::fs::create_dir_all(machine.dir.join("config")).unwrap();
        std::fs::write(machine.dir.join("config/server.toml"), config).unwrap();
        let stopped = machine.ok(&["version"]);
        assert_eq!(stopped.lines().count(), 2, "{stopped}");
        assert!(stopped.contains("tilrd is not running at "), "{stopped}");
        assert!(!machine.socket().exists(), "version starts nothing");
        machine.ok(&["new", "-d"]);
        let version = machine.ok(&["version"]);
        let lines: Vec<_> = version.lines().collect();
        assert_eq!(lines.len(), 3, "{version}");
        assert!(lines[0].starts_with("tilr "), "{version}");
        assert_eq!(
            lines[1],
            format!("tilrd {build} at {}", machine.socket().display())
        );
        // Tilr.app extracts the version between these delimiters.
        assert_eq!(
            lines[1]
                .strip_prefix("tilrd ")
                .unwrap()
                .split(" at ")
                .next()
                .unwrap(),
            build
        );
        assert_eq!(lines[2], format!("tilrd update channel: {channel}"));
    }
}

#[test]
fn version_omits_the_channel_for_an_older_server() {
    let machine = Machine::new();
    let server = FakeServer::start(vec![Serve::Fully]);
    let version = machine.ok(&["--connect", &server.url, "version"]);
    let lines: Vec<_> = version.lines().collect();
    assert_eq!(lines.len(), 2, "{version}");
    assert_eq!(lines[1], format!("tilrd fake at {}", server.url));
}

#[test]
fn the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it() {
    let machine = Machine::new();
    assert!(
        machine.tilr(&["ls"]).status.code() != Some(0),
        "ls starts nothing"
    );
    let first = machine.ok(&["new", "-d"]);
    let server = machine.server_pid();
    // SAFETY: getsid has no memory-safety preconditions.
    assert_eq!(
        unsafe { libc::getsid(server) },
        server,
        "a session of its own"
    );
    let parent = Command::new("ps")
        .args(["-o", "ppid=", "-p", &server.to_string()])
        .output()
        .unwrap();
    let parent: i32 = String::from_utf8_lossy(&parent.stdout)
        .trim()
        .parse()
        .unwrap();
    assert_ne!(parent, std::process::id() as i32, "not a child of the test");

    let second = machine.ok(&["new", "-d"]);
    assert_eq!(machine.server_pid(), server, "the same server");
    let listed = machine.ok(&["ls", "-q"]);
    assert_eq!(listed, format!("{first}{second}"));
    let ps = machine.ok(&["ps"]);
    assert!(ps.contains(first.trim()) && ps.contains("PID"), "{ps}");
    let version = machine.ok(&["version"]);
    assert!(
        version.starts_with("tilr ") && version.contains("\ntilrd "),
        "{version}"
    );
    // And the TCP port, on loopback, for the Tilr app and tunnels.
    assert!(
        machine.log().contains("listening on ws://127.0.0.1:"),
        "{}",
        machine.log()
    );
}

#[test]
fn a_server_tilr_starts_goes_on_without_tcp_when_the_port_is_taken() {
    // The Tilr app's server, or another user's, holds the port.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap().to_string();
    let machine = Machine::new();
    let output = machine
        .command(&["new", "-d"])
        .env("TILR_LISTEN", &addr)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        machine.log()
    );
    let log = machine.log();
    assert!(
        log.contains(&format!("{addr} is taken")) && log.contains("serving the Unix socket only"),
        "{log}"
    );
    assert!(!log.contains("listening on ws://"), "{log}");
    assert_eq!(machine.ok(&["ls", "-q"]).lines().count(), 1);
}

#[test]
fn tilr_started_many_times_at_once_starts_one_server() {
    let machine = Machine::new();
    let children: Vec<_> = (0..6)
        .map(|_| {
            machine
                .command(&["new", "-d"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut panes = Vec::new();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        panes.push(String::from_utf8(output.stdout).unwrap());
    }
    let listed = machine.ok(&["ls", "-q"]);
    for pane in &panes {
        assert!(listed.contains(pane.as_str()), "{listed}");
    }
    let log = machine.log();
    assert_eq!(
        log.matches("Unix socket for local clients").count(),
        1,
        "{log}"
    );
    assert!(
        !log.contains("another tilrd"),
        "no second server was even started: {log}"
    );
}

#[test]
fn kill_server_ends_the_shells_and_removes_the_socket() {
    let machine = Machine::new();
    let pane = machine.ok(&["new", "-d", "--", "sleep", "1000"]);
    let server = machine.server_pid();
    let ps = machine.ok(&["ps"]);
    let pane_pid: i32 = ps
        .lines()
        .find(|line| line.starts_with(pane.trim()))
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap()
        .parse()
        .unwrap();
    machine.ok(&["kill-server"]);
    assert!(!alive(server), "the server is gone");
    assert!(!alive(pane_pid), "its pane process is gone");
    assert!(!machine.socket().exists());
    assert!(!tilr_proto::local::lock_path(&machine.socket()).exists());
    let again = machine.tilr(&["kill-server"]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("no tilrd runs"));
}

#[test]
fn kill_closes_the_named_pane_and_the_current_one() {
    let machine = Machine::new();
    let named = machine.ok(&["new", "-d", "--", "sleep", "1000"]);
    let current = machine.ok(&["new", "-d", "--", "sleep", "1000"]);
    let last = machine.ok(&["new", "-d", "--", "sleep", "1000"]);

    machine.ok(&["kill", named.trim()]);
    let remaining = machine.ok(&["ls", "-q"]);
    assert_eq!(remaining.lines().count(), 2);
    assert!(remaining.lines().any(|id| id == current.trim()));
    assert!(remaining.lines().any(|id| id == last.trim()));

    let output = machine
        .command(&["kill"])
        .env("TILR_PANE", current.trim())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(machine.ok(&["ls", "-q"]), last);
    machine.ok(&["kill", last.trim()]);
    assert_eq!(machine.ok(&["ls", "-q"]), "");

    let empty = machine.tilr(&["kill"]);
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("no panes"));
}

#[test]
fn a_socket_left_by_a_killed_server_is_replaced_by_the_next_tilr() {
    let machine = Machine::new();
    machine.ok(&["new", "-d"]);
    let server = machine.server_pid();
    // SAFETY: kill has no memory-safety preconditions.
    unsafe { libc::kill(server, libc::SIGKILL) };
    eventually("the server dies", || !alive(server));
    assert!(machine.socket().exists(), "SIGKILL leaves the socket");
    let ls = machine.tilr(&["ls"]);
    assert!(!ls.status.success(), "ls does not start a server");
    machine.ok(&["new", "-d"]);
    assert_ne!(machine.server_pid(), server);
    assert_eq!(machine.ok(&["ls", "-q"]).lines().count(), 1);
}

#[test]
fn a_file_in_the_way_is_left_alone_with_a_clear_error() {
    let machine = Machine::new();
    machine.make_runtime_dir();
    std::fs::write(machine.socket(), "keep").unwrap();
    let output = machine.tilr(&["new", "-d"]);
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("not a socket (nothing was removed)"), "{err}");
    assert_eq!(std::fs::read_to_string(machine.socket()).unwrap(), "keep");
}

#[test]
fn a_runtime_directory_open_to_others_or_a_link_is_refused_and_nothing_started() {
    use std::os::unix::fs::PermissionsExt;
    let machine = Machine::new();
    let runtime = machine.make_runtime_dir();
    let refused = |what: &str| {
        for args in [&["new", "-d"][..], &["ls"], &["kill-server"]] {
            let output = machine.tilr(args);
            assert!(!output.status.success(), "tilr {args:?}");
            let err = String::from_utf8_lossy(&output.stderr);
            assert!(err.contains(what), "tilr {args:?}: {err}");
            assert!(err.contains(&runtime.display().to_string()), "{err}");
        }
        assert!(!machine.socket().exists(), "no server was started");
        assert!(machine.log().is_empty(), "no server was started");
    };

    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
    refused("open to other users (mode 0755)");
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o770)).unwrap();
    refused("open to other users (mode 0770)");

    // A link to a private directory, which another user could repoint.
    let real = machine.dir.join("real");
    std::fs::rename(&runtime, &real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&real, &runtime).unwrap();
    refused("is a symbolic link");
    assert_eq!(
        std::fs::read_dir(&real).unwrap().count(),
        0,
        "nothing made there"
    );

    // Private again: it works.
    std::fs::remove_file(&runtime).unwrap();
    std::fs::rename(&real, &runtime).unwrap();
    machine.ok(&["new", "-d"]);
}

#[test]
fn a_symlinked_lock_file_is_refused() {
    let machine = Machine::new();
    let runtime = machine.make_runtime_dir();
    let target = machine.dir.join("elsewhere");
    std::fs::write(&target, "keep").unwrap();
    std::os::unix::fs::symlink(&target, runtime.join("tilrd.sock.lock")).unwrap();
    let output = machine.tilr(&["new", "-d"]);
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("tilrd.sock.lock"), "{err}");
    assert!(err.contains("symbolic link is not followed"), "{err}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    assert!(!machine.socket().exists(), "no server was started");

    // The log too: a link there is not written through.
    std::fs::remove_file(runtime.join("tilrd.sock.lock")).unwrap();
    std::os::unix::fs::symlink(&target, runtime.join("tilrd.log")).unwrap();
    let output = machine.tilr(&["new", "-d"]);
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("tilrd.log"), "{err}");
    assert!(err.contains("symbolic link is not followed"), "{err}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
}

#[test]
fn a_socket_path_too_long_is_a_clear_error() {
    let machine = Machine::new();
    let long = machine.dir.join("x".repeat(120)).join("tilrd.sock");
    let output = machine.tilr(&["--socket", long.to_str().unwrap(), "new", "-d"]);
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("longer than a Unix socket's"), "{err}");
}

#[test]
fn server_commands_run_in_the_server() {
    let machine = Machine::new();
    let token = machine.ok(&["token"]);
    assert_eq!(
        token,
        std::fs::read_to_string(machine.dir.join("state/token")).unwrap()
    );
    let status = machine.ok(&["cloud", "status"]);
    assert!(status.contains("tilr cloud login"), "{status}");
    let remote = machine.tilr(&["--connect", "ws://127.0.0.1:9", "token"]);
    assert!(!remote.status.success());
}

/// A fresh staged path can wait for macOS launch assessment before main.
/// The updater's existing confirmation follows both staged --version checks
/// and installation. Wait for that event without a launch deadline, then
/// start the bounded reload observation. Preserve all stdout, including any
/// bytes the reader buffered beyond the confirmation.
fn observe_reload_after_install(stdout: &mut impl BufRead, observe: impl FnOnce()) -> Vec<u8> {
    let mut captured = Vec::new();
    loop {
        let start = captured.len();
        let read = stdout.read_until(b'\n', &mut captured).unwrap();
        assert_ne!(
            read,
            0,
            "updater closed stdout before installation: {}",
            String::from_utf8_lossy(&captured)
        );
        if captured[start..].starts_with(b"updated ") {
            break;
        }
    }
    observe();
    captured
}

#[test]
fn reload_observation_waits_for_install_confirmation() {
    use std::cell::Cell;

    // Each read is a controlled updater event. No elapsed time can substitute
    // for the second event: until it arrives the staged launch is unfinished.
    struct UpdateOutput<'a>(&'a Cell<usize>);
    impl Read for UpdateOutput<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let event: &[u8] = match self.0.get() {
                0 => b"downloading tilr 9.9.9-test\n",
                1 => b"updated old -> new: /bin\na running server reloads itself\n",
                _ => return Ok(0),
            };
            assert!(buf.len() >= event.len());
            buf[..event.len()].copy_from_slice(event);
            self.0.set(self.0.get() + 1);
            Ok(event.len())
        }
    }
    let events = Cell::new(0);
    let observed = Cell::new(false);
    let mut stdout = BufReader::new(UpdateOutput(&events));
    let mut captured = observe_reload_after_install(&mut stdout, || {
        assert_eq!(events.get(), 2, "both staged launches must finish first");
        observed.set(true);
    });
    assert!(observed.get());
    stdout.read_to_end(&mut captured).unwrap();
    assert_eq!(
        captured,
        b"downloading tilr 9.9.9-test\nupdated old -> new: /bin\na running server reloads itself\n"
    );
}

#[test]
fn tilr_update_runs_the_update_in_the_local_server_and_waits_for_the_reload() {
    update_in_the_local_server(false);
}

#[test]
fn a_held_launch_of_tilr_update_does_not_use_up_the_wait_for_the_release_request() {
    update_in_the_local_server(true);
}

fn update_in_the_local_server(hold_launch: bool) {
    let mut machine = Machine::new();
    let server_exe = machine.install_copy();
    machine.ok(&["new", "-d"]);
    let server_pid = machine.server_pid();

    let version_output = Command::new(&server_exe)
        .env_remove("RUST_LOG")
        .arg("--version")
        .output()
        .unwrap();
    assert!(version_output.status.success());
    let version_line = String::from_utf8(version_output.stdout).unwrap();
    let mut words = version_line.split_whitespace();
    assert_eq!(words.next(), Some("tilrd"));
    let version = words.next().unwrap();
    let platform = words.next().unwrap().trim_matches(['(', ')']);

    let mut updated_server = std::fs::read(&server_exe).unwrap();
    updated_server.push(0); // A different executable that reports the same test build version.
    let installed_client = std::fs::read(&machine.tilr).unwrap();
    let archive = release_archive(&updated_server, &installed_client);
    let cdn_dir = machine.dir.join("cdn");
    let release_name = format!("tilr-9.9.9-test-{platform}.tar.gz");
    let archive_path = cdn_dir.join("releases/9.9.9-test").join(&release_name);
    std::fs::create_dir_all(archive_path.parent().unwrap()).unwrap();
    std::fs::write(&archive_path, &archive).unwrap();
    let checksum: String = Sha256::digest(&archive)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    std::fs::write(
        archive_path.with_file_name(format!("{release_name}.sha256")),
        format!("{checksum}  {release_name}\n"),
    )
    .unwrap();
    let latest = cdn_dir.join("releases").join(platform);
    std::fs::create_dir_all(&latest).unwrap();
    manifest::write_manifest(&cdn_dir, platform, "9.9.9-test", "latest", &checksum);
    std::fs::write(latest.join("latest"), "9.9.9-test\n").unwrap();
    let (cdn, requested, send_archive) = serve_release(cdn_dir);

    let remote = machine.tilr(&["--connect", "ws://127.0.0.1:9", "update", "--cdn", &cdn]);
    assert!(!remote.status.success());
    assert!(
        String::from_utf8_lossy(&remote.stderr)
            .contains("server commands run in the local tilrd; on another machine, run tilr there")
    );

    let mut held_clock = hold_launch.then(|| {
        let program = machine.dir.join("bin/tilr-update");
        let gate = fifo::held_launcher(&program, &machine.tilr);
        machine.tilr = program;
        clock_releasing_the_launcher_on_the_second_read(gate)
    });
    let mut now = || {
        held_clock
            .as_mut()
            .map_or_else(Instant::now, |clock| clock())
    };
    let mut update = machine
        .command(&["update", "--cdn", &cdn])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let client = format!("unix (pid {})", update.id());
    // The connection's log line is the update's first sign of life and the
    // answer of the server in one: the launch has no bound but its end.
    let connected = || machine.log().contains(&client);
    machine.wait_for_launch(&mut update, connected, connected, &mut now);
    recv_with_clock(
        &requested,
        "the local server requests the release archive",
        &mut now,
    );
    let mut hidden = HiddenSocket::hide(machine.socket());
    send_archive.send(()).unwrap();
    let mut stdout = BufReader::new(update.stdout.take().unwrap());
    let mut captured_stdout = observe_reload_after_install(&mut stdout, || {
        eventually("the updated server resumes after reload", || {
            machine.log().contains("resumed after reload with")
        });
    });
    assert!(
        update.try_wait().unwrap().is_none(),
        "tilr update waits for a connection to the reloaded server"
    );
    hidden.restore();
    stdout.read_to_end(&mut captured_stdout).unwrap();
    let mut output = update.wait_with_output().unwrap();
    output.stdout = captured_stdout;
    assert!(
        output.status.success(),
        "tilr update: {output:?}\n--- server log ---\n{}",
        machine.log()
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(&format!("tilrd {version} is running")),
        "{output:?}"
    );
    assert_eq!(machine.server_pid(), server_pid);
    assert_eq!(std::fs::read(&server_exe).unwrap(), updated_server);
}

#[test]
fn tilr_edit_in_a_pane_asks_the_server_of_the_pane() {
    let machine = Machine::new();
    let sock = machine.dir.join("host.sock");
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        (&stream)
            .write_all(b"{\"ok\":true,\"clients\":1}\n")
            .unwrap();
        line
    });
    let output = machine
        .command(&["edit", "notes.md"])
        .env("TILR_PANE", "pane-1")
        .env("TILR_SOCK", &sock)
        .current_dir(&machine.dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let request: serde_json::Value = serde_json::from_str(&server.join().unwrap()).unwrap();
    assert_eq!(request["pane_id"], "pane-1");
    assert_eq!(request["kind"], "file");
    let path = std::fs::canonicalize(&machine.dir)
        .unwrap()
        .join("notes.md");
    let given = PathBuf::from(request["path"].as_str().unwrap());
    assert_eq!(
        std::fs::canonicalize(given.parent().unwrap())
            .unwrap()
            .join("notes.md"),
        path
    );
}

/// A terminal: the master side of a pty whose slave is a session's
/// controlling terminal.
struct Terminal {
    master: std::fs::File,
    child: std::process::Child,
    seen: String,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            // SAFETY: pre_exec established this child's private process group.
            // Kill the group before reaping, while its leader's PID is still owned.
            unsafe {
                libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL);
            }
            // Cleanup must also be safe during panic unwind.
            let _ = self.child.wait();
        }
    }
}

fn open_test_pty() -> (OwnedFd, std::fs::File) {
    use std::os::unix::fs::OpenOptionsExt;

    // Allocate close-on-exec atomically: another test may fork at any point.
    // SAFETY: posix_openpt takes flags only and returns a new owned fd.
    let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    assert!(master >= 0, "{}", std::io::Error::last_os_error());
    // SAFETY: master is a newly allocated descriptor.
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    // SAFETY: grantpt/unlockpt operate on our owned PTY master.
    assert_eq!(unsafe { libc::grantpt(master.as_raw_fd()) }, 0);
    assert_eq!(unsafe { libc::unlockpt(master.as_raw_fd()) }, 0);
    let mut name = [0 as libc::c_char; 128];
    #[cfg(target_os = "macos")]
    // SAFETY: TIOCPTYGNAME writes at most 128 bytes to the supplied buffer.
    let named = unsafe {
        libc::ioctl(
            master.as_raw_fd(),
            libc::TIOCPTYGNAME as _,
            name.as_mut_ptr(),
        )
    };
    #[cfg(target_os = "linux")]
    // SAFETY: name is a writable buffer with the given size.
    let named = unsafe { libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len()) };
    assert_eq!(named, 0);
    // SAFETY: the successful name query wrote a NUL-terminated path.
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    use std::os::unix::ffi::OsStrExt;
    // Rust's file opens set CLOEXEC atomically, including for the slave.
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(std::ffi::OsStr::from_bytes(name.to_bytes()))
        .unwrap();
    let size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: ioctl reads a valid winsize on our PTY.
    assert_eq!(
        unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) },
        0
    );
    (master, slave)
}

impl Terminal {
    fn spawn(mut command: Command) -> Self {
        let (master, slave) = open_test_pty();
        command
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        // SAFETY: setsid and ioctl are async-signal-safe.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        let master = std::fs::File::from(master);
        // SAFETY: fcntl on our own descriptor.
        unsafe {
            let flags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        Self {
            master,
            child,
            seen: String::new(),
        }
    }

    fn read(&mut self) {
        let mut buf = [0u8; 65536];
        while let Ok(n) = self.master.read(&mut buf) {
            if n == 0 {
                break;
            }
            self.seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    }

    fn write(&mut self, text: &str) {
        self.master.write_all(text.as_bytes()).unwrap();
    }

    /// Whether the terminal is in canonical mode with echo, as `stty -a`
    /// says `icanon` and `echo`. Read on the master: once the session's
    /// leader is gone the slave descriptors are revoked (macOS).
    fn cooked(&self) -> bool {
        // SAFETY: tcgetattr writes the termios it is given.
        let mut modes: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::tcgetattr(self.master.as_raw_fd(), &raw mut modes) },
            0,
            "{}",
            std::io::Error::last_os_error()
        );
        let wanted = libc::ICANON | libc::ECHO;
        modes.c_lflag & wanted == wanted
    }

    fn expect(&mut self, what: &str) {
        self.expect_with_clock(what, &mut Instant::now);
    }

    fn expect_with_clock(&mut self, what: &str, now: &mut impl FnMut() -> Instant) {
        let deadline = now() + WAIT;
        loop {
            self.read();
            if self.seen.contains(what) {
                return;
            }
            assert!(
                now() < deadline,
                "no {what:?} on the terminal: {:?}",
                &self.seen[self.seen.len().saturating_sub(2000)..]
            );
            std::thread::sleep(POLL);
        }
    }
}

#[test]
fn attached_in_a_terminal_it_types_reconnects_after_a_reload_and_detaches() {
    let machine = Machine::new();
    let mut terminal = machine.attach();
    terminal.write("echo \"one-$((40+2))\"\r");
    terminal.expect("one-42");
    // The server reloads (as an update makes it): the client comes back by
    // itself, to the same shell.
    let server = machine.server_pid();
    // SAFETY: kill has no memory-safety preconditions.
    unsafe { libc::kill(server, libc::SIGUSR1) };
    eventually("the server reloads", || {
        machine.log().contains("resumed after reload")
    });
    // A single command must survive even if the client is still reconnecting.
    terminal.write("echo \"two-$((40+3))\"\r");
    terminal.expect("two-43");
    assert_eq!(machine.server_pid(), server);
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    let status = terminal.child.wait().unwrap();
    assert!(status.success());
    // Still there for the next tilr.
    assert_eq!(machine.ok(&["ls", "-q"]).lines().count(), 1);
}

/// A WebSocket of the test's own to the machine's server, said `Hello` as
/// `client_id` (empty: none).
async fn connect_as(machine: &Machine, client_id: &str) -> tilr_bus::Bus {
    tilr_bus::Bus::connect(
        tilr_bus::Transport::UnixWebSocket {
            path: machine.socket(),
            credential: None,
            origin: None,
        },
        tilr_bus::ConnectOptions::new("test").client_id(client_id),
    )
    .await
    .unwrap()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// The client id of the tilr viewing the machine's one pane.
fn viewer_id(machine: &Machine) -> String {
    runtime().block_on(bus_peer::within(async {
        let bus = connect_as(machine, "").await;
        let mut changes = bus.subscribe("pane.changed").await.unwrap();
        loop {
            let list: tilr_bus::pane::ListReply = bus
                .call_typed(
                    "pane.list",
                    &tilr_bus::pane::ListRequest {},
                    Default::default(),
                )
                .await
                .unwrap();
            if let Some(viewer) = list
                .panes
                .iter()
                .flat_map(|pane| &pane.viewed_by)
                .find(|viewer| viewer.client_name == "tilr")
            {
                assert!(!viewer.client_id.is_empty());
                return viewer.client_id.clone();
            }
            changes.next().await.expect("waiting for the viewer");
        }
    }))
}

#[test]
fn a_held_server_launch_does_not_use_up_the_wait_for_the_first_answer() {
    let mut machine = Machine::new();
    let bin = machine.dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    machine.tilr = bin.join("tilr");
    match std::fs::hard_link(TILR, &machine.tilr) {
        Ok(()) => {}
        // The target directory is on another volume.
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            copy_program(Path::new(TILR), &machine.tilr);
        }
        Err(error) => panic!("link {TILR} to {}: {error}", machine.tilr.display()),
    }
    let gate = fifo::held_launcher(&bin.join("tilrd"), &Path::new(TILR).with_file_name("tilrd"));
    let mut now = clock_releasing_the_launcher_on_the_second_read(gate);
    let mut terminal = machine.attach_with_clock(&mut now);
    terminal.write("echo \"one-$((40+2))\"\r");
    terminal.expect_with_clock("one-42", &mut now);
}

#[test]
fn reconnects_say_the_same_client_id() {
    let machine = Machine::new();
    let mut terminal = machine.attach();
    terminal.write("echo \"client-id-$((40+2))\"\r");
    terminal.expect("client-id-42");
    let before = viewer_id(&machine);

    // The test causes the reload, then asks the replacement server who
    // views the pane. Its answer proves that tilr has reconnected.
    let server = machine.server_pid();
    // SAFETY: kill has no memory-safety preconditions.
    assert_eq!(unsafe { libc::kill(server, libc::SIGUSR1) }, 0);
    eventually("the server resumes after reload", || {
        machine.log().contains("resumed after reload")
    });
    assert_eq!(viewer_id(&machine), before);

    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    assert!(terminal.child.wait().unwrap().success());
}

#[test]
fn an_attach_superseded_by_its_own_client_id_ends() {
    let machine = Machine::new();
    let mut terminal = machine.attach();
    terminal.write("echo \"one-$((40+2))\"\r");
    terminal.expect("one-42");
    let id = viewer_id(&machine);
    // Another connection says Hello as this tilr, on the same socket: the
    // server lets tilr's go as superseded, and tilr does not take the pane
    // back.
    let runtime = runtime();
    let _newer = runtime.block_on(connect_as(&machine, &id));
    terminal.expect("[superseded by another connection of this client]");
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        terminal.read();
        if let Some(status) = terminal.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "tilr goes on after superseded");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{status:?}");
    assert!(terminal.cooked(), "the terminal restored");
    assert!(
        !terminal.seen.contains("reconnecting"),
        "no reconnect: {:?}",
        &terminal.seen[terminal.seen.len().saturating_sub(2000)..]
    );
    assert_eq!(
        machine
            .log()
            .lines()
            .filter(|line| line.contains("tilrd::bus") && line.contains("superseded"))
            .count(),
        1,
        "superseded once:\n{}",
        machine.log()
    );
    assert_eq!(
        machine.ok(&["ls", "-q"]).lines().count(),
        1,
        "the pane goes on"
    );
}

#[test]
fn a_terminated_attach_restores_the_terminal() {
    use std::os::unix::process::ExitStatusExt;
    let machine = Machine::new();
    let mut terminal = machine.attach();
    terminal.write("echo \"one-$((40+2))\"\r");
    terminal.expect("one-42");
    assert!(!terminal.cooked(), "raw while attached");
    // Whatever tilr was still drawing, read: a terminal reads as it comes.
    std::thread::sleep(Duration::from_millis(300));
    terminal.read();
    let seen = terminal.seen.len();
    // SAFETY: kill has no memory-safety preconditions.
    unsafe { libc::kill(terminal.child.id() as i32, libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        terminal.read();
        if let Some(status) = terminal.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "tilr goes on after SIGTERM");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.signal(), Some(libc::SIGTERM), "{status:?}");
    assert!(terminal.cooked(), "icanon and echo again");
    terminal.read();
    let after = &terminal.seen[seen..];
    assert!(
        after.contains("\x1b[?25h") && after.contains("\x1b[?1049l"),
        "cursor shown, main screen: {after:?}"
    );
    assert!(!after.contains("detached"), "nothing printed: {after:?}");
    assert_eq!(
        machine.ok(&["ls", "-q"]).lines().count(),
        1,
        "the pane goes on"
    );
}

/// The pane a [`FakeServer`] has.
const FAKE_PANE: &str = "fake-pane-0123456789";

/// How a [`FakeServer`] serves one connection.
#[derive(Clone, Copy)]
enum Serve {
    /// Hello, the pane list, a frame on Subscribe; then it closes.
    ThenClose,
    GoneOnResize,
    SupersedeOnSubscribe,
    DisconnectOnSubscribe,
    /// Close after receiving a key, before acknowledging it.
    CloseOnKey,
    /// Report that the first key was applied before its reply was lost.
    Applied,
    /// Hello, then it closes on `ListPanes` without answering.
    CloseOnListPanes,
    /// Hello and the pane list, then it closes on Subscribe without a frame.
    CloseOnSubscribe,
    /// Accepts and says nothing, not even the WebSocket handshake.
    Silent,
    /// Keep the connection open but never acknowledge keys.
    WithoutKeyAck,
    /// Everything, for as long as the client stays.
    Fully,
}

/// A stand-in for tilrd on a TCP port: its connections served in turn as
/// `script` says, the last way for any after that.
struct FakeServer {
    url: String,
    accepted: std::sync::Arc<AtomicU32>,
    /// When it accepted each connection, in order.
    accepted_at: std::sync::mpsc::Receiver<Instant>,
    /// The text of the keys it was sent.
    keys: std::sync::mpsc::Receiver<String>,
    subscriptions: std::sync::mpsc::Receiver<(usize, u32, u32)>,
    finalized: std::sync::mpsc::Receiver<()>,
}

impl FakeServer {
    fn start(script: Vec<Serve>) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let accepted = std::sync::Arc::new(AtomicU32::new(0));
        let (key_tx, keys) = std::sync::mpsc::channel();
        let (size_tx, subscriptions) = std::sync::mpsc::channel();
        let (finalize_tx, finalized) = std::sync::mpsc::channel();
        let (at_tx, accepted_at) = std::sync::mpsc::channel();
        let counter = accepted.clone();
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            runtime().block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                for n in 0..usize::MAX {
                    let serve = script[n.min(script.len() - 1)];
                    if matches!(serve, Serve::Silent) {
                        let (mut socket, _) = listener.accept().await.unwrap();
                        counter.fetch_add(1, Ordering::SeqCst);
                        tokio::spawn(async move {
                            let _ = tokio::io::copy(&mut socket, &mut tokio::io::sink()).await;
                        });
                        continue;
                    }
                    let peer = bus_peer::Peer::accept_ws(&listener).await;
                    let _ = at_tx.send(Instant::now());
                    counter.fetch_add(1, Ordering::SeqCst);
                    let keys = key_tx.clone();
                    let sizes = size_tx.clone();
                    let finalized = finalize_tx.clone();
                    tokio::spawn(async move {
                        fake_connection(peer, serve, n + 1, &keys, &sizes, &finalized).await
                    });
                }
            })
        });
        Self {
            url,
            accepted,
            accepted_at,
            keys,
            subscriptions,
            finalized,
        }
    }

    fn accepted(&self) -> u32 {
        self.accepted.load(Ordering::SeqCst)
    }
}

async fn fake_connection(
    mut peer: bus_peer::Peer,
    serve: Serve,
    number: usize,
    keys: &Sender<String>,
    sizes: &Sender<(usize, u32, u32)>,
    finalized: &Sender<()>,
) {
    use prost::Message;
    use tilr_bus::{
        bus::{self, envelope::Msg},
        pane::*,
        server,
    };
    let hello = peer.greet(bus_peer::ack("owner")).await;
    assert_eq!(hello.client_name, "tilr");
    let (mut cols, mut rows) = (132, 43);
    let mut output_id = None;
    while let Some(envelope) = peer.try_recv().await {
        let (id, payload) = match envelope.msg.unwrap() {
            Msg::Subscribe(_) if matches!(serve, Serve::SupersedeOnSubscribe) => {
                peer.close_ws(
                    tilr_bus::close::SUPERSEDED,
                    tilr_bus::close::SUPERSEDED_REASON,
                )
                .await;
                return;
            }
            Msg::Subscribe(_) if matches!(serve, Serve::DisconnectOnSubscribe) => return,
            Msg::Subscribe(sub) => (sub.id, Vec::new()),
            Msg::Credit(credit)
                if matches!(serve, Serve::ThenClose) && Some(credit.id) == output_id =>
            {
                return;
            }
            Msg::Call(call) => (
                call.id,
                match call.method.as_str() {
                    "server.info" => server::InfoReply {
                        server_version: "fake".into(),
                        ..Default::default()
                    }
                    .encode_to_vec(),
                    "pane.list" if matches!(serve, Serve::CloseOnListPanes) => return,
                    "pane.list" => ListReply {
                        panes: vec![PaneInfo {
                            pane_id: FAKE_PANE.into(),
                            cols: 80,
                            rows: 24,
                            ..Default::default()
                        }],
                    }
                    .encode_to_vec(),
                    "pane.applied" if matches!(serve, Serve::Applied) => AppliedReply {
                        applied: vec![InputAck {
                            pane_id: FAKE_PANE.into(),
                            seq: 1,
                        }],
                    }
                    .encode_to_vec(),
                    "pane.applied" => AppliedReply::default().encode_to_vec(),
                    "pane.input_finalize" => {
                        let _ = finalized.send(());
                        Vec::new()
                    }
                    "pane.resize" if matches!(serve, Serve::GoneOnResize) => {
                        peer.send(Msg::Reply(bus::Reply {
                            id: call.id,
                            result: Some(bus::reply::Result::Error(bus::Error {
                                code: tilr_bus::codes::NOT_FOUND.into(),
                                message: "pane exited".into(),
                            })),
                            ..Default::default()
                        }))
                        .await;
                        continue;
                    }
                    "pane.resize" => {
                        let size = ResizeRequest::decode(call.payload).unwrap();
                        (cols, rows) = (size.cols, size.rows);
                        InputAck {
                            pane_id: size.pane_id,
                            seq: size.input_seq,
                        }
                        .encode_to_vec()
                    }
                    "pane.output" if matches!(serve, Serve::CloseOnSubscribe) => return,
                    "pane.output" => {
                        assert_eq!(call.window, 4 << 20);
                        output_id = Some(call.id);
                        let _ = sizes.send((number, cols, rows));
                        let frame = Frame {
                            pane_id: FAKE_PANE.into(),
                            full: true,
                            cols: 80,
                            rows: 24,
                            changed: vec![Row {
                                y: 0,
                                runs: vec![Run {
                                    text: format!("fake screen {number}"),
                                    ..Default::default()
                                }],
                            }],
                            ..Default::default()
                        };
                        let output = PaneOutput {
                            output: Some(pane_output::Output::Frame(Box::new(frame))),
                        };
                        peer.send(Msg::Chunk(bus::Chunk {
                            id: call.id,
                            payload: output.encode_to_vec().into(),
                            ..Default::default()
                        }))
                        .await;
                        continue;
                    }
                    "pane.input" => {
                        let input = InputRequest::decode(call.payload).unwrap();
                        let Some(input_request::Input::Key(key)) = input.input else {
                            panic!("expected a key")
                        };
                        let _ = keys.send(key.text);
                        if matches!(serve, Serve::CloseOnKey) {
                            return;
                        }
                        if matches!(serve, Serve::WithoutKeyAck) {
                            continue;
                        }
                        InputAck {
                            pane_id: input.pane_id,
                            seq: input.input_seq,
                        }
                        .encode_to_vec()
                    }
                    other => panic!("unexpected method {other}"),
                },
            ),
            _ => continue,
        };
        peer.send(Msg::Reply(bus::Reply {
            id,
            result: Some(bus::reply::Result::Payload(payload.into())),
            ..Default::default()
        }))
        .await;
    }
}

/// `tilr attach` of the fake server's pane, in a terminal.
fn start_fake_attach(machine: &Machine, server: &FakeServer) -> Terminal {
    let mut command = machine.command(&[
        "--connect",
        &server.url,
        "--token",
        "fake-token",
        "attach",
        FAKE_PANE,
    ]);
    command.env_remove("TILR_TOKEN");
    Terminal::spawn(command)
}

fn attach_to_fake(machine: &Machine, server: &FakeServer) -> Terminal {
    let mut terminal = start_fake_attach(machine, server);
    terminal.expect("fake screen 1");
    terminal
}

// @spec tilr-cli/how-an-attach-ends
#[test]
fn initial_attach_handles_a_missing_pane_or_superseded_connection() {
    let machine = Machine::new();
    for (serve, message) in [
        (Serve::GoneOnResize, "[pane fake-pan is gone]"),
        (
            Serve::SupersedeOnSubscribe,
            "[superseded by another connection of this client]",
        ),
    ] {
        let server = FakeServer::start(vec![serve]);
        let mut terminal = start_fake_attach(&machine, &server);
        terminal.expect(message);
        assert!(terminal.child.wait().unwrap().success());
        assert_eq!(server.accepted(), 1);
    }
}

// @spec tilr-cli/reconnect-while-attached
#[test]
fn initial_attach_reconnects_if_the_subscription_is_interrupted() {
    let machine = Machine::new();
    let server = FakeServer::start(vec![Serve::DisconnectOnSubscribe, Serve::Fully]);
    let mut terminal = start_fake_attach(&machine, &server);
    terminal.expect("fake screen 2");
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    assert!(terminal.child.wait().unwrap().success());
}

// @spec test-client-lifetime/test-owned-client-lifetime
#[test]
fn terminal_drop_reaps_its_client_even_during_panic() {
    let machine = Machine::new();
    for panicking in [false, true] {
        let server = FakeServer::start(vec![Serve::Fully]);
        let terminal = attach_to_fake(&machine, &server);
        let pid = terminal.child.id() as libc::pid_t;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _terminal = terminal;
            if panicking {
                panic!("controlled terminal test panic");
            }
        }));
        assert_eq!(result.is_err(), panicking);
        let mut status = 0;
        // SAFETY: this is the exact direct child started above.
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        let error = std::io::Error::last_os_error().raw_os_error();
        if waited == 0 {
            // Keep the regression itself from leaking on the unfixed harness.
            // SAFETY: waitpid just confirmed our child still exists.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
                libc::waitpid(pid, &mut status, 0);
            }
        }
        assert_eq!(
            (waited, error),
            (-1, Some(libc::ECHILD)),
            "client was not reaped (panic={panicking})"
        );
    }
}

fn wait_for_probe_exit(child: &mut std::process::Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::park_timeout(remaining.min(Duration::from_millis(10)));
    }
}

fn read_probe_output(mut pipe: impl Read + AsRawFd) -> Vec<u8> {
    let fd = pipe.as_raw_fd();
    // SAFETY: both fcntl calls operate on the pipe owned by this function.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    assert_ne!(flags, -1, "{}", std::io::Error::last_os_error());
    assert_eq!(
        unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    let mut bytes = Vec::new();
    if let Err(error) = pipe.read_to_end(&mut bytes) {
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock, "{error}");
    }
    bytes
}

fn finish_probe(mut child: std::process::Child, timeout: Duration) -> (bool, Output) {
    let timed_out = !wait_for_probe_exit(&mut child, timeout);
    if timed_out {
        // SAFETY: the probe owns a private process group, and its leader has
        // not been reaped. Kill the group before releasing that PID.
        let result = unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
        if result == -1 {
            let error = std::io::Error::last_os_error();
            assert_eq!(
                error.raw_os_error(),
                Some(libc::ESRCH),
                "kill probe: {error}"
            );
        }
        assert!(
            wait_for_probe_exit(&mut child, Duration::from_secs(2)),
            "probe did not exit after SIGKILL"
        );
    }
    // try_wait has reaped the probe, so all of its output is available.
    // Avoid waiting for EOF: on macOS, a concurrent fork can inherit a pipe
    // writer before Rust sets CLOEXEC.
    let output = Output {
        status: child.wait().unwrap(),
        stdout: read_probe_output(child.stdout.take().unwrap()),
        stderr: read_probe_output(child.stderr.take().unwrap()),
    };
    (timed_out, output)
}

// @spec test-client-lifetime/test-owned-client-lifetime
#[test]
fn terminal_children_do_not_inherit_pty_descriptors() {
    // Keep both sets of descriptors live across exec, as when another test
    // terminal exists. A probe with a controlling terminal can hang on exit
    // on macOS if it inherits its own master.
    let _other_pty = open_test_pty();
    let _probe_pty = open_test_pty();
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        r#"for fd in /dev/fd/*; do
case "$fd" in /dev/fd/[012]) continue ;; esac
if test -t "${fd##*/}"; then echo "inherited tty: $fd"; exit 1; fi
done"#,
    ]);
    let probe = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (timed_out, output) = finish_probe(probe, Duration::from_secs(5));
    assert!(
        !timed_out && output.status.success(),
        "PTY descriptor probe {}: {}{}",
        if timed_out { "timed out" } else { "failed" },
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn hung_pty_descriptor_probe_is_killed_and_reaped() {
    use std::os::unix::process::ExitStatusExt;

    let probe = Command::new("/bin/sh")
        .args(["-c", "printf 'probe ready\n'; IFS= read -r line"])
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = probe.id() as libc::pid_t;
    let mut ready = libc::pollfd {
        fd: probe.stdout.as_ref().unwrap().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll is given one initialized descriptor owned by the probe handle.
    let polled = unsafe { libc::poll(&raw mut ready, 1, 5000) };
    // Keep the stdin writer in Child so the read cannot complete before SIGKILL.
    let (timed_out, output) = finish_probe(probe, Duration::from_millis(100));
    assert_eq!(polled, 1, "probe never became ready: {output:?}");
    assert!(timed_out, "probe exited before its deadline: {output:?}");
    assert_eq!(output.stdout, b"probe ready\n");
    assert_eq!(output.status.signal(), Some(libc::SIGKILL));

    let mut status = 0;
    // SAFETY: waitpid writes to a valid status pointer for this exact child PID.
    let waited = unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) };
    assert_eq!(
        (waited, std::io::Error::last_os_error().raw_os_error()),
        (-1, Some(libc::ECHILD)),
        "probe was not reaped"
    );
}

// @spec protocol/input-delivery-identities-have-a-bounded-lifetime
#[test]
fn normal_detach_finalizes_its_acknowledged_input() {
    let machine = Machine::new();
    let server = FakeServer::start(vec![Serve::Fully]);
    let mut terminal = attach_to_fake(&machine, &server);
    terminal.write("x\x1dd");
    assert_eq!(
        server.keys.recv_timeout(Duration::from_secs(15)).unwrap(),
        "x"
    );
    server
        .finalized
        .recv_timeout(Duration::from_secs(15))
        .expect("detach did not finalize its input session");
    terminal.expect("[detached from pane");
    assert!(terminal.child.wait().unwrap().success());
}

#[test]
fn an_error_right_after_a_reconnect_is_retried() {
    let machine = Machine::new();
    let server = FakeServer::start(vec![
        Serve::ThenClose,
        Serve::CloseOnListPanes,
        Serve::Fully,
    ]);
    let mut terminal = attach_to_fake(&machine, &server);
    // The second connection is lost before the pane list comes: another
    // attempt, not the end. The status line says so a second time (the
    // terminal cuts it at 80 columns, before the attempt's number).
    terminal.expect("fake screen 3");
    assert_eq!(
        terminal.seen.matches("tilr: disconnected (").count(),
        2,
        "{:?}",
        terminal.seen
    );
    terminal.write("x");
    let key = server.keys.recv_timeout(Duration::from_secs(15)).unwrap();
    assert_eq!(key, "x");
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    assert!(terminal.child.wait().unwrap().success());
    assert_eq!(server.accepted(), 3);
}

// @spec tilr-cli/reconnect-backoff-reset
#[test]
fn a_server_closing_on_subscribe_is_retried_with_backoff() {
    let machine = Machine::new();
    let mut script = vec![Serve::ThenClose];
    script.extend([Serve::CloseOnSubscribe; 4]);
    script.extend([Serve::ThenClose, Serve::CloseOnSubscribe, Serve::Fully]);
    let server = FakeServer::start(script);
    let mut terminal = attach_to_fake(&machine, &server);
    terminal.expect("fake screen 6");
    let at: Vec<Instant> = server.accepted_at.try_iter().collect();
    assert!(at.len() >= 6, "{} connections", at.len());
    // No frame came on connections 2 to 5, so each loss is a failed attempt:
    // the waits after them double from 0.1 s. A wait only adds to a gap.
    for (n, wait_ms) in [(2, 100), (3, 200), (4, 400), (5, 800)] {
        let gap = at[n] - at[n - 1];
        assert!(
            gap >= Duration::from_millis(wait_ms),
            "connection {} came {gap:?} after the one before",
            n + 1
        );
    }
    // The same attempt counter as refused connections, not reset in between.
    assert!(
        terminal.seen.contains("reconnecting… (attempt 4;"),
        "{:?}",
        terminal.seen
    );
    // Connection 6 sent a frame, so the counter starts again: the loss on
    // Subscribe of connection 7 is attempt 1.
    terminal.expect("fake screen 8");
    let served = terminal.seen.find("fake screen 6").unwrap();
    let after = &terminal.seen[served..];
    assert!(after.contains("reconnecting… (attempt 1;"), "{after:?}");
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    assert!(terminal.child.wait().unwrap().success());
}

#[test]
fn detach_works_while_a_reconnect_attempt_hangs() {
    let machine = Machine::new();
    let server = FakeServer::start(vec![Serve::ThenClose, Serve::Silent]);
    let mut terminal = attach_to_fake(&machine, &server);
    eventually("tilr connects again", || server.accepted() == 2);
    let start = Instant::now();
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    let took = start.elapsed();
    assert!(took < Duration::from_secs(1), "detached after {took:?}");
    assert!(terminal.child.wait().unwrap().success());
}

// @spec tilr-cli/reconnect-attempts
#[test]
fn detach_with_unacknowledged_input_while_disconnected() {
    let machine = Machine::new();
    let server = FakeServer::start(vec![Serve::CloseOnKey, Serve::Silent]);
    let mut terminal = attach_to_fake(&machine, &server);
    terminal.write("x");
    assert_eq!(
        server.keys.recv_timeout(Duration::from_secs(15)).unwrap(),
        "x"
    );
    terminal.expect("tilr: disconnected (");
    // Both events are read while reconnecting: y enters the delivery queue first.
    let start = Instant::now();
    terminal.write("y\x1dd");
    terminal.expect("[detached from pane");
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(terminal.child.wait().unwrap().success());
    assert!(server.finalized.try_recv().is_err());
}

// @spec tilr-cli/attached-terminal
#[test]
fn detach_with_unacknowledged_input_while_connected() {
    let machine = Machine::new();
    // Model a full PTY: the server receives the key but cannot acknowledge it.
    let server = FakeServer::start(vec![Serve::WithoutKeyAck]);
    let mut terminal = attach_to_fake(&machine, &server);
    terminal.write("x");
    assert_eq!(
        server.keys.recv_timeout(Duration::from_secs(15)).unwrap(),
        "x"
    );
    let start = Instant::now();
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(terminal.child.wait().unwrap().success());
    assert!(server.finalized.try_recv().is_err());
}

#[test]
fn cloud_login_help_names_the_default_of_tilrd() {
    let default = |program: &Path| {
        let output = Command::new(program)
            .args(["cloud", "login", "--help"])
            .env_remove("TILR_CLOUD")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        help.lines()
            .find_map(|line| {
                let (_, rest) = line.split_once("[default: ")?;
                Some(rest.split(']').next()?.to_owned())
            })
            .unwrap_or_else(|| panic!("no default in {help}"))
    };
    let tilr = default(Path::new(TILR));
    assert_eq!(tilr, "https://wss.tilr.dev");
    assert_eq!(tilr, default(&Path::new(TILR).with_file_name("tilrd")));
}

#[test]
fn a_panicking_test_stops_its_copied_daemon_without_a_command_socket() {
    let mut machine = Machine::new();
    machine.install_copy();
    machine.ok(&["new", "-d"]);
    let pid = machine.server_pid();
    let watcher = server_owner::watch(pid as u32).expect("running daemon");
    std::fs::remove_file(machine.socket()).unwrap();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _machine = machine;
        panic!("controlled client test panic");
    }));
    let exited = server_owner::wait(&watcher);
    if !exited {
        // SAFETY: the test started this exact daemon and registered its exit.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        assert!(server_owner::wait(&watcher), "failed regression cleanup");
    }
    assert!(panic.is_err());
    assert!(
        exited,
        "the copied daemon survived its test without a command socket"
    );
}

/// A deterministic SSH stand-in: record every invocation and run its remote
/// shell command locally, with this Machine's private home and server owner.
fn deploy_ssh(machine: &Machine, uname: &str) -> PathBuf {
    let bin = machine.dir.join("ssh-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/ssh.calls"
case "$*" in *'-O exit'*) exit 0;; esac
while [ "$1" != '--' ]; do shift; done
shift
[ "$1" = 'user@host' ] || exit 92
shift
if [ "$1" = 'uname -sm' ]; then echo '{uname}'; exit; fi
exec /bin/sh -c "$1"
"#
    );
    executable_script(&bin.join("ssh"), &script);
    bin
}

fn executable_script(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn deploy_archive(machine: &Machine, client: &[u8], server: &[u8]) -> PathBuf {
    let output = Command::new(TILR).arg("--version").output().unwrap();
    let version = String::from_utf8(output.stdout).unwrap();
    let platform = version
        .split_whitespace()
        .last()
        .unwrap()
        .trim_matches(['(', ')']);
    let path = machine.dir.join(format!("tilr-9.9.9-{platform}.tar.gz"));
    let bytes = release_archive(server, client);
    let sum = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    std::fs::write(&path, &bytes).unwrap();
    std::fs::write(
        path.with_file_name(format!(
            "{}.sha256",
            path.file_name().unwrap().to_str().unwrap()
        )),
        sum,
    )
    .unwrap();
    path
}

fn deploy_uname() -> &'static str {
    if cfg!(target_os = "macos") {
        "Darwin arm64"
    } else if cfg!(target_arch = "aarch64") {
        "Linux aarch64"
    } else {
        "Linux x86_64"
    }
}

#[test]
fn deploy_names_a_platform_without_a_release() {
    let machine = Machine::new();
    let bin = deploy_ssh(&machine, "SunOS i86pc");
    let output = machine
        .command(&["deploy", "user@host"])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("user@host runs SunOS i86pc, for which there is no release"),
        "{err}"
    );
    let calls = std::fs::read_to_string(machine.dir.join("ssh.calls")).unwrap();
    assert!(!calls.contains("sh -c"));
    assert!(!machine.socket().exists());
}

#[test]
fn deploy_through_a_stub_ssh_installs_both_and_prints_how_to_connect() {
    let machine = Machine::new();
    let bin = deploy_ssh(&machine, deploy_uname());
    let client = std::fs::read(TILR).unwrap();
    let server = std::fs::read(Path::new(TILR).with_file_name("tilrd")).unwrap();
    let archive = deploy_archive(&machine, &client, &server);
    let output = machine
        .command(&[
            "deploy",
            "--archive",
            archive.to_str().unwrap(),
            "user@host",
        ])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read(machine.dir.join(".local/bin/tilr")).unwrap(),
        client
    );
    assert_eq!(
        std::fs::read(machine.dir.join(".local/bin/tilrd")).unwrap(),
        server
    );
    let token = std::fs::read_to_string(machine.dir.join("state/token")).unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let connect_bin = machine.dir.join("connect-bin");
    std::fs::create_dir(&connect_bin).unwrap();
    executable_script(
        &connect_bin.join("ssh"),
        "#!/bin/sh\n[ \"$1\" = -t ] && [ \"$2\" = user@host ] || exit 91\nprintf '%s\\n' \"$3\"\n",
    );
    let connect = Command::new("/bin/sh")
        .args(["-c", stdout.lines().next().unwrap()])
        .env("HOME", machine.dir.join("different-local-home"))
        .env("PATH", &connect_bin)
        .output()
        .unwrap();
    assert!(connect.status.success());
    assert_eq!(
        String::from_utf8(connect.stdout).unwrap(),
        "~/.local/bin/tilr\n",
        "the remote shell must expand the remote home"
    );
    assert_eq!(
        stdout,
        format!(
            "ssh -t user@host '~/.local/bin/tilr'\nssh -N -L 7890:127.0.0.1:7890 user@host\n{}\n",
            token.trim()
        )
    );
    let calls = std::fs::read_to_string(machine.dir.join("ssh.calls")).unwrap();
    assert!(calls.contains("ControlMaster=auto"));
    assert!(calls.contains("ControlPersist=60"));
    let control = calls
        .split_whitespace()
        .find(|s| s.starts_with("ControlPath="))
        .unwrap();
    let dir = control
        .trim_start_matches("ControlPath=")
        .trim_end_matches("/%C");
    assert!(
        !Path::new(dir).exists(),
        "private SSH directory removed after deploy"
    );
}

#[test]
fn deploy_refuses_a_damaged_archive_before_sending_it() {
    let machine = Machine::new();
    let bin = deploy_ssh(&machine, deploy_uname());
    let archive = deploy_archive(&machine, b"client", b"server");
    std::fs::write(&archive, b"damaged").unwrap();
    let output = machine
        .command(&[
            "deploy",
            "--archive",
            archive.to_str().unwrap(),
            "user@host",
        ])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("checksum mismatch"));
    assert!(!machine.dir.join(".local/bin").exists());
    assert!(
        !std::fs::read_to_string(machine.dir.join("ssh.calls"))
            .unwrap()
            .contains("sh -c")
    );
}

#[test]
fn deploy_reports_missing_local_tilrd_for_release_fetch() {
    let mut machine = Machine::new();
    std::fs::remove_file(machine.install_copy()).unwrap();
    let bin = deploy_ssh(&machine, deploy_uname());
    let output = machine
        .command(&["deploy", "user@host"])
        .env("PATH", bin)
        .env_remove("TILRD")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    let expected = format!(
        "no local tilrd to fetch the release with: none next to {}, none on PATH, and $TILRD is not set",
        machine.tilr.canonicalize().unwrap().display()
    );
    assert!(err.contains(&expected), "{err}");
}

#[test]
fn deploy_finds_tilrd_on_path_or_in_the_environment() {
    for on_path in [true, false] {
        let mut machine = Machine::new();
        let server = machine.install_copy();
        let bin = deploy_ssh(&machine, deploy_uname());
        let named = bin.join(if on_path { "tilrd" } else { "custom-daemon" });
        std::fs::rename(server, &named).unwrap();
        let archive = deploy_archive(&machine, b"client", b"server");
        std::fs::write(&archive, b"damaged").unwrap();
        let mut command = machine.command(&[
            "deploy",
            "--archive",
            archive.to_str().unwrap(),
            "user@host",
        ]);
        command
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env_remove("TILRD");
        if !on_path {
            command.env("TILRD", &named);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains("checksum mismatch"),
            "on_path={on_path}: {err}"
        );
        assert!(!machine.dir.join(".local/bin").exists());
        let calls = std::fs::read_to_string(machine.dir.join("ssh.calls")).unwrap();
        assert!(!calls.contains("sh -c"));
    }
}

#[test]
fn deploy_rolls_back_both_programs_when_remote_start_or_service_fails() {
    for service in [false, true] {
        let machine = Machine::new();
        let bin = deploy_ssh(&machine, deploy_uname());
        let installed = machine.dir.join(".local/bin");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("tilr"), b"old client").unwrap();
        std::fs::write(installed.join("tilrd"), b"old server").unwrap();
        let client = b"#!/bin/sh\ncase \"$1\" in --version) echo 'tilr 9.9.9';; *) echo 'remote failure' >&2; exit 1;; esac\n";
        let archive = deploy_archive(&machine, client, b"#!/bin/sh\necho 'tilrd 9.9.9'\n");
        let mut args = vec!["deploy", "--archive", archive.to_str().unwrap()];
        if service {
            args.push("--service");
        }
        args.push("user@host");
        let output = machine
            .command(&args)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("remote failure"));
        assert_eq!(
            std::fs::read(installed.join("tilr")).unwrap(),
            b"old client"
        );
        assert_eq!(
            std::fs::read(installed.join("tilrd")).unwrap(),
            b"old server"
        );
        assert_eq!(std::fs::read_dir(installed).unwrap().count(), 2);
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn deploy_rollback_preserves_other_files_in_created_directories() {
    let machine = Machine::new();
    let bin = deploy_ssh(&machine, deploy_uname());
    let archive = deploy_archive(
        &machine,
        br#"#!/bin/sh
case "$1" in
    --version) echo 'tilr 9.9.9';;
    token)
        mkdir "$HOME/.local/share"
        echo 'unrelated data' > "$HOME/.local/share/keep"
        echo 'remote token failure' >&2
        exit 1;;
esac
"#,
        b"#!/bin/sh\necho 'tilrd 9.9.9'\n",
    );
    assert!(!machine.dir.join(".local").exists());
    let output = machine
        .command(&[
            "deploy",
            "--archive",
            archive.to_str().unwrap(),
            "user@host",
        ])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("remote token failure"));
    assert_eq!(
        std::fs::read(machine.dir.join(".local/share/keep")).unwrap(),
        b"unrelated data\n"
    );
    assert!(!machine.dir.join(".local/bin").exists());
}

#[test]
fn deploy_removes_staging_left_by_an_interrupted_install() {
    let machine = Machine::new();
    let bin = deploy_ssh(&machine, deploy_uname());
    let installed = machine.dir.join(".local/bin");
    let stale = installed.join(".tilr-deploy.aB3dEf90");
    let owner = std::process::id();
    let identity = Command::new("/bin/sh")
        .args([
            "-c",
            "LC_ALL=C TZ=UTC0 ps -p \"$1\" -o lstart= | cksum",
            "sh",
        ])
        .arg(owner.to_string())
        .output()
        .unwrap();
    assert!(identity.status.success());
    let identity = String::from_utf8(identity.stdout).unwrap();
    let stamp = identity.split_whitespace().next().unwrap();
    let active = installed.join(format!(".tilr-deploy.{owner}.{stamp}.aB3dEf90"));
    let recycled = installed.join(format!(".tilr-deploy.{owner}.9999999999.aB3dEf90"));
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::create_dir(&active).unwrap();
    std::fs::create_dir(&recycled).unwrap();
    std::fs::write(stale.join("archive.tar.gz"), b"partial archive").unwrap();
    let archive = deploy_archive(
        &machine,
        b"#!/bin/sh\ncase \"$1\" in --version) echo 'tilr 9.9.9';; token) echo token;; esac\n",
        b"#!/bin/sh\necho 'tilrd 9.9.9'\n",
    );
    let deploy = || {
        machine
            .command(&[
                "deploy",
                "--archive",
                archive.to_str().unwrap(),
                "user@host",
            ])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap()
    };
    let output = deploy();
    assert!(!output.status.success());
    assert!(
        !stale.exists(),
        "deploy left the interrupted install behind"
    );
    assert!(
        !recycled.exists(),
        "deploy kept staging after its owner's PID was recycled"
    );
    assert!(
        active.is_dir(),
        "deploy removed a live install's staging directory"
    );
    assert!(!installed.join("tilr").exists());
    assert!(!installed.join("tilrd").exists());
    std::fs::remove_dir(&active).unwrap();
    executable_script(&bin.join("ps"), "#!/bin/sh\nexit 1\n");
    let output = deploy();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// @spec reload/installation-requests-reload-explicitly
#[test]
fn deploy_reloads_a_server_on_a_custom_socket() {
    let mut machine = Machine::new();
    let bin = deploy_ssh(&machine, deploy_uname());
    let installed = machine.dir.join(".local/bin");
    std::fs::create_dir_all(&installed).unwrap();
    let client = std::fs::read(TILR).unwrap();
    let server = std::fs::read(Path::new(TILR).with_file_name("tilrd")).unwrap();
    copy_program(Path::new(TILR), &installed.join("tilr"));
    copy_program(
        &Path::new(TILR).with_file_name("tilrd"),
        &installed.join("tilrd"),
    );
    machine.tilr = installed.join("tilr");
    let custom = machine.dir.join("custom/tilrd.sock");
    let custom_str = custom.to_str().unwrap();
    let pane = machine.ok(&["--socket", custom_str, "new", "-d"]);
    assert!(!machine.socket().exists());
    assert!(!machine.tilr(&["ls", "--quiet"]).status.success());
    let lock = tilr_proto::local::lock_path(&custom);
    let pid = std::fs::read_to_string(&lock).unwrap();
    let log = tilr_proto::local::log_path(&custom);
    let archive = deploy_archive(&machine, &client, &server);
    let output = machine
        .command(&[
            "deploy",
            "--archive",
            archive.to_str().unwrap(),
            "user@host",
        ])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    eventually("custom-socket server reloads after deploy", || {
        std::fs::read_to_string(&log).is_ok_and(|log| log.contains("resumed after reload with"))
    });
    assert_eq!(std::fs::read_to_string(lock).unwrap(), pid);
    assert_eq!(machine.ok(&["--socket", custom_str, "ls", "--quiet"]), pane);
}

#[test]
fn a_socket_in_a_shared_directory_is_served_in_a_directory_of_the_users_own() {
    use std::os::unix::fs::PermissionsExt;
    let machine = Machine::new();
    let shared = machine.dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
    let asked = shared.join("s.sock");
    let asked_str = asked.to_str().unwrap();
    // SAFETY: geteuid has no preconditions.
    let own = shared.join(format!("tilr-{}", unsafe { libc::geteuid() }));

    let pane = machine.ok(&["--socket", asked_str, "new", "-d"]);
    assert!(
        own.join("s.sock").exists(),
        "served in the user's own directory"
    );
    assert_eq!(
        std::fs::metadata(&own).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(!asked.exists(), "nothing at the path that was asked for");
    assert_eq!(machine.ok(&["--socket", asked_str, "ls", "--quiet"]), pane);
    machine.ok(&["--socket", asked_str, "kill-server"]);
}

#[test]
fn deploy_requests_reload_without_a_default_server_and_keeps_a_refused_installation() {
    for succeeds in [false, true] {
        let machine = Machine::new();
        let bin = deploy_ssh(&machine, deploy_uname());
        let installed = machine.dir.join(".local/bin");
        std::fs::create_dir_all(&installed).unwrap();
        // No server answers on the default socket. Discovery must still run.
        executable_script(&installed.join("tilr"), "#!/bin/sh\nexit 1\n");
        std::fs::write(installed.join("tilrd"), b"old server").unwrap();
        let client = b"#!/bin/sh\ncase \"$1\" in --version) echo 'tilr 9.9.9';; token) echo persistent-token;; esac\n";
        let server = format!(
            "#!/bin/sh\ncase \"$1\" in --version) echo 'tilrd 9.9.9';; reload) echo requested >\"$HOME/reload.called\"; exit {};; esac\n",
            if succeeds { 0 } else { 1 }
        );
        let archive = deploy_archive(&machine, client, server.as_bytes());
        let output = machine
            .command(&[
                "deploy",
                "--archive",
                archive.to_str().unwrap(),
                "user@host",
            ])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert!(machine.dir.join("reload.called").exists(), "{output:?}");
        assert_eq!(output.status.success(), succeeds, "{output:?}");
        assert_eq!(
            std::fs::read(installed.join("tilrd")).unwrap(),
            server.as_bytes()
        );
        assert_eq!(std::fs::read(installed.join("tilr")).unwrap(), client);
        if succeeds {
            assert!(String::from_utf8_lossy(&output.stdout).ends_with("persistent-token\n"));
        } else {
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("release installed, but could not request reload"),
                "{output:?}"
            );
            assert!(output.stdout.is_empty());
        }
        assert_eq!(std::fs::read_dir(installed).unwrap().count(), 2);
    }
}

#[test]
fn deploy_gets_the_token_before_replacing_an_old_protocol_client() {
    let machine = Machine::new();
    let bin = deploy_ssh(&machine, deploy_uname());
    let installed = machine.dir.join(".local/bin");
    std::fs::create_dir_all(&installed).unwrap();
    executable_script(
        &installed.join("tilr"),
        "#!/bin/sh\ncase \"$1\" in ls) exit 0;; token) echo persistent-token;; *) exit 1;; esac\n",
    );
    std::fs::write(installed.join("tilrd"), b"old server").unwrap();
    let archive = deploy_archive(&machine,
        b"#!/bin/sh\ncase \"$1\" in --version) echo 'tilr 9.9.9';; *) echo 'old server protocol' >&2; exit 1;; esac\n",
        b"#!/bin/sh\necho 'tilrd 9.9.9'\n");
    let output = machine
        .command(&[
            "deploy",
            "--archive",
            archive.to_str().unwrap(),
            "user@host",
        ])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).ends_with("persistent-token\n"));
}

#[test]
fn deploy_restores_service_configuration_when_the_manager_refuses_it() {
    for existed in [false, true] {
        let machine = Machine::new();
        let bin = deploy_ssh(&machine, deploy_uname());
        for name in ["systemctl", "launchctl", "loginctl"] {
            executable_script(&bin.join(name), "#!/bin/sh\nexit 1\n");
        }
        executable_script(
            &bin.join("crontab"),
            "#!/bin/sh\necho 'no crontab for test' >&2\nexit 1\n",
        );
        let relative = if cfg!(target_os = "macos") {
            "Library/LaunchAgents/sh.tilr.tilrd.plist"
        } else {
            ".config/systemd/user/tilr.service"
        };
        let config = machine.dir.join(relative);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        if existed {
            std::fs::write(&config, b"previous service configuration").unwrap();
        }
        let client = format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'tilr 9.9.9';;\ntoken) echo token;;\nservice) echo changed >\"$HOME/{relative}\"; echo 'manager refused' >&2; exit 1;;\nesac\n"
        );
        let archive = deploy_archive(
            &machine,
            client.as_bytes(),
            b"#!/bin/sh\necho 'tilrd 9.9.9'\n",
        );
        let output = machine
            .command(&[
                "deploy",
                "--service",
                "--archive",
                archive.to_str().unwrap(),
                "user@host",
            ])
            .env("XDG_CONFIG_HOME", machine.dir.join(".config"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("manager refused"));
        if existed {
            assert_eq!(
                std::fs::read(&config).unwrap(),
                b"previous service configuration"
            );
        } else {
            assert!(!config.exists(), "failed install left a new service file");
        }
        assert!(!machine.dir.join(".local/bin").exists());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn deploy_launchd_rollback_boots_out_only_a_newly_registered_agent() {
    for (outcome, error, expected_registration) in [
        ("refused", "foreign plist", Some("previous")),
        ("standalone", "token failed", Some("previous")),
        ("bootstrapped", "token failed", None),
    ] {
        let machine = Machine::new();
        let bin = deploy_ssh(&machine, deploy_uname());
        // Only the remote installer needs to take the Darwin branch.
        executable_script(&bin.join("uname"), "#!/bin/sh\necho Darwin\n");
        let config = machine.dir.join("Library/LaunchAgents/sh.tilr.tilrd.plist");
        let registration = machine.dir.join("launchd.registration");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, b"previous plist").unwrap();
        std::fs::write(&registration, b"previous").unwrap();
        executable_script(
            &bin.join("launchctl"),
            r#"#!/bin/sh
case "$1" in
    print)
        [ -e "$HOME/launchd.registration" ] || exit 1
        echo 'state = waiting';;
    bootout) rm "$HOME/launchd.registration";;
    *) exit 1;;
esac
"#,
        );
        let client = br#"#!/bin/sh
case "$1" in
    --version) echo 'tilr 9.9.9';;
    service)
        path="$HOME/Library/LaunchAgents/sh.tilr.tilrd.plist"
        case "$INSTALL_OUTCOME" in
            refused) echo 'foreign plist' >&2; exit 1;;
            standalone)
                echo changed > "$path"
                echo "tilr: installed $path: tilrd starts at login (launchd); one runs already";;
            bootstrapped)
                echo changed > "$path"
                printf replacement > "$HOME/launchd.registration"
                echo "tilr: installed $path: tilrd starts at login and again if it fails (launchd); its log is log";;
        esac;;
    token) echo 'token failed' >&2; exit 1;;
    *) exit 1;;
esac
"#;
        let archive = deploy_archive(&machine, client, b"#!/bin/sh\necho 'tilrd 9.9.9'\n");
        let output = machine
            .command(&[
                "deploy",
                "--service",
                "--archive",
                archive.to_str().unwrap(),
                "user@host",
            ])
            .env("INSTALL_OUTCOME", outcome)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(error));
        assert_eq!(std::fs::read(&config).unwrap(), b"previous plist");
        if let Some(expected) = expected_registration {
            assert_eq!(std::fs::read_to_string(&registration).unwrap(), expected);
        } else {
            assert!(!registration.exists());
        }
    }
}

#[test]
#[cfg(target_os = "linux")]
fn deploy_rolls_back_service_start_when_token_fails() {
    for already_running in [false, true] {
        let machine = Machine::new();
        let bin = deploy_ssh(&machine, deploy_uname());
        let config = machine.dir.join(".config/systemd/user/tilr.service");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, b"previous service configuration").unwrap();
        machine.make_runtime_dir();
        if already_running {
            std::fs::write(machine.socket(), b"preexisting daemon").unwrap();
        }
        executable_script(
            &bin.join("systemctl"),
            r#"#!/bin/sh
[ "$1" = --user ] || exit 1
case "$2" in
    show-environment | disable | daemon-reload) exit 0;;
    is-enabled) exit 1;;
    is-active) [ -e "$TILR_RUNTIME_DIR/tilrd.sock" ];;
    enable)
        [ "$3" = --now ] && [ "$4" = tilr.service ] || exit 1
        [ -e "$TILR_RUNTIME_DIR/tilrd.sock" ] ||
            touch "$TILR_RUNTIME_DIR/tilrd.sock";;
    stop)
        [ -x "$HOME/.local/bin/tilrd" ] &&
            grep -qx changed "$XDG_CONFIG_HOME/systemd/user/tilr.service" &&
            rm "$TILR_RUNTIME_DIR/tilrd.sock";;
    *) exit 1;;
esac
"#,
        );
        executable_script(&bin.join("loginctl"), "#!/bin/sh\necho yes\n");
        let archive = deploy_archive(
            &machine,
            br#"#!/bin/sh
case "$1" in
    --version) echo 'tilr 9.9.9';;
    service)
        echo changed > "$XDG_CONFIG_HOME/systemd/user/tilr.service"
        systemctl --user enable --now tilr.service;;
    token)
        [ -e "$TILR_RUNTIME_DIR/tilrd.sock" ] || exit 1
        echo 'token failed after service start' >&2
        exit 1;;
    *) exit 1;;
esac
"#,
            b"#!/bin/sh\necho 'tilrd 9.9.9'\n",
        );
        let output = machine
            .command(&[
                "deploy",
                "--service",
                "--archive",
                archive.to_str().unwrap(),
                "user@host",
            ])
            .env("XDG_CONFIG_HOME", machine.dir.join(".config"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("token failed after service start")
        );
        assert_eq!(
            std::fs::read(&config).unwrap(),
            b"previous service configuration"
        );
        assert_eq!(
            machine.socket().exists(),
            already_running,
            "rollback must stop only the daemon started by this deploy"
        );
    }
}

#[test]
fn deploy_restores_the_crontab_after_a_service_failure() {
    for existed in [false, true] {
        let machine = Machine::new();
        let bin = deploy_ssh(&machine, deploy_uname());
        // Exercise the remote Linux fallback even when the local test is on macOS.
        executable_script(&bin.join("uname"), "#!/bin/sh\necho Linux\n");
        executable_script(&bin.join("systemctl"), "#!/bin/sh\nexit 1\n");
        executable_script(
            &bin.join("crontab"),
            r#"#!/bin/sh
case "$1" in
  -l) if [ -e "$HOME/cron" ]; then cat "$HOME/cron"; else echo 'no crontab for test' >&2; exit 1; fi;;
  -) cat > "$HOME/cron";;
  -r) rm -f "$HOME/cron";;
  *) cp "$1" "$HOME/cron";;
esac
"#,
        );
        let old = b"0 1 * * * existing-job\n";
        if existed {
            std::fs::write(machine.dir.join("cron"), old).unwrap();
        }
        let client = b"#!/bin/sh\ncase \"$1\" in\n--version) echo 'tilr 9.9.9';;\ntoken) echo token;;\nservice) echo '@reboot changed' | crontab -; echo 'service failed' >&2; exit 1;;\nesac\n";
        let archive = deploy_archive(&machine, client, b"#!/bin/sh\necho 'tilrd 9.9.9'\n");
        let output = machine
            .command(&[
                "deploy",
                "--service",
                "--archive",
                archive.to_str().unwrap(),
                "user@host",
            ])
            .env("XDG_CONFIG_HOME", machine.dir.join(".config"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("service failed"));
        if existed {
            assert_eq!(std::fs::read(machine.dir.join("cron")).unwrap(), old);
        } else {
            assert!(!machine.dir.join("cron").exists());
        }
        assert!(output.stdout.is_empty());
    }
}

// @spec protocol/input-is-acknowledged-after-application
#[test]
fn attach_replays_a_key_when_the_connection_ends_without_an_ack() {
    check_key_replay(Serve::Fully);
}

// @spec tilr-cli/reconnect-while-attached
#[test]
fn attach_skips_a_key_already_applied_before_the_reply_was_lost() {
    check_key_replay(Serve::Applied);
}

fn check_key_replay(after_disconnect: Serve) {
    let machine = Machine::new();
    let server = FakeServer::start(vec![Serve::CloseOnKey, after_disconnect]);
    let mut terminal = attach_to_fake(&machine, &server);
    let next_key = || server.keys.recv_timeout(Duration::from_secs(10)).unwrap();
    terminal.write("x");
    assert_eq!(next_key(), "x");
    terminal.expect("fake screen 2");
    terminal.write("y");
    if matches!(after_disconnect, Serve::Fully) {
        assert_eq!(next_key(), "x");
    }
    assert_eq!(next_key(), "y");
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    assert!(terminal.child.wait().unwrap().success());
}

// @spec tilr-cli/attached-terminal
#[test]
fn reconnect_restores_terminal_size_before_subscribing() {
    let machine = Machine::new();
    let server = FakeServer::start(vec![Serve::CloseOnKey, Serve::Fully]);
    let mut terminal = attach_to_fake(&machine, &server);
    let first = server
        .subscriptions
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    terminal.write("x");
    assert_eq!(
        server.keys.recv_timeout(Duration::from_secs(10)).unwrap(),
        "x"
    );
    assert_eq!(
        server.keys.recv_timeout(Duration::from_secs(10)).unwrap(),
        "x"
    );
    let second = server
        .subscriptions
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    assert_eq!(
        second,
        (2, 80, 24),
        "reconnect must reclaim the terminal size before pane.output"
    );
    assert_eq!(first, (1, 80, 24));
    terminal.write("\x1dd");
    terminal.expect("[detached from pane");
    assert!(terminal.child.wait().unwrap().success());
}

#[test]
fn deploy_does_not_start_a_daemon_before_a_failing_service_install() {
    let machine = Machine::new();
    let bin = deploy_ssh(&machine, deploy_uname());
    for name in ["systemctl", "launchctl", "loginctl"] {
        executable_script(&bin.join(name), "#!/bin/sh\nexit 1\n");
    }
    executable_script(
        &bin.join("crontab"),
        "#!/bin/sh\n[ \"$1\" != -l ] || echo 'no crontab for test' >&2\nexit 1\n",
    );
    let archive = deploy_archive(
        &machine,
        &std::fs::read(TILR).unwrap(),
        &std::fs::read(Path::new(TILR).with_file_name("tilrd")).unwrap(),
    );
    let output = machine
        .command(&[
            "deploy",
            "--service",
            "--archive",
            archive.to_str().unwrap(),
            "user@host",
        ])
        .env("XDG_CONFIG_HOME", machine.dir.join(".config"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert!(!output.status.success(), "service installation must fail");
    assert!(
        !machine.socket().exists(),
        "failed deploy left a daemon running"
    );
    assert!(
        !machine.dir.join("state/token").exists(),
        "failed deploy created a token"
    );
    assert!(!machine.dir.join(".local/bin").exists());
    assert!(output.stdout.is_empty());
}

#[path = "../../../tests/support/profile_files.rs"]
mod profile_files;

struct Profiles(PathBuf);

impl Profiles {
    fn new(machine: &Machine) -> Self {
        // Every ancestor up to the home directory must be private from
        // other writers. Neither /tmp nor a shared target cache guarantees it.
        let dir = std::env::home_dir()
            .unwrap()
            .join(format!(".tilr-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let profiles = Self(dir);
        let config = machine.dir.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("server.toml"),
            format!("profiles_dir = {:?}", profiles.0),
        )
        .unwrap();
        profiles
    }

    fn demo(&self) {
        profile_files::write_in(
            &self.0,
            "demo",
            r#"description = "a demo"
cwd = "~"
command = ["sleep", "1000"]
"#,
            0o600,
        );
    }
}

impl Drop for Profiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn tilr_new_with_a_profile_starts_in_the_profiles_directory() {
    let machine = Machine::new();
    let profiles = Profiles::new(&machine);
    profiles.demo();
    let id = machine.ok(&["new", "-d", "--profile", "demo"]);
    let table = machine.ok(&["ps"]);
    let row = table.lines().nth(1).unwrap();
    assert!(row.starts_with(id.trim_end()), "{table}");
    assert!(
        row.ends_with(&format!(
            "{}  sleep 1000",
            std::env::home_dir().unwrap().display()
        )),
        "{table}"
    );
    let other = machine.ok(&[
        "new",
        "-d",
        "--profile",
        "demo",
        "--cwd",
        ".",
        "--",
        "sleep",
        "900",
    ]);
    let table = machine.ok(&["ps"]);
    let row = table
        .lines()
        .find(|line| line.starts_with(other.trim_end()))
        .unwrap();
    assert!(
        row.ends_with(&format!(
            "{}  sleep 900",
            std::env::current_dir().unwrap().display()
        )),
        "{table}"
    );
    let failure = machine.tilr(&["new", "-d", "--profile", "nope"]);
    assert_eq!(failure.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&failure.stderr),
        "tilr: create pane: no such profile: nope\n"
    );
}

#[test]
fn tilr_profiles_lists_the_profiles_of_the_server() {
    let machine = Machine::new();
    let dir = Profiles::new(&machine);
    machine.ok(&["new", "-d"]);
    assert_eq!(machine.ok(&["profiles"]), "");
    dir.demo();
    profile_files::write_in(&dir.0, "bad", "invalid [", 0o600);
    let profiles = machine.ok(&["profiles"]);
    let lines: Vec<_> = profiles.lines().collect();
    assert_eq!(lines.len(), 2, "{profiles}");
    assert!(lines[0].starts_with("bad  error: "), "{profiles}");
    assert_eq!(lines[1], "demo  -  a demo");
}

#[path = "../../tilr-bus/test-support/runtime_path.rs"]
#[allow(dead_code)] // Only the SDK harness searches above the test executable.
mod bus_runtime;

/// Start a real daemon with an explicitly started provider. The start reply
/// guarantees the instance has completed its handshake before any test call.
fn bus_machine() -> Machine {
    let machine = Machine::new();
    let runtime = bus_runtime::checked_path(
        Path::new(TILR)
            .with_file_name("examples")
            .join(bus_runtime::executable_name()),
    );
    let config = machine.dir.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let module = toml::toml! {
        [modules.t]
        command = [(runtime.to_str().unwrap())]
        [instances.t-1]
        module = "t"
        autostart = false
        [instances.t-1.rights]
        provide = ["test.*"]
    };
    std::fs::write(config.join("bus.toml"), toml::to_string(&module).unwrap()).unwrap();
    machine.ok(&["new", "-d"]);
    let reply = bus_json(&machine, &["bus", "start", "t-1"]);
    assert!(reply["pid"].as_u64().unwrap() > 0);
    machine
}

fn bus_json(machine: &Machine, args: &[&str]) -> serde_json::Value {
    serde_json::from_str(&machine.ok(args)).unwrap()
}

fn bus_error(machine: &Machine, args: &[&str], code: &str) {
    let result = machine.tilr(args);
    let error = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{error}");
    assert!(error.starts_with(&format!("{code}: ")), "{error}");
    assert!(result.stdout.is_empty());
}

#[test]
fn profiles_and_bus_commands_require_a_running_server() {
    let machine = Machine::new();
    for args in [
        &["profiles"][..],
        &["bus", "ls"],
        &["bus", "call", "pane.list"],
        &["bus", "sub", "pane.*"],
        &["bus", "start", "t-1"],
        &["bus", "stop", "t-1"],
        &["bus", "reload", "t-1"],
        &["bus", "reload-config"],
        &["bus", "token", "--name", "s", "--call", "test.echo"],
        &["bus", "revoke", "--id", "example"],
        &["bus", "rotate-key"],
    ] {
        let output = machine.tilr(args);
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {error}");
        assert!(error.contains("no tilrd runs"), "{args:?}: {error}");
        assert!(!machine.socket().exists(), "{args:?} started a server");
    }
}

#[test]
fn tilr_bus_ls_lists_panes_and_participants_by_default() {
    let machine = Machine::new();
    machine.ok(&["new", "-d"]);
    let listing = bus_json(&machine, &["bus", "ls"]);
    let instances = listing["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 1, "{listing}");
    assert_eq!(instances[0]["name"], "panes");
    assert_eq!(instances[0]["state"], "up");
    assert!(!listing["participants"].as_array().unwrap().is_empty());
}

#[test]
fn tilr_bus_call_prints_the_reply() {
    let machine = bus_machine();
    let mut child = machine
        .command(&["bus", "call", "test.echo", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a\0b").unwrap();
    let echo = child.wait_with_output().unwrap();
    assert!(echo.status.success());
    assert_eq!(echo.stdout, b"a\0b");
    let file = machine.dir.join("input");
    std::fs::write(&file, [0xff, 0, 7]).unwrap();
    let reply = machine.tilr(&[
        "bus",
        "call",
        "test.echo",
        "--file",
        file.to_str().unwrap(),
        "--content-type",
        "application/octet-stream",
    ]);
    assert!(reply.status.success());
    assert_eq!(reply.stdout, [0xff, 0, 7]);
    assert_eq!(
        machine.ok(&[
            "bus",
            "call",
            "test.whoami",
            "--target",
            "instance:t-1",
            "--timeout",
            "5s"
        ]),
        "instance:t-1"
    );
    assert_eq!(
        bus_json(&machine, &["bus", "call", "bus.ping", r#"{"nonce":"42"}"#])["nonce"],
        "42"
    );
    bus_error(&machine, &["bus", "call", "nobody.here"], "not_found");
}

#[test]
fn tilr_bus_manages_instances() {
    let machine = bus_machine();
    let instance = || {
        let listing = bus_json(&machine, &["bus", "ls"]);
        listing["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "t-1")
            .unwrap()
            .clone()
    };
    for args in [
        &["bus", "reload", "t-1"][..],
        &["bus", "reload", "--module", "t"],
        &["bus", "reload", "--all"],
    ] {
        let before = instance();
        assert_eq!(before["state"], "up");
        let reload = bus_json(&machine, args);
        let reloaded = reload["reloaded"].as_array().unwrap();
        assert_eq!(
            reloaded.iter().any(|entry| entry["instance"] == "panes"),
            args.contains(&"--all")
        );
        let changed = reloaded
            .iter()
            .find(|entry| entry["instance"] == "t-1")
            .unwrap();
        assert_eq!(changed["oldPid"], before["pid"]);
        assert_eq!(changed["newPid"], instance()["pid"]);
        assert_ne!(changed["oldPid"], changed["newPid"]);
    }
    let config = bus_json(&machine, &["bus", "reload-config"]);
    assert!(
        config["kept"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "t-1")
    );
    assert_eq!(
        bus_json(&machine, &["bus", "stop", "t-1"]),
        serde_json::json!({})
    );
    assert_eq!(instance()["state"], "stopped");
}

#[test]
fn tilr_bus_token_mints_a_token_that_works() {
    let machine = bus_machine();
    let mint = || {
        machine
            .ok(&[
                "bus",
                "token",
                "--name",
                "s",
                "--call",
                "test.echo",
                "--ttl",
                "1h",
            ])
            .trim()
            .to_owned()
    };
    let echo = |token: &str| {
        assert_eq!(
            machine.ok(&["bus", "call", "test.echo", "hi", "--credential", token]),
            "hi"
        );
    };
    let denied = |token: &str, method: &str| {
        bus_error(
            &machine,
            &["bus", "call", method, "--credential", token],
            "denied",
        );
    };
    let token = mint();
    echo(&token);
    denied(&token, "test.whoami");
    machine.ok(&["bus", "revoke", &token]);
    denied(&token, "test.echo");
    let next = mint();
    echo(&next);
    machine.ok(&["bus", "rotate-key"]);
    denied(&next, "test.echo");
    let long = machine.tilr(&[
        "bus",
        "token",
        "--name",
        "s",
        "--call",
        "test.echo",
        "--ttl",
        "48h",
    ]);
    assert_eq!(long.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&long.stderr).contains("ttl is at most 24h"));
}

#[tokio::test]
async fn tilr_bus_sub_prints_events() {
    use tilr_bus::bus::{Event, Reply, envelope::Msg};
    use tokio::io::AsyncBufReadExt;

    bus_peer::within(async {
        let machine = Machine::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let mut child = tokio::process::Command::from(machine.command(&[
            "--connect",
            &url,
            "bus",
            "sub",
            "pane.*",
        ]))
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
        let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut peer = bus_peer::Peer::accept_ws(&listener).await;
        peer.greet(bus_peer::ack("owner")).await;
        let Msg::Subscribe(sub) = peer.recv().await else {
            panic!("expected a subscription")
        };
        assert_eq!(sub.pattern, "pane.*");
        peer.send(Msg::Reply(Reply {
            id: sub.id,
            ..Default::default()
        }))
        .await;
        let pane = tilr_bus::pane::PaneInfo {
            pane_id: "p".into(),
            ..Default::default()
        };
        for subject in ["pane.created", "pane.changed", "pane.title"] {
            peer.send(Msg::Event(Event {
                subject: subject.into(),
                from: "instance:panes".into(),
                payload: tilr_bus::Reply::encode(&pane).payload,
                ..Default::default()
            }))
            .await;
            let line = lines.next_line().await.unwrap().unwrap();
            let info: serde_json::Value =
                serde_json::from_str(line.strip_prefix(&format!("{subject} ")).unwrap()).unwrap();
            assert_eq!(info["paneId"], "p");
        }
        peer.send(Msg::Event(Event {
            subject: "pane.marker".into(),
            from: "instance:panes".into(),
            payload: bytes::Bytes::from_static(b"a\0b"),
            ..Default::default()
        }))
        .await;
        assert_eq!(
            lines.next_line().await.unwrap().unwrap(),
            "pane.marker YQBi"
        );
        child.kill().await.unwrap();
    })
    .await;
}

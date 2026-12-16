//! Where the server and its panes keep their files: the runtime directory, the
//! sockets, the state directory and the configuration file. The server and the pane
//! processes both need them (a sandboxed pane is kept out of each).

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow};

/// The directory of the tools the server puts first on the PATH of every pane
/// (`xclip`, `wl-paste`, `tilr`). A pane runs a login shell, whose profile
/// may set PATH from scratch (Debian's /etc/profile, a `PATH=...` without
/// `$PATH` in ~/.profile): zsh, bash and fish start through the wrappers of
/// `shell`, which put it first again; for other shells
/// `PATH="$TILR_SHIMS:$PATH"` in the profile brings the tools back.
pub const SHIMS_ENV: &str = "TILR_SHIMS";

/// Longest path a Unix socket can be bound at (macOS allows 104 bytes with
/// the terminating zero, Linux 108).
const MAX_SOCKET_PATH: usize = 103;

/// Overrides where the server keeps what must outlive a restart.
const STATE_DIR_ENV: &str = "TILR_STATE_DIR";

/// Overrides the directory the configuration file is looked for in.
const CONFIG_DIR_ENV: &str = "TILR_CONFIG_DIR";
const CONFIG_FILE: &str = "server.toml";

/// Directory for the server's per-user files, private to the user; see
/// [`tilr_proto::local::runtime_dir`].
pub fn runtime_dir() -> PathBuf {
    tilr_proto::local::runtime_dir()
}

static STRICT_MODES: AtomicBool = AtomicBool::new(true);

/// Set once at startup from the configuration (`strict_modes`).
pub fn set_strict_modes(strict: bool) {
    STRICT_MODES.store(strict, Ordering::Relaxed);
}

pub fn strict_modes() -> bool {
    STRICT_MODES.load(Ordering::Relaxed)
}

/// An existing directory `dir` of the server: refused unless it is a real
/// directory of this user, 0700 (not changed). Not there: fine. Says nothing
/// of a mode that `strict_modes = false` allows: the server logs it at startup.
pub fn check_existing_dir(dir: &Path) -> Result<()> {
    let strict = strict_modes() || (dir != runtime_dir() && state_dir().as_deref() != Some(dir));
    check_mode(dir, strict)
}

fn check_mode(dir: &Path, strict: bool) -> Result<()> {
    tilr_proto::local::check_dir(dir, "directory", None, strict)
        .map(|_| ())
        .map_err(|err| anyhow!(err))
}

/// Create `dir` readable by its owner only, and make sure it is ours: under
/// a shared /tmp somebody else could have made it first.
pub fn private_dir(dir: &Path) -> Result<()> {
    create_dir(dir)?;
    check_existing_dir(dir)
}

/// A custom socket directory also falls under the configured directory policy.
pub fn socket_dir(dir: &Path) -> Result<()> {
    create_dir(dir)?;
    check_mode(dir, strict_modes())
}

fn create_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("create {}", dir.display()))
}

/// Where a socket of the server's named `name` (relative, possibly with a
/// directory) goes: as the server's own socket (`host::socket_path` of tilrd).
pub fn runtime_socket(name: &Path) -> PathBuf {
    let explicit = std::env::var_os("TILR_RUNTIME_DIR").is_some_and(|dir| !dir.is_empty())
        || std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|dir| !dir.is_empty());
    let dir = match std::env::home_dir() {
        Some(home) if cfg!(target_os = "macos") && !explicit => {
            home.join("Library/Application Support/tilr")
        }
        _ => runtime_dir(),
    };
    let path = dir.join(name);
    if path.as_os_str().len() <= MAX_SOCKET_PATH {
        return path;
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    Path::new("/tmp").join(format!("tilr-{uid}")).join(name)
}

/// Directory for what the server keeps between runs.
pub fn state_dir() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|dir| !dir.is_empty());
    if let Some(dir) = set(STATE_DIR_ENV) {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = set("XDG_STATE_HOME") {
        return Some(Path::new(&dir).join("tilr"));
    }
    Some(std::env::home_dir()?.join(".local/state/tilr"))
}

/// Where the server's configuration file (`server.toml`) is looked for when
/// `--config` is not given.
pub fn default_config_path() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|dir| !dir.is_empty());
    if let Some(dir) = set(CONFIG_DIR_ENV) {
        return Some(PathBuf::from(dir).join(CONFIG_FILE));
    }
    if let Some(dir) = set("XDG_CONFIG_HOME") {
        return Some(Path::new(&dir).join("tilr").join(CONFIG_FILE));
    }
    Some(std::env::home_dir()?.join(".config/tilr").join(CONFIG_FILE))
}

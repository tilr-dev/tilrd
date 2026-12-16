//! Where the server of this user on this machine listens for local clients:
//! a Unix socket, found by the server and its clients (`tilr`) alike.
//!
//! The socket is `$TILR_SOCKET` if set, else `tilrd.sock` in the runtime
//! directory: `$TILR_RUNTIME_DIR`, else `$XDG_RUNTIME_DIR/tilr`, else
//! `tilr-<uid>` in the temporary directory (`$TMPDIR` on macOS, `/tmp` on
//! Linux). Next to it: `<socket>.lock`, held (`flock`) by the one server
//! that serves the socket, with its pid in it; `tilrd.log`, the log of a
//! server `tilr` started.
//!
//! A socket asked for in a shared directory (world-writable and sticky, like
//! `/tmp`) is served in `tilr-<uid>` inside it ([`mapped_socket`]): the
//! server and its clients agree on the path, and the directory is the user's.
//!
//! The protocol on the socket is the one on the TCP port (WebSocket, then
//! `Hello`), without the access token: the directory is the user's only, the
//! socket is 0600, and the server checks that a client's uid is its own.
//! `tilr` checks the other way round before it sends anything: the runtime
//! directory ([`check_runtime_dir`]) and the server's uid.

use std::ffi::OsString;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Overrides the socket's path.
pub const SOCKET_ENV: &str = "TILR_SOCKET";
/// Overrides where the server keeps its per-user files.
pub const RUNTIME_DIR_ENV: &str = "TILR_RUNTIME_DIR";
/// The socket's name in the runtime directory.
pub const SOCKET_NAME: &str = "tilrd.sock";
/// The URL a WebSocket handshake on the socket asks for: any will do, the
/// server serves the main protocol on every path.
pub const URL: &str = "ws://localhost/";

/// Directory for the server's per-user files, private to the user.
pub fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(RUNTIME_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        return Path::new(&dir).join("tilr");
    }
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    temp_dir().join(format!("tilr-{uid}"))
}

/// `$TMPDIR` on macOS (a directory of the user's own), `/tmp` elsewhere.
fn temp_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        std::env::temp_dir()
    } else {
        PathBuf::from("/tmp")
    }
}

/// The socket: `$TILR_SOCKET`, else [`SOCKET_NAME`] in [`runtime_dir`], where
/// a server serves it ([`mapped_socket`]).
pub fn socket_path() -> PathBuf {
    match std::env::var_os(SOCKET_ENV).filter(|path| !path.is_empty()) {
        Some(path) => mapped_socket(Path::new(&path)),
        None => default_socket_path(),
    }
}

/// The socket when `$TILR_SOCKET` does not say.
pub fn default_socket_path() -> PathBuf {
    runtime_dir().join(SOCKET_NAME)
}

/// Whether `path` is where the socket goes when nothing says otherwise: its
/// directory is then the runtime directory, which the server keeps private.
pub fn is_default(path: &Path) -> bool {
    path == default_socket_path()
}

/// The lock file of the server that serves `socket`.
pub fn lock_path(socket: &Path) -> PathBuf {
    with_suffix(socket, ".lock")
}

/// The log of a server started in the background for `socket`:
/// `tilrd.log` next to `tilrd.sock`.
pub fn log_path(socket: &Path) -> PathBuf {
    let stem = socket.file_stem().unwrap_or(socket.as_os_str());
    let mut name = OsString::from(stem);
    name.push(".log");
    socket.with_file_name(name)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    PathBuf::from(path)
}

/// Longest path a Unix socket can be bound or reached at: `sun_path` less its
/// terminating zero (103 bytes on macOS, 107 on Linux).
pub fn max_socket_path() -> usize {
    // SAFETY: sockaddr_un is plain data; all zeroes is a valid value.
    let addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_path.len() - 1
}

/// Why `path` cannot be a socket, if it cannot.
pub fn check_socket_path(path: &Path) -> Result<(), String> {
    let len = path.as_os_str().len();
    let max = max_socket_path();
    if len > max {
        return Err(format!(
            "the socket path {} is {len} bytes, longer than a Unix socket's {max}: \
             set {SOCKET_ENV} (or TILR_RUNTIME_DIR, or XDG_RUNTIME_DIR) to a shorter one",
            path.display()
        ));
    }
    Ok(())
}

/// Why the runtime directory `dir` cannot be trusted with the socket, if it
/// cannot (tmux's check of its own): see [`check_dir`]. Always strict.
pub fn check_runtime_dir(dir: &Path) -> Result<(), String> {
    let way_out = format!("set {RUNTIME_DIR_ENV} to a directory of your own");
    check_dir(dir, "runtime directory", Some(&way_out), true).map(|_| ())
}

/// Why the directory `dir`, called `kind` in messages, cannot be trusted with
/// what the server keeps in it, if it cannot: it must be a directory itself,
/// not a link to one, owned by this user, with nothing for group and others
/// (it is never changed here: the user does that). One that is not there yet
/// is fine: it is made private. `way_out` tells what else can be done.
///
/// A directory open to others when `strict` is false is not an error:
/// `Ok(Some(warning))` has the text for the caller to log.
pub fn check_dir(
    dir: &Path,
    kind: &str,
    way_out: Option<&str>,
    strict: bool,
) -> Result<Option<String>, String> {
    Ok(open_checked_dir(dir, kind, way_out, strict)?.and_then(|(_, warning)| warning))
}

/// Keep the checked descriptor for opening a secret relative to its directory.
/// A missing directory has no descriptor. An allowed loose mode carries a warning.
pub fn open_checked_dir(
    dir: &Path,
    kind: &str,
    way_out: Option<&str>,
    strict: bool,
) -> Result<Option<(std::fs::File, Option<String>)>, String> {
    // O_PATH also works on search-only directories. With O_NOFOLLOW it
    // returns a handle to the link itself, which judge_dir rejects.
    #[cfg(target_os = "linux")]
    let flags = libc::O_PATH;
    #[cfg(not(target_os = "linux"))]
    let flags = libc::O_DIRECTORY;
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir);
    let error = |err| format!("the {kind} {}: {err}", dir.display());
    let file = match opened {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
            // Only distinguish the diagnostic after open has already failed.
            let why = if dir.is_symlink() {
                "is a symbolic link, not a directory"
            } else {
                "is not a directory"
            };
            return Err(format!("the {kind} {} {why}", dir.display()));
        }
        Err(err) => return Err(error(err)),
    };
    let meta = file.metadata().map_err(error)?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let warning = judge_dir(dir, kind, way_out, &meta, uid, strict)?;
    Ok(Some((file, warning)))
}

fn judge_dir(
    dir: &Path,
    kind: &str,
    way_out: Option<&str>,
    meta: &std::fs::Metadata,
    uid: u32,
    strict: bool,
) -> Result<Option<String>, String> {
    let dir = dir.display();
    let or = |prefix: &str| match way_out {
        Some(way_out) => format!("{prefix}{way_out}"),
        None => String::new(),
    };
    if meta.file_type().is_symlink() {
        return Err(format!(
            "the {kind} {dir} is a symbolic link, not a directory{}",
            or(": remove it, or ")
        ));
    }
    if !meta.is_dir() {
        return Err(format!(
            "the {kind} {dir} is not a directory{}",
            or(": remove it, or ")
        ));
    }
    let mode = meta.mode() & 0o7777;
    if meta.uid() != uid {
        return Err(format!(
            "the {kind} {dir} belongs to another user (uid {}), not to this one (uid {uid}); mode {mode:04o}. Use a directory owned by uid {uid} with mode 0700 (`chmod 700 {dir}`){}",
            meta.uid(),
            or(": ")
        ));
    }
    if mode & 0o077 == 0 {
        return Ok(None);
    }
    let text = format!(
        "the {kind} {dir} is open to other users (mode {mode:04o}); it must be 0700: \
         run `chmod 700 {dir}`{}",
        or(", or ")
    );
    if strict { Err(text) } else { Ok(Some(text)) }
}

/// Whether a directory with `mode` is shared the way `/tmp` is: anyone may
/// make entries in it (world-writable) and only the owner of an entry may
/// remove it (sticky).
pub fn is_shared_mode(mode: u32) -> bool {
    mode & 0o1002 == 0o1002
}

/// Where a server of user `uid` serves the socket the user asked for at
/// `path`: in `tilr-<uid>` next to it when its directory is shared (`shared`),
/// else at `path` itself.
pub fn socket_in_own_dir(path: &Path, shared: bool, uid: u32) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) if shared => dir.join(format!("tilr-{uid}")).join(name),
        _ => path.to_owned(),
    }
}

/// [`socket_in_own_dir`] for this user, looking at the directory of `path`
/// on disk: one that exists, is a directory and is shared (a link to one
/// is followed, as the socket's path would be).
pub fn mapped_socket(path: &Path) -> PathBuf {
    let shared = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .and_then(|dir| std::fs::metadata(dir).ok())
        .is_some_and(|meta| meta.is_dir() && is_shared_mode(meta.mode()));
    // SAFETY: geteuid has no preconditions.
    socket_in_own_dir(path, shared, unsafe { libc::geteuid() })
}

/// The uid of the process on the other end of the connected Unix stream
/// `fd` (`SO_PEERCRED` on Linux, `getpeereid` elsewhere).
pub fn peer_uid(fd: std::os::fd::BorrowedFd<'_>) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // SAFETY: an all-zero ucred is a valid out-value, and `len` is its size.
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: the pointers are valid for the sizes given.
        let rc = unsafe {
            libc::getsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            )
        };
        if rc == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(cred.uid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: the out-pointers are valid.
        if unsafe { libc::getpeereid(fd.as_raw_fd(), &mut uid, &mut gid) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(uid)
    }
}

/// Why a socket at `path` whose peer runs as `peer` must not be talked to
/// by this process (euid `own`), if it must not: nothing is sent to a
/// socket another user serves.
pub fn check_peer_uid(path: &Path, peer: u32, own: u32) -> Result<(), String> {
    if peer != own {
        return Err(format!(
            "socket {} is served by another user (uid {peer}), not by this one (uid {own}): \
             nothing was sent",
            path.display()
        ));
    }
    Ok(())
}

/// Check that the process serving the connected Unix stream `fd` (at
/// `path`) runs as this process's euid, before anything is written to it.
pub fn check_peer(fd: std::os::fd::BorrowedFd<'_>, path: &Path) -> Result<(), String> {
    let peer = peer_uid(fd)
        .map_err(|err| format!("who serves {}: no peer credentials: {err}", path.display()))?;
    // SAFETY: geteuid has no preconditions.
    check_peer_uid(path, peer, unsafe { libc::geteuid() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_of_another_uid_is_refused() {
        let path = Path::new("/tmp/tilr-1000/x.sock");
        assert_eq!(check_peer_uid(path, 1000, 1000), Ok(()));
        assert_eq!(
            check_peer_uid(path, 1001, 1000),
            Err(
                "socket /tmp/tilr-1000/x.sock is served by another user (uid 1001), not by \
                 this one (uid 1000): nothing was sent"
                    .to_owned()
            )
        );
        // A real pair of sockets: the peer is this process, so it passes.
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        use std::os::fd::AsFd;
        // SAFETY: geteuid has no preconditions.
        assert_eq!(peer_uid(ours.as_fd()).unwrap(), unsafe { libc::geteuid() });
        assert_eq!(check_peer(ours.as_fd(), path), Ok(()));
    }

    #[test]
    fn files_go_next_to_the_socket() {
        let socket = Path::new("/run/user/1000/tilr/tilrd.sock");
        assert_eq!(
            lock_path(socket),
            Path::new("/run/user/1000/tilr/tilrd.sock.lock")
        );
        assert_eq!(log_path(socket), Path::new("/run/user/1000/tilr/tilrd.log"));
        assert_eq!(log_path(Path::new("/tmp/s")), Path::new("/tmp/s.log"));
    }

    #[test]
    fn a_path_longer_than_sun_path_is_refused_with_the_way_out() {
        let max = max_socket_path();
        assert!(max == 103 || max == 107, "{max}");
        let fits = PathBuf::from(format!("/{}", "a".repeat(max - 1)));
        assert!(check_socket_path(&fits).is_ok());
        let long = PathBuf::from(format!("/{}", "a".repeat(max)));
        let err = check_socket_path(&long).unwrap_err();
        assert!(err.contains(SOCKET_ENV), "{err}");
        assert!(err.contains(&format!("{} bytes", max + 1)), "{err}");
    }

    #[test]
    fn a_runtime_directory_of_this_user_alone_is_trusted() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("tilr-proto-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir = root.join("run");
        assert!(check_runtime_dir(&dir).is_ok(), "not there yet");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(check_runtime_dir(&dir).is_ok());

        for mode in [0o750, 0o705, 0o755, 0o770] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            let err = check_runtime_dir(&dir).unwrap_err();
            assert!(err.contains("open to other users"), "{mode:o}: {err}");
            assert!(err.contains(&format!("{mode:04o}")), "{err}");
        }
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let link = root.join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let err = check_runtime_dir(&link).unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");

        let file = root.join("file");
        std::fs::write(&file, "").unwrap();
        let err = check_runtime_dir(&file).unwrap_err();
        assert!(err.contains("not a directory"), "{err}");

        // Another user's: the owner cannot be changed without root, the
        // check is given another uid instead.
        let meta = std::fs::symlink_metadata(&dir).unwrap();
        let err =
            judge_dir(&dir, "runtime directory", None, &meta, meta.uid() + 1, true).unwrap_err();
        assert!(
            err.contains(&format!("belongs to another user (uid {})", meta.uid())),
            "{err}"
        );
        assert!(
            err.contains("not to this one")
                && err.contains("mode 0700")
                && err.contains("chmod 700"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_open_directory_is_named_with_its_mode_and_the_way_out_or_only_warned_of() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("tilr-proto-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let shown = dir.display();
        let err = check_dir(&dir, "state directory", None, true).unwrap_err();
        assert_eq!(
            err,
            format!(
                "the state directory {shown} is open to other users (mode 0755); \
                 it must be 0700: run `chmod 700 {shown}`"
            )
        );
        let err = check_runtime_dir(&dir).unwrap_err();
        assert!(err.contains(RUNTIME_DIR_ENV), "{err}");
        let warned = check_dir(&dir, "state directory", None, false).unwrap();
        assert_eq!(
            warned,
            Some(format!(
                "the state directory {shown} is open to other users (mode 0755); \
             it must be 0700: run `chmod 700 {shown}`"
            ))
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(check_dir(&dir, "state directory", None, true), Ok(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_socket_in_a_shared_directory_goes_into_a_directory_of_the_user() {
        assert!(is_shared_mode(0o1777));
        assert!(!is_shared_mode(0o777), "no sticky bit");
        assert!(!is_shared_mode(0o1755), "not world-writable");
        let path = Path::new("/tmp/s.sock");
        assert_eq!(
            socket_in_own_dir(path, true, 501),
            Path::new("/tmp/tilr-501/s.sock")
        );
        assert_eq!(socket_in_own_dir(path, false, 501), path);
        assert_eq!(
            socket_in_own_dir(Path::new("s.sock"), false, 501),
            Path::new("s.sock")
        );
    }

    #[test]
    fn mapped_socket_looks_at_the_directory_on_disk() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("tilr-proto-map-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let shared = root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(
            mapped_socket(&shared.join("s.sock")),
            shared.join(format!("tilr-{uid}")).join("s.sock")
        );
        let own = root.join("own");
        std::fs::create_dir(&own).unwrap();
        assert_eq!(mapped_socket(&own.join("s.sock")), own.join("s.sock"));
        let missing = root.join("missing/s.sock");
        assert_eq!(mapped_socket(&missing), missing);
        let _ = std::fs::remove_dir_all(&root);
    }
}

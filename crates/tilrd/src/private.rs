//! What the server keeps private, checked as ssh's StrictModes does and never
//! fixed for the user: its secret files (the access token, the bus root key
//! and revocations, the Cloud link) and the directories they live in (state,
//! runtime and socket directories).
//!
//! A secret file is opened without following a link and judged by `fstat` of
//! the descriptor that was opened, then read from that same descriptor, so
//! nothing can be swapped between the check and the read. It must be a
//! regular file of this user with nothing for group and others (0600). There
//! is no way to relax that.
//!
//! A directory that exists must be a real directory of this user, 0700 (see
//! [`tilr_proto::local::check_dir`]); the server makes one that is missing,
//! and does not change one that is there. `strict_modes = false` in the
//! configuration file ([`set_strict_modes`]) turns only the too-open mode
//! into a warning when the server starts or reloads.

use std::fs::{File, Metadata};
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use tilr_proto::local;

use crate::identity;

pub use tilrd_common::paths::{check_existing_dir, set_strict_modes, strict_modes};

/// The directories the server keeps things in, when it starts or when a
/// reload checks its successor: the state directory, the runtime directory
/// and the one of the Unix socket `socket`. Refused when one is not as
/// [`local::check_dir`] wants; a mode too open is only logged with
/// `strict_modes = false`.
pub fn check_start_dirs(socket: Option<&Path>) -> Result<()> {
    let runtime_way_out = format!("set {} to a directory of your own", local::RUNTIME_DIR_ENV);
    let runtime = local::runtime_dir();
    // The socket's directory is judged once, as the runtime directory when
    // it is that.
    let socket_dir = socket
        .and_then(Path::parent)
        .filter(|dir| !dir.as_os_str().is_empty() && *dir != runtime);
    let dirs = [
        (identity::state_dir(), "state directory", None),
        (
            Some(runtime.clone()),
            "runtime directory",
            Some(runtime_way_out.as_str()),
        ),
        (socket_dir.map(Path::to_owned), "socket directory", None),
    ];
    for (dir, kind, way_out) in dirs {
        let Some(dir) = dir else { continue };
        if let Some(warning) =
            local::check_dir(&dir, kind, way_out, strict_modes()).map_err(|err| anyhow!(err))?
        {
            tracing::warn!("{warning}");
        }
    }
    Ok(())
}

/// Why a secret file with `meta` (of the descriptor that was opened) must not
/// be read by user `euid`, if it must not. Pure, so a test can give it an
/// owner it cannot make.
fn judge_secret(path: &Path, meta: &Metadata, euid: u32) -> Result<(), String> {
    let path = path.display();
    if !meta.is_file() {
        return Err(format!("{path} is not a regular file"));
    }
    let mode = meta.mode() & 0o7777;
    if meta.uid() != euid {
        return Err(format!(
            "{path} belongs to another user (uid {}), not to this one (uid {euid}); mode {mode:04o}. Restore a trusted file owned by uid {euid} with mode 0600 (`chmod 600 {path}`)",
            meta.uid()
        ));
    }
    if mode & 0o077 != 0 {
        return Err(format!(
            "{path} is open to other users (mode {mode:04o}); it must be 0600: \
             run `chmod 600 {path}`"
        ));
    }
    Ok(())
}

/// The text of the secret file `path`; `None` if there is no such file.
/// Refused (an error naming the file and the way out) unless it is a regular
/// file of this user, 0600.
pub fn read_secret(path: &Path) -> Result<Option<String>> {
    let dir = path.parent().context("missing state directory")?;
    let Some((parent, _)) = local::open_checked_dir(dir, "state directory", None, strict_modes())
        .map_err(|err| anyhow!(err))?
    else {
        return Ok(None);
    };
    let name = std::ffi::CString::new(path.file_name().context("missing secret name")?.as_bytes())?;
    let flags =
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY | libc::O_NONBLOCK;
    // SAFETY: parent and the NUL-terminated name live through the call.
    // No creation flag is set, so openat takes no mode argument.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == ErrorKind::NotFound {
            return Ok(None);
        }
        if err.raw_os_error() == Some(libc::ELOOP) {
            return Err(anyhow!(
                "{} is a symbolic link, not a regular file",
                path.display()
            ));
        }
        return Err(err).with_context(|| format!("open {}", path.display()));
    }
    // SAFETY: openat returned a new descriptor, owned only by this File.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let meta = file
        .metadata()
        .with_context(|| format!("stat {}", path.display()))?;
    // SAFETY: geteuid has no preconditions.
    judge_secret(path, &meta, unsafe { libc::geteuid() }).map_err(|err| anyhow!(err))?;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .with_context(|| format!("read {}", path.display()))?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tilrd-private-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tilrd_common::paths::private_dir(&dir).unwrap();
        dir
    }

    fn write_with_mode(path: &Path, mode: u32) {
        std::fs::write(path, "secret\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_private_file_is_read_and_a_missing_one_is_none() {
        let dir = scratch("read");
        let path = dir.join("secret");
        assert_eq!(read_secret(&path).unwrap(), None);
        write_with_mode(&path, 0o600);
        assert_eq!(read_secret(&path).unwrap().as_deref(), Some("secret\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_open_to_others_is_refused_with_its_mode_and_the_way_out() {
        let dir = scratch("open");
        let path = dir.join("secret");
        for mode in [0o644, 0o640, 0o604, 0o660] {
            write_with_mode(&path, mode);
            let err = read_secret(&path).unwrap_err().to_string();
            assert_eq!(
                err,
                format!(
                    "{0} is open to other users (mode {mode:04o}); it must be 0600: \
                     run `chmod 600 {0}`",
                    path.display()
                )
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_is_refused_even_when_it_points_at_a_private_file() {
        let dir = scratch("link");
        let target = dir.join("target");
        write_with_mode(&target, 0o600);
        let link = dir.join("secret");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = read_secret(&link).unwrap_err().to_string();
        assert!(err.contains("symbolic link"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_is_not_a_regular_file_is_refused() {
        let dir = scratch("kind");
        let path = dir.join("secret");
        std::fs::create_dir(&path).unwrap();
        let err = read_secret(&path).unwrap_err().to_string();
        assert!(err.contains("not a regular file"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_descriptor_that_was_opened_is_what_is_judged() {
        let dir = scratch("owner");
        let path = dir.join("secret");
        write_with_mode(&path, 0o600);
        // What `read_secret` judges is the metadata of the open file.
        let meta = File::open(&path).unwrap().metadata().unwrap();
        assert_eq!(judge_secret(&path, &meta, meta.uid()), Ok(()));
        // Another user's: the owner cannot be changed without root, the
        // judgement is given another uid instead.
        let err = judge_secret(&path, &meta, meta.uid() + 1).unwrap_err();
        assert!(
            err.contains("mode 0600") && err.contains("chmod 600"),
            "{err}"
        );
        assert!(
            err.contains(&format!(
                "belongs to another user (uid {}), not to this one (uid {})",
                meta.uid(),
                meta.uid() + 1
            )),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

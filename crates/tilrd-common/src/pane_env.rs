//! What the server and the pane provider agree on about a pane's surroundings:
//! the names of the variables in a pane's environment, the file of the pane
//! environment the server hands the provider, the largest packet of a pane
//! link, and descriptors kept across an exec. The server needs them without the
//! pane provider (`tilrd` built without its feature `panes`).

use std::io;
use std::os::fd::RawFd;

/// Name of the variable that tells what runs in a pane which pane it is in.
pub const PANE_ENV: &str = "TILR_PANE";

/// Variables systemd hands the server (a `Type=notify` unit, socket
/// activation, the watchdog) that are about the server only: a program in a
/// pane or an exec that knows them would act on them for a unit it is not.
pub const SERVICE_MANAGER_ENV: [&str; 6] = [
    "NOTIFY_SOCKET",
    "LISTEN_FDS",
    "LISTEN_FDNAMES",
    "LISTEN_PID",
    "WATCHDOG_USEC",
    "WATCHDOG_PID",
];

/// The user's `ZDOTDIR`, kept while zsh reads the wrapper's `.zshenv`.
pub const ZDOTDIR_ENV: &str = "TILR_ZDOTDIR";
/// Set when the pane set `HISTFILE` only because posix mode would use
/// ~/.sh_history; the wrapper un-exports it again.
pub const HISTFILE_ENV: &str = "TILR_BASH_UNEXPORT_HISTFILE";

/// The variable naming the file of the pane environment.
pub const PANES_ENV: &str = "TILR_PANES_ENV";
/// The entry of that file naming the directory of the panes' SSH agent sockets
/// (`<dir>/<pane id>.sock`); not put into the panes' environment.
pub const AGENT_DIR: &str = "TILR_PANES_AGENT_DIR";

/// Largest packet either side of a pane link takes.
pub const MAX_PACKET: usize = 64 << 20;

/// Set whether `fd` is closed when this process execs.
pub fn set_cloexec(fd: RawFd, close: bool) -> io::Result<()> {
    let flags = if close { libc::FD_CLOEXEC } else { 0 };
    // SAFETY: plain fcntl on a descriptor.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

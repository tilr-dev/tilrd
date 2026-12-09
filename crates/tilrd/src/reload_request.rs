//! Locate supervisors of this user's installation and request reload explicitly.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;

#[cfg(target_os = "macos")]
use anyhow::ensure;
use anyhow::{Context, Result};
use clap::Parser;

/// Discover before signalling: check children have the same command line as
/// their supervisor, but must never receive a reload signal themselves.
pub fn request(exe: &Path) -> Result<()> {
    let exe = std::fs::canonicalize(exe).context("resolve the installation path for reload")?;
    let supervisor = |pid| {
        process(pid).is_some_and(|(image, args)| {
            let image = std::fs::canonicalize(&image).unwrap_or(image);
            image == exe && is_supervisor(&args)
        })
    };
    for pid in selected(&processes()?, supervisor) {
        // Recheck after discovery; exited processes are harmless.
        if !supervisor(pid) {
            continue;
        }
        // SAFETY: kill has no memory-safety preconditions.
        if unsafe { libc::kill(pid, libc::SIGUSR1) } != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ESRCH) {
                return Err(err).with_context(|| format!("request reload from {pid}"));
            }
        }
    }
    Ok(())
}

/// Of `processes` (pid, parent), those to signal: the ones running the
/// installation as a server (`supervisor`), except the check children of
/// one, which run with its command line.
fn selected(processes: &[(i32, i32)], supervisor: impl Fn(i32) -> bool) -> Vec<i32> {
    let candidates: Vec<(i32, i32)> = processes
        .iter()
        .copied()
        .filter(|(pid, _)| supervisor(*pid))
        .collect();
    candidates
        .iter()
        .filter(|(_, parent)| !candidates.iter().any(|(pid, _)| pid == parent))
        .map(|(pid, _)| *pid)
        .collect()
}

/// Whether `args`, a command line of the installation's executable, is that of
/// a server: no subcommand, and not a pane process whose title replaced its
/// command line ([`is_pane_title`]).
fn is_supervisor(args: &[OsString]) -> bool {
    !is_pane_title(args) && crate::Cli::try_parse_from(args).is_ok_and(|cli| cli.command.is_none())
}

/// Whether `args` is the command line of a pane process after it put its title
/// there (`tilr_panes::title`): one argument `<argv0> pane --id <uuid> … [shell
/// <pid> in <cwd>…]` (on macOS followed by empty ones, as many as it started
/// with). It no longer has the subcommand `pane` and would read as a server
/// started with no arguments; it is told by its form instead, which holds
/// wherever the pane process sits in the process tree.
fn is_pane_title(args: &[OsString]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    const PANE: &[u8] = b" pane --id ";
    const SHELL: &[u8] = b" [shell ";
    let Some((title, rest)) = args.split_first() else {
        return false;
    };
    let title = title.as_bytes();
    if !rest.iter().all(|arg| arg.is_empty()) || !title.ends_with(b"]") {
        return false;
    }
    let Some(at) = title.windows(PANE.len()).position(|bytes| bytes == PANE) else {
        return false;
    };
    let after = &title[at + PANE.len()..];
    after
        .get(..36)
        .and_then(|id| std::str::from_utf8(id).ok())
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        && after.windows(SHELL.len()).any(|bytes| bytes == SHELL)
}

#[cfg(target_os = "linux")]
fn processes() -> Result<Vec<(i32, i32)>> {
    use std::os::unix::fs::MetadataExt;

    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let entries = std::fs::read_dir("/proc").context("list processes for reload")?;
    Ok(entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
            if pid <= 0 || entry.metadata().ok()?.uid() != uid {
                return None;
            }
            // A process can exit or become unreadable during discovery.
            let stat = std::fs::read(entry.path().join("stat")).ok()?;
            // comm is parenthesized and may itself contain spaces or ')'.
            let fields = stat.get(stat.iter().rposition(|byte| *byte == b')')? + 1..)?;
            let parent = std::str::from_utf8(fields)
                .ok()?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()?;
            Some((pid, parent))
        })
        .collect())
}

#[cfg(target_os = "macos")]
fn processes() -> Result<Vec<(i32, i32)>> {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() }.to_string();
    let output = Command::new("ps")
        .args(["-u", &uid, "-o", "pid=,ppid="])
        .output()
        .context("list this user's processes for reload")?;
    ensure!(output.status.success(), "cannot list processes for reload");
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
        })
        .collect())
}

#[cfg(target_os = "linux")]
fn process(pid: i32) -> Option<(PathBuf, Vec<OsString>)> {
    let dir = PathBuf::from(format!("/proc/{pid}"));
    let image = std::fs::read_link(dir.join("exe")).ok()?;
    // Linux appends this suffix when an atomic installation unlinks the
    // running image. The installation path remains the reload destination.
    use std::os::unix::ffi::OsStrExt;
    let bytes = image.as_os_str().as_bytes();
    let image = PathBuf::from(OsString::from_vec(
        bytes.strip_suffix(b" (deleted)").unwrap_or(bytes).to_vec(),
    ));
    let bytes = std::fs::read(dir.join("cmdline")).ok()?;
    let args = bytes
        .strip_suffix(&[0])?
        .split(|byte| *byte == 0)
        .map(|arg| OsString::from_vec(arg.to_vec()))
        .collect();
    Some((image, args))
}

#[cfg(target_os = "macos")]
fn process(pid: i32) -> Option<(PathBuf, Vec<OsString>)> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut bytes = vec![0u8; 1024 * 1024];
    let mut len = bytes.len();
    // SAFETY: mib and the output buffer are valid for their supplied lengths.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as _,
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    bytes.truncate(len);
    let argc = i32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?);
    let rest = bytes.get(4..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    let image = PathBuf::from(OsString::from_vec(rest[..end].to_vec()));
    // This is the path given to exec: `./tilrd` for a server started from
    // its installation folder. It is relative to that server's working
    // directory, which the server never changes, not to the caller's.
    let image = if image.is_relative() {
        working_directory(pid)?.join(image)
    } else {
        image
    };
    let rest = &rest[end..];
    let start = rest.iter().position(|byte| *byte != 0)?;
    let args = rest[start..]
        .split(|byte| *byte == 0)
        .take(usize::try_from(argc).ok()?)
        .map(|arg| OsString::from_vec(arg.to_vec()))
        .collect();
    Some((image, args))
}

#[cfg(target_os = "macos")]
fn working_directory(pid: i32) -> Option<PathBuf> {
    // SAFETY: proc_vnodepathinfo is plain data; all zeroes is a valid value.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as libc::c_int;
    // SAFETY: info is valid for writes of size bytes.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if filled != size {
        return None;
    }
    let path: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .as_flattened()
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    (!path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    const ID: &str = "a7b1fb2a-5ec6-4c3e-ad53-b2862f57937a";

    #[test]
    fn a_pane_process_with_its_title_is_not_a_supervisor() {
        let exe = "/tmp/second installation/tilrd";
        // Linux: one argument.
        let title = format!("{exe} pane --id {ID} --cols 100 [shell 4242 in /home/u: vim]");
        assert!(is_pane_title(&args(&[&title])));
        assert!(!is_supervisor(&args(&[&title])));
        // macOS: as many arguments as it started with, the rest empty.
        assert!(!is_supervisor(&args(&[&title, "", "", ""])));
        // Before its title is set, the subcommand tells it.
        assert!(!is_supervisor(&args(&[exe, "pane", "--id", ID])));
        // A server, also with a path that looks a little like a title.
        assert!(is_supervisor(&args(&[exe])));
        assert!(is_supervisor(&args(&["/x/ pane --id [shell ]/tilrd"])));
        assert!(is_supervisor(&args(&[exe, "--socket", "/tmp/s"])));
        assert!(!is_supervisor(&args(&[exe, "panes"])));
    }

    #[test]
    fn only_the_servers_are_selected_not_their_providers_panes_or_checks() {
        let exe = "/opt/tilr/tilrd";
        let title = format!("{exe} pane --id {ID} [shell 41 in /]");
        // pid, parent, command line.
        let tree: Vec<(i32, i32, Vec<OsString>)> = vec![
            (10, 1, args(&[exe, "--socket", "/tmp/s"])),
            // Its check child: the same command line.
            (11, 10, args(&[exe, "--socket", "/tmp/s"])),
            // The pane provider, and a pane process of it with its title.
            (20, 10, args(&[exe, "panes"])),
            (30, 20, args(&[&title])),
            // A pane process whose provider is gone.
            (31, 1, args(&[&title])),
            // A second server.
            (50, 1, args(&[exe])),
        ];
        let processes: Vec<(i32, i32)> = tree
            .iter()
            .map(|(pid, parent, _)| (*pid, *parent))
            .collect();
        let supervisor = |pid| {
            tree.iter()
                .find(|(candidate, _, _)| *candidate == pid)
                .is_some_and(|(_, _, args)| is_supervisor(args))
        };
        assert_eq!(selected(&processes, supervisor), [10, 50]);
    }
}

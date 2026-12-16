//! The pane provider's own reload (design D3 of `panes-out-of-core`). Told
//! `reloading` on its connection (the server is about to exec), it checks the
//! executable on disk (`state-formats`, then a check child that reads the state it
//! would be left) and, if it can, execs it in place: the bus descriptor and the
//! pipes to the pane processes cross the exec, the pane table in
//! `panes-<pid>.state` (`panes-state 1`, with `created_by`, `profile`, `sandboxed`
//! and the panes numbered input went to). The successor takes the panes, asks every
//! pane process to reload and says `Hello` again. When it cannot, it carries on with
//! the old code and says `Hello` again itself.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bytes::{Bytes, BytesMut};
use prost::Message;
use tilr_proto::{DeliveredInput, PaneInfo, PaneState, PanesState, ProvidedPane};
use tilrd_common::pane_env::PANES_RESUME_ENV;
use tilrd_common::{paths, reload};
use tokio::net::unix::pipe;
use tokio::sync::mpsc;

use super::host::{Detached, Event, Host, Pane, PaneId, attach};
use super::metrics::PaneCounters;
use crate::pty;

/// How long a reload waits for a pane process to take the input queued for it.
const DETACH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a reload waits for panes that are starting.
const STARTING_WAIT: Duration = Duration::from_secs(5);

/// Where this provider leaves its state for the one it execs.
fn state_path() -> PathBuf {
    paths::runtime_dir().join(format!("panes-{}.state", std::process::id()))
}

/// Where the copy of the state its successor is checked with goes.
fn check_path() -> PathBuf {
    paths::runtime_dir().join(format!("panes-{}.check.state", std::process::id()))
}

/// The state the previous provider left for this one; `None` if this process
/// was not exec'd by one.
pub fn take_state() -> Result<Option<PanesState>> {
    take_state_at(
        &state_path(),
        std::env::var_os(PANES_RESUME_ENV).as_deref(),
        std::process::id(),
    )
}

/// The state at `path`, if `marker` (`TILR_PANES_RESUME`) says this process
/// `pid` was exec'd by a provider that left it. Without the marker the process
/// starts afresh, and a file there is a stale one of a provider with the same
/// pid that died before its exec: removed, not taken.
fn take_state_at(
    path: &Path,
    marker: Option<&std::ffi::OsStr>,
    pid: u32,
) -> Result<Option<PanesState>> {
    if marker != Some(std::ffi::OsStr::new(&pid.to_string())) {
        if std::fs::remove_file(path).is_ok() {
            tracing::warn!(
                "removed {}: left by a pane provider that did not exec",
                path.display()
            );
        }
        return Ok(None);
    }
    reload::take_file(path)?
        .map(|bytes| decode(&bytes))
        .transpose()
}

fn decode(bytes: &[u8]) -> Result<PanesState> {
    let state = PanesState::decode(bytes).context("decode panes state")?;
    if !reload::format_matches(state.format, reload::PANES_STATE_FORMAT) {
        bail!(
            "panes state is in format {}, this provider reads {}",
            state.format,
            reload::PANES_STATE_FORMAT
        );
    }
    Ok(state)
}

/// The check child of a reload: read the copy of the state at `state` as the
/// successor would.
pub fn check(state: &Path) -> Result<()> {
    let state = decode(&reload::read_check_file(state)?)?;
    tilrd_common::fail::point("panes-resume")?;
    for provided in &state.panes {
        let pane = provided.pane.as_ref().context("a pane without its state")?;
        let info = pane
            .info
            .as_ref()
            .context("a pane without its description")?;
        info.pane_id
            .parse::<PaneId>()
            .with_context(|| format!("bad pane id {:?}", info.pane_id))?;
        if pane.to_pane < 0 || pane.from_pane < 0 {
            bail!("pane {} has no pipes", info.pane_id);
        }
    }
    Ok(())
}

/// Take the panes the previous provider left: attach their pipes and ask every pane
/// process to reload. Returns how many panes it took over.
pub fn resume(h: &mut Host, state: PanesState) -> usize {
    for provided in state.panes {
        let Some(pane) = provided.pane else { continue };
        let info = pane.info.unwrap_or_default();
        let Ok(pane_id) = info.pane_id.parse::<PaneId>() else {
            tracing::error!(pane = info.pane_id, "pane lost in reload: bad id");
            continue;
        };
        // SAFETY: the provider that exec'd this process left both descriptors open
        // for it and nothing else here owns them.
        let (to_pane, from_pane) = unsafe {
            (
                OwnedFd::from_raw_fd(pane.to_pane),
                OwnedFd::from_raw_fd(pane.from_pane),
            )
        };
        let pipes = pty::set_cloexec(to_pane.as_raw_fd(), true)
            .and_then(|()| pty::set_cloexec(from_pane.as_raw_fd(), true))
            .and_then(|()| {
                Ok((
                    pipe::Sender::from_owned_fd(to_pane)?,
                    pipe::Receiver::from_owned_fd(from_pane)?,
                ))
            });
        let (to_pane, from_pane) = match pipes {
            Ok(pipes) => pipes,
            Err(err) => {
                tracing::error!(pane = %pane_id, "pane lost in reload: {err}");
                continue;
            }
        };
        let detached = Detached {
            process: pty::Process::inherited(pane.pid),
            from_pane,
            unparsed: BytesMut::from(pane.unparsed.as_slice()),
        };
        let (sender, link) = attach(
            pane_id,
            to_pane,
            detached,
            h.events.clone(),
            Arc::clone(&h.metrics),
        );
        // An empty packet is the reload request.
        let _ = sender.send((Bytes::new(), None));
        h.panes.insert(
            pane_id,
            Pane {
                command: info.command,
                title: info.title,
                cwd: info.cwd,
                created_at_ms: info.created_at_ms,
                used_at_ms: info.used_at_ms.max(info.created_at_ms),
                cols: info.cols.clamp(1, u32::from(u16::MAX)) as u16,
                rows: info.rows.clamp(1, u32::from(u16::MAX)) as u16,
                pid: pane.pid,
                to_pane: sender,
                link,
                counters: PaneCounters::default(),
                tally: std::sync::Arc::default(),
                full_asked: false,
                probe_killed: false,
                created_by: provided.created_by,
                profile: provided.profile,
                sandboxed: provided.sandboxed,
            },
        );
    }
    // The callers whose numbered input went to the panes reconnect: their
    // identities are kept as a disconnected one's are.
    let now = Instant::now();
    for delivered in state.delivered {
        let panes: std::collections::HashSet<PaneId> = delivered
            .pane_ids
            .iter()
            .filter_map(|id| id.parse().ok())
            .filter(|id| h.panes.contains_key(id))
            .collect();
        if panes.is_empty() {
            continue;
        }
        h.input_retention
            .disconnect(delivered.identity.clone(), now);
        h.st.delivered.insert(delivered.identity, panes);
    }
    h.last_offer = state.last_offer;
    // The panes are not new: no `pane.created` is told for them.
    super::serve::seed_listed(h);
    h.panes.len()
}

/// The state to leave: the panes (`(pane, (to, from), unparsed)`) and the
/// descriptors that must survive the exec.
fn handover_state(
    h: &Host,
    panes: &[(PaneId, (RawFd, RawFd), Vec<u8>)],
) -> (PanesState, Vec<RawFd>) {
    let mut inherited = Vec::new();
    let panes = panes
        .iter()
        .filter_map(|(pane_id, (to_pane, from_pane), unparsed)| {
            let pane = h.panes.get(pane_id)?;
            inherited.extend([*to_pane, *from_pane]);
            Some(ProvidedPane {
                pane: Some(PaneState {
                    info: Some(PaneInfo {
                        pane_id: pane_id.to_string(),
                        cols: u32::from(pane.cols),
                        rows: u32::from(pane.rows),
                        command: pane.command.clone(),
                        title: pane.title.clone(),
                        cwd: pane.cwd.clone(),
                        viewers: 0,
                        created_at_ms: pane.created_at_ms,
                        pid: pane.pid,
                        viewed_by: Vec::new(),
                        used_at_ms: pane.used_at_ms,
                    }),
                    pid: pane.pid,
                    to_pane: *to_pane,
                    from_pane: *from_pane,
                    unparsed: unparsed.clone(),
                }),
                created_by: pane.created_by.clone(),
                profile: pane.profile.clone(),
                sandboxed: pane.sandboxed,
            })
        })
        .collect();
    let delivered =
        h.st.delivered
            .iter()
            .map(|(identity, panes)| DeliveredInput {
                identity: identity.clone(),
                pane_ids: panes.iter().map(ToString::to_string).collect(),
            })
            .collect();
    let state = PanesState {
        format: reload::PANES_STATE_FORMAT,
        panes,
        delivered,
        last_offer: h.last_offer,
    };
    (state, inherited)
}

/// The bus descriptor the provider was started with (`TILR_BUS_FD`): it crosses
/// the exec, and the successor says `Hello` on it.
fn bus_fd() -> Option<RawFd> {
    std::env::var(tilr_bus::env::BUS_FD)
        .ok()?
        .parse()
        .ok()
        .filter(|fd| *fd >= 0)
}

/// Wait for `work` while handling the events that come meanwhile. `None` if the
/// provider is to shut down.
async fn while_serving<T>(
    h: &mut Host,
    events: &mut mpsc::UnboundedReceiver<Event>,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return Some(done),
            event = events.recv() => match event {
                None | Some(Event::Shutdown) => return None,
                Some(Event::Reload(done)) => {
                    let _ = done.send(());
                }
                Some(event) => h.on_event(event).await,
            },
        }
    }
}

/// Wait, serving, until no pane is starting: a half-started pane is not carried
/// over. `None` if the provider is to shut down, `Some(false)` if one still starts.
async fn none_starting(h: &mut Host, events: &mut mpsc::UnboundedReceiver<Event>) -> Option<bool> {
    let deadline = tokio::time::Instant::now() + STARTING_WAIT;
    while !h.starting.is_empty() {
        let event = tokio::select! {
            event = events.recv() => event,
            () = tokio::time::sleep_until(deadline) => return Some(false),
        };
        match event {
            None | Some(Event::Shutdown) => return None,
            Some(Event::Reload(done)) => {
                let _ = done.send(());
            }
            Some(event) => h.on_event(event).await,
        }
    }
    Some(true)
}

/// Replace this process with the executable on disk, which carries on with the
/// same panes. Returns only if that did not happen: `true` if the provider is to
/// shut down, `false` if it carries on itself.
pub async fn reload(h: &mut Host, events: &mut mpsc::UnboundedReceiver<Event>) -> bool {
    match none_starting(h, events).await {
        None => return true,
        Some(false) => {
            tracing::error!("not reloading: a pane is still starting");
            return false;
        }
        Some(true) => {}
    }
    let exe = tilrd_common::exe();
    let Some(formats) = while_serving(h, events, reload::check_executable(exe)).await else {
        return true;
    };
    if let Err(err) = formats {
        tracing::error!("not reloading: {err:#}");
        return false;
    }
    let panes = h
        .panes
        .iter()
        .map(|(&pane_id, pane)| (pane_id, pane.link.fds, Vec::new()))
        .collect::<Vec<_>>();
    let state = handover_state(h, &panes).0.encode_to_vec();
    let check = reload::check_successor(
        exe,
        std::env::args_os().skip(1).collect(),
        check_path(),
        &state,
    );
    let Some(checked) = while_serving(h, events, check).await else {
        return true;
    };
    if let Err(err) = checked {
        tracing::error!("not reloading: the new executable could not resume: {err:#}");
        return false;
    }
    match none_starting(h, events).await {
        None => return true,
        Some(false) => {
            tracing::error!("not reloading: a pane is still starting");
            return false;
        }
        Some(true) => {}
    }
    tracing::info!(exe = %exe.display(), panes = h.panes.len(), "reloading");

    // Stop reading from the pane processes, each between two packets.
    for pane in h.panes.values() {
        pane.link.stop_reader.notify_one();
    }
    let mut detached = HashMap::new();
    for (&pane_id, pane) in &mut h.panes {
        if let Ok(Some(reader)) = (&mut pane.link.reader).await {
            detached.insert(pane_id, reader);
        }
    }
    // Deal with what came before this point; it also drops the panes whose
    // process turned out to be gone.
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Shutdown => return true,
            Event::Reload(done) => {
                let _ = done.send(());
            }
            event => h.on_event(event).await,
        }
    }
    // Let each pane process take the input queued for it, then stop writing: all
    // of them within one DETACH_TIMEOUT, so that however many are stuck the
    // successor says `Hello` well within the server's limit.
    let waits: Vec<_> = h
        .panes
        .iter_mut()
        .filter(|(pane_id, _)| detached.contains_key(*pane_id))
        .map(|(&pane_id, pane)| {
            pane.to_pane = mpsc::unbounded_channel().0;
            (pane_id, &mut pane.link.writer)
        })
        .collect();
    let (ids, writers): (Vec<_>, Vec<_>) = waits.into_iter().unzip();
    let written = each_by(writers, tokio::time::Instant::now() + DETACH_TIMEOUT).await;
    let mut handed_over = Vec::new();
    let mut stuck = Vec::new();
    for (pane_id, written) in ids.into_iter().zip(written) {
        let Some(reader) = detached.remove(&pane_id) else {
            continue;
        };
        if let Some(Ok(Some(to_pane))) = written {
            handed_over.push((pane_id, to_pane, reader));
            continue;
        }
        tracing::error!(pane = %pane_id, "pane process is stuck, closing it");
        if let Some(pane) = h.panes.get_mut(&pane_id) {
            pane.link.writer.abort();
            // SAFETY: kill has no memory-safety preconditions.
            unsafe {
                libc::kill(pane.pid as libc::pid_t, libc::SIGKILL);
            }
        }
        stuck.push((pane_id, reader.process));
    }
    // The killed ones are reaped within one more DETACH_TIMEOUT, all together.
    let reap_by = tokio::time::Instant::now() + DETACH_TIMEOUT;
    for (pane_id, mut process) in stuck {
        if tokio::time::timeout_at(reap_by, process.wait())
            .await
            .is_err()
        {
            tokio::spawn(async move { process.wait().await });
        }
        h.on_event(Event::PaneLinkClosed {
            pane_id,
            exit_code: None,
            error: None,
        })
        .await;
    }
    // What is queued for the broker goes before the exec.
    h.flush().await;
    let err = match tilrd_common::fail::point("panes-reload-before-exec") {
        Ok(()) => exec_successor(h, &handed_over),
        Err(err) => err,
    };
    tracing::error!("reload failed: {err:#}");
    // Carry on as before.
    for (pane_id, to_pane, reader) in handed_over {
        let (sender, link) = attach(
            pane_id,
            to_pane,
            reader,
            h.events.clone(),
            Arc::clone(&h.metrics),
        );
        if let Some(pane) = h.panes.get_mut(&pane_id) {
            pane.to_pane = sender;
            pane.link = link;
        }
    }
    false
}

/// Wait for each of `waits` up to one `deadline`: what each gave, or `None` for
/// one not done by then. However many there are, it is over by the deadline.
async fn each_by<F: std::future::Future + Unpin>(
    waits: Vec<F>,
    deadline: tokio::time::Instant,
) -> Vec<Option<F::Output>> {
    let mut done = Vec::with_capacity(waits.len());
    for wait in waits {
        done.push(tokio::time::timeout_at(deadline, wait).await.ok());
    }
    done
}

/// Exec the executable on disk, leaving it the bus descriptor, the pipes to the
/// pane processes and the pane table. Returns only on failure, with every
/// descriptor as it was.
fn exec_successor(h: &Host, panes: &[(PaneId, pipe::Sender, Detached)]) -> anyhow::Error {
    let panes: Vec<_> = panes
        .iter()
        .map(|(pane_id, to_pane, reader)| {
            (
                *pane_id,
                (to_pane.as_raw_fd(), reader.from_pane.as_raw_fd()),
                reader.unparsed.to_vec(),
            )
        })
        .collect();
    let (state, mut inherited) = handover_state(h, &panes);
    let Some(bus) = bus_fd() else {
        return anyhow::anyhow!("no bus descriptor ({}) to hand over", tilr_bus::env::BUS_FD);
    };
    inherited.push(bus);
    let file = state_path();
    if let Err(err) = reload::write_file(&file, &state.encode_to_vec()) {
        return err.context("write state file");
    }
    let set_inheritable = |inheritable: bool| {
        inherited
            .iter()
            .try_for_each(|&fd| pty::set_cloexec(fd, !inheritable))
    };
    let exe = tilrd_common::exe();
    let program = match tilrd_common::fail::point("panes-reload-exec-missing") {
        Ok(()) => exe.to_path_buf(),
        Err(_) => exe.with_extension("missing"),
    };
    let mut command = std::process::Command::new(&program);
    command.args(std::env::args_os().skip(1));
    command.env(PANES_RESUME_ENV, std::process::id().to_string());
    reload::hold_signals(&mut command);
    // Held first: no thread starts a child while the descriptors are
    // inheritable, so none of them leaks into one.
    let err = match reload::hold_everywhere() {
        Ok(()) => {
            let err = match set_inheritable(true) {
                Ok(()) => {
                    let err = command.exec();
                    reload::ignore_sigpipe();
                    anyhow::Error::new(err).context(format!("exec {}", program.display()))
                }
                Err(err) => anyhow::Error::new(err).context("make descriptors inheritable"),
            };
            let _ = set_inheritable(false);
            reload::release_everywhere();
            err
        }
        Err(err) => {
            reload::release_everywhere();
            err
        }
    };
    let _ = std::fs::remove_file(file);
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tilr-panes-state-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("panes-42.state");
        let state = PanesState {
            format: reload::PANES_STATE_FORMAT,
            last_offer: 7,
            ..PanesState::default()
        };
        std::fs::write(&path, state.encode_to_vec()).unwrap();
        path
    }

    #[test]
    fn a_provider_started_afresh_removes_a_stale_state_file_of_its_pid() {
        let path = state_file("stale");
        assert!(take_state_at(&path, None, 42).unwrap().is_none());
        assert!(!path.exists(), "the stale file is removed");
        let path = state_file("other");
        let other = std::ffi::OsStr::new("41");
        assert!(take_state_at(&path, Some(other), 42).unwrap().is_none());
        assert!(!path.exists());
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_panes_are_waited_for_within_one_deadline_together() {
        let start = tokio::time::Instant::now();
        let waits: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = u8>>>> = vec![
            Box::pin(std::future::pending()),
            Box::pin(async { 1 }),
            Box::pin(std::future::pending()),
            Box::pin(std::future::pending()),
        ];
        let done = each_by(waits, start + DETACH_TIMEOUT).await;
        assert_eq!(done, [None, Some(1), None, None]);
        // Three stuck panes cost one DETACH_TIMEOUT, not three.
        assert_eq!(start.elapsed(), DETACH_TIMEOUT);
    }

    #[test]
    fn a_provider_execd_by_its_predecessor_takes_its_state() {
        let path = state_file("ours");
        let marker = std::ffi::OsStr::new("42");
        let state = take_state_at(&path, Some(marker), 42).unwrap().unwrap();
        assert_eq!(state.last_offer, 7);
        assert!(!path.exists(), "taken once");
    }
}

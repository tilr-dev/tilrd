//! The pane host: the pane table of the pane provider and the link to every pane
//! process (start, packets both ways, exits), in one actor task ([`Host::run`]);
//! the link tasks and the handlers of `pane.*` ([`super::serve`]) talk to it with
//! [`Event`]s, a handler's part as a closure ([`HostHandle::with`]).
//!
//! Each pane is its own process (`tilrd pane`, [`crate::pane`]), a child of the
//! provider: it owns the pty, the shell and the screen model, and talks to the host
//! over its stdin and stdout ([`crate::link`]). A reload of the provider execs it
//! in place and hands the pipes and the pane table over ([`super::reload`]).

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::fd::{AsRawFd, RawFd};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use bytes::{Bytes, BytesMut};
use tilr_bus::{Bus, BusError};
use tilr_proto::{
    ClientMessage, ClipboardWrite, CreatePane, Error as ProtoError, PaneExited, PaneStatus,
    client_message::Msg,
};
use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::process::Command;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::metrics::{Metrics, PaneCounters};
use super::serve::{self, PanesState};
use crate::link::{self, FrameHead};
use crate::pane::{DEFAULT_COLS, DEFAULT_ROWS};
use crate::pty;
use tilrd_common::time::now_ms;

/// A pane, by the id made up when it was created; on the wire in its text form.
pub type PaneId = Uuid;
/// A packet for a pane process; with a caller's input, when the provider took it
/// (`tilrd_route_input_seconds`).
pub type ToPane = (Bytes, Option<Instant>);

const READ_BUF: usize = 64 * 1024;
/// How long a stopping provider waits for its pane processes, which take up to
/// 2 s to end a program that ignores SIGHUP.
const PANE_STOP: Duration = Duration::from_secs(3);
/// How long a delivery identity whose connections are gone is kept: its input is
/// applied at most once across reconnects within it.
pub const INPUT_RETENTION: Duration = Duration::from_secs(60 * 60);
/// How often the retention of input is looked at.
const TICK: Duration = Duration::from_secs(1);

/// Disconnect deadlines of the delivery identities, local to this incarnation.
#[derive(Default)]
pub struct InputRetention {
    pub disconnected: HashMap<String, Instant>,
}

impl InputRetention {
    pub fn disconnect(&mut self, identity: String, now: Instant) {
        if !identity.is_empty() {
            self.disconnected.entry(identity).or_insert(now);
        }
    }

    pub fn reconnect(&mut self, identity: &str) {
        self.disconnected.remove(identity);
    }

    pub fn expire(&mut self, now: Instant, retention: Duration) -> Vec<String> {
        let mut expired = Vec::new();
        self.disconnected.retain(|identity, disconnected| {
            if now.saturating_duration_since(*disconnected) >= retention {
                expired.push(identity.clone());
                false
            } else {
                true
            }
        });
        expired
    }
}

/// What the actor is told.
pub enum Event {
    /// The pane process has its program running.
    PaneStarted {
        pane_id: PaneId,
    },
    /// A frame (or another relayed packet) of a pane process.
    PaneOutput {
        pane_id: PaneId,
        packet: Bytes,
        head: Option<FrameHead>,
    },
    /// Title or working directory changed inside the pane.
    PaneStatus {
        pane_id: PaneId,
        status: PaneStatus,
    },
    /// The program in the pane copied to the clipboard (OSC 52).
    PaneCopy {
        pane_id: PaneId,
        copy: ClipboardWrite,
    },
    PaneInputAck {
        pane_id: PaneId,
        ack: tilr_proto::PaneInputAck,
    },
    PaneActivity {
        pane_id: PaneId,
        activity: tilr_proto::PaneActivity,
    },
    /// The answer to a text request (`pane.read`).
    Text {
        pane_id: PaneId,
        packet: Bytes,
    },
    /// The pane process is gone, and its program with it. `exit_code` is the
    /// program's, if the process got to report it; `error` is why the program
    /// could not be started.
    PaneLinkClosed {
        pane_id: PaneId,
        exit_code: Option<i32>,
        error: Option<String>,
    },
    /// Work of a handler, run on the actor.
    With(Box<dyn FnOnce(&mut Host) + Send>),
    /// The connection to the broker is up (or up again after a reload of the server).
    Connected(Bus),
    /// The server reloads: hand over to the executable on disk, or answer `done`
    /// and carry on (the connection then says `Hello` again).
    Reload(oneshot::Sender<()>),
    Tick,
    Shutdown,
}

/// The way to the actor; cheap to clone.
#[derive(Clone)]
pub struct HostHandle(pub mpsc::UnboundedSender<Event>);

impl HostHandle {
    /// Run `f` on the actor, after what is queued.
    pub fn with(&self, f: impl FnOnce(&mut Host) + Send + 'static) -> Result<(), BusError> {
        self.0.send(Event::With(Box::new(f))).map_err(|_| gone())
    }

    /// Queue `f` on the actor now and get what it returns later.
    pub fn queue<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Host) -> R + Send + 'static,
    ) -> Result<oneshot::Receiver<R>, BusError> {
        let (tx, rx) = oneshot::channel();
        self.with(move |h| {
            let _ = tx.send(f(h));
        })?;
        Ok(rx)
    }

    pub fn send(&self, event: Event) -> bool {
        self.0.send(event).is_ok()
    }
}

/// What a call answers once the provider is going away.
pub fn gone() -> BusError {
    BusError::unavailable("the pane provider is shutting down")
}

pub struct Pane {
    pub command: Vec<String>,
    pub title: String,
    pub cwd: String,
    pub created_at_ms: u64,
    /// When a caller last watched the pane or sent input (`PaneInfo.used_at_ms`).
    pub used_at_ms: u64,
    pub cols: u16,
    pub rows: u16,
    pub pid: u32,
    pub to_pane: mpsc::UnboundedSender<ToPane>,
    pub link: Link,
    /// What `metrics.text` reports for the pane.
    pub counters: PaneCounters,
    /// What its `pane.output` streams count.
    pub tally: Arc<super::metrics::FrameTally>,
    /// A full frame is asked for and has not come yet.
    pub full_asked: bool,
    /// A probe timeout has already signalled this process; await link closure.
    pub probe_killed: bool,
    /// `PaneInfo.created_by`: the identity that created the pane.
    pub created_by: String,
    /// `PaneInfo.profile` and `PaneInfo.sandboxed`: the profile it was created
    /// with, empty for none, and whether that one runs it in a sandbox.
    pub profile: String,
    pub sandboxed: bool,
}

/// The tasks moving packets to and from one pane process.
pub struct Link {
    /// Ends with the pipe once the `to_pane` sender is dropped and everything
    /// queued is written; with `None` if the pane process stopped reading.
    pub writer: JoinHandle<Option<pipe::Sender>>,
    /// Ends with `None` when the pane process is gone, or with what it held when
    /// asked to stop.
    pub reader: JoinHandle<Option<Detached>>,
    pub stop_reader: Arc<Notify>,
    /// The pipes to and from the pane process, as a successor would be handed them.
    pub fds: (RawFd, RawFd),
}

/// What a stopped reader hands back: enough to start it again, here or in the
/// provider that takes over.
pub struct Detached {
    pub process: pty::Process,
    pub from_pane: pipe::Receiver,
    /// Bytes read that do not yet make a whole packet.
    pub unparsed: BytesMut,
}

/// A pane whose process has not yet reported that its program runs; callers do
/// not see it until then.
pub struct Starting {
    pub pane: Pane,
}

pub struct Host {
    pub events: HostHandle,
    pub panes: HashMap<PaneId, Pane>,
    pub starting: HashMap<PaneId, Starting>,
    /// Environment added to every pane process, and so to its program.
    pub pane_env: Vec<(OsString, OsString)>,
    /// Where the server makes the SSH agent socket of each pane
    /// (`<dir>/<pane id>.sock`); `None`: no agent forwarding.
    pub agent_dir: Option<std::path::PathBuf>,
    pub input_retention: InputRetention,
    /// What `pane.*` keeps ([`serve`]).
    pub st: PanesState,
    pub metrics: Arc<Metrics>,
    /// The connection to the broker, once up.
    pub bus: Option<Bus>,
    /// Events for the broker, sent in order by one task.
    pub emitter: Option<mpsc::UnboundedSender<Emit>>,
    /// `OfferRequest.offer_id` of the last copy handed to the clipboard.
    pub last_offer: u64,
}

/// What the emitter task sends, in order.
pub enum Emit {
    /// An event scoped to a pane and owned by its creator.
    Event {
        subject: &'static str,
        payload: Bytes,
        scope: String,
        owner: String,
    },
    /// A copy made in a pane, for the clipboard (`clipboard.offer`).
    Copy {
        pane_id: PaneId,
        creator: String,
        offer_id: u64,
        copy: ClipboardWrite,
    },
    /// Run once everything before it is sent.
    Then(Box<dyn FnOnce() + Send>),
    /// Answered once everything before it is sent.
    Flush(oneshot::Sender<()>),
}

impl Host {
    pub fn new(
        events: HostHandle,
        pane_env: Vec<(OsString, OsString)>,
        agent_dir: Option<std::path::PathBuf>,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            events,
            panes: HashMap::new(),
            starting: HashMap::new(),
            pane_env,
            agent_dir,
            input_retention: InputRetention::default(),
            st: PanesState::default(),
            metrics,
            bus: None,
            emitter: None,
            last_offer: 0,
        }
    }

    /// Until told to shut down; then the panes end with the provider.
    pub async fn run(mut self, mut events: mpsc::UnboundedReceiver<Event>) {
        let ticks = self.events.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                if !ticks.send(Event::Tick) {
                    break;
                }
            }
        });
        while let Some(event) = events.recv().await {
            match event {
                Event::Shutdown => break,
                Event::Reload(done) => {
                    let shut_down = super::reload::reload(&mut self, &mut events).await;
                    if !shut_down {
                        super::serve::sessions_end_with_reload(&mut self);
                    }
                    let _ = done.send(());
                    if shut_down {
                        break;
                    }
                }
                event => self.on_event(event).await,
            }
        }
        tracing::info!("shutting down, closing {} pane(s)", self.panes.len());
        self.stop_panes().await;
    }

    /// Close the pipe to every pane process and wait, up to [`PANE_STOP`], until
    /// each has exited.
    async fn stop_panes(&mut self) {
        let deadline = tokio::time::Instant::now() + PANE_STOP;
        let mut readers = Vec::new();
        for (_, pane) in self.panes.drain() {
            drop(pane.to_pane);
            drop(tokio::time::timeout_at(deadline, pane.link.writer).await);
            readers.push(pane.link.reader);
        }
        for reader in readers {
            let _ = tokio::time::timeout_at(deadline, reader).await;
        }
    }

    pub async fn on_event(&mut self, event: Event) {
        match event {
            Event::PaneStarted { pane_id } => self.on_pane_started(pane_id),
            Event::PaneOutput {
                pane_id,
                packet,
                head,
            } => self.on_pane_output(pane_id, packet, head).await,
            Event::PaneStatus { pane_id, status } => {
                if let Some(pane) = self.panes.get_mut(&pane_id) {
                    pane.title = status.title;
                    if !status.cwd.is_empty() {
                        pane.cwd = status.cwd;
                    }
                    serve::panes_changed(self);
                }
            }
            Event::PaneInputAck { pane_id, ack } => {
                if let Some(pane) = self.panes.get_mut(&pane_id)
                    && (pane.cols != ack.cols as u16 || pane.rows != ack.rows as u16)
                {
                    pane.cols = ack.cols as u16;
                    pane.rows = ack.rows as u16;
                    serve::panes_changed(self);
                }
                serve::input_ack(self, pane_id, &ack);
            }
            Event::PaneActivity { pane_id, activity } => {
                if self.panes.contains_key(&pane_id) {
                    serve::activity(self, pane_id, &activity);
                }
            }
            Event::PaneCopy { pane_id, copy } => self.on_pane_copy(pane_id, copy),
            Event::Text { pane_id, packet } => serve::text_reply(self, pane_id, packet),
            Event::PaneLinkClosed {
                pane_id,
                exit_code,
                error,
            } => self.on_pane_link_closed(pane_id, exit_code, error),
            Event::With(f) => f(self),
            Event::Connected(bus) => self.connected(bus),
            Event::Tick => self.expire_input(Instant::now()),
            // Handled by the event loop.
            Event::Reload(done) => {
                let _ = done.send(());
            }
            Event::Shutdown => {}
        }
    }

    /// The connection is up: events go out on it, in order.
    fn connected(&mut self, bus: Bus) {
        let (tx, mut rx) = mpsc::unbounded_channel::<Emit>();
        let sender = bus.clone();
        tokio::spawn(async move {
            while let Some(emit) = rx.recv().await {
                match emit {
                    Emit::Event {
                        subject,
                        payload,
                        scope,
                        owner,
                    } => {
                        let _ = sender.emit_scoped(subject, payload, &scope, &owner).await;
                    }
                    Emit::Copy {
                        pane_id,
                        creator,
                        offer_id,
                        copy,
                    } => {
                        // Not in the way of the events: a slow clipboard holds up
                        // only its own copy.
                        let bus = sender.clone();
                        tokio::spawn(async move {
                            super::clipboard::offer(&bus, pane_id, &creator, offer_id, copy).await;
                        });
                    }
                    Emit::Then(then) => then(),
                    Emit::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        self.emitter = Some(tx);
        self.bus = Some(bus);
    }

    /// Run `then` once every event queued before it is on the connection: the
    /// reply of a call goes after the events it caused (`pane.created` before the
    /// answer of `pane.create`).
    pub fn then(&self, then: impl FnOnce() + Send + 'static) {
        match &self.emitter {
            Some(emitter) => {
                if let Err(mpsc::error::SendError(Emit::Then(then))) =
                    emitter.send(Emit::Then(Box::new(then)))
                {
                    then();
                }
            }
            None => then(),
        }
    }

    /// Emit `subject` scoped to the pane `pane_id`, owned by its creator.
    pub fn emit(&self, subject: &'static str, pane_id: PaneId, creator: &str, payload: Vec<u8>) {
        if let Some(emitter) = &self.emitter {
            let _ = emitter.send(Emit::Event {
                subject,
                payload: payload.into(),
                scope: tilr_bus::methods::events::pane_scope(&pane_id.to_string()),
                owner: creator.to_owned(),
            });
        }
    }

    /// Wait until every event queued so far is written to the connection.
    pub async fn flush(&self) {
        if let Some(emitter) = &self.emitter {
            let (done, flushed) = oneshot::channel();
            if emitter.send(Emit::Flush(done)).is_ok() {
                let _ = flushed.await;
            }
        }
        if let Some(bus) = &self.bus {
            let _ = bus.flush().await;
        }
    }

    /// A copy the program in a pane made (OSC 52): handed to the server's
    /// clipboard, which tells it to the watchers of the pane.
    fn on_pane_copy(&mut self, pane_id: PaneId, copy: ClipboardWrite) {
        let Some(pane) = self.panes.get(&pane_id) else {
            return;
        };
        let creator = pane.created_by.clone();
        self.last_offer += 1;
        if let Some(emitter) = &self.emitter {
            let _ = emitter.send(Emit::Copy {
                pane_id,
                creator,
                offer_id: self.last_offer,
                copy,
            });
        }
    }

    fn on_pane_started(&mut self, pane_id: PaneId) {
        let Some(Starting { pane }) = self.starting.remove(&pane_id) else {
            return;
        };
        tracing::info!(pane = %pane_id, cols = pane.cols, rows = pane.rows, "pane created");
        self.panes.insert(pane_id, pane);
        serve::panes_changed(self);
    }

    /// Pass a pane's frame on to its watchers.
    async fn on_pane_output(&mut self, pane_id: PaneId, packet: Bytes, head: Option<FrameHead>) {
        if !self.panes.contains_key(&pane_id) {
            return;
        }
        // reconnect-unwatched-output:<pane>: frame received with no watchers, before passing it on.
        #[cfg(feature = "failpoints")]
        if head.is_some() && !serve::watched(&self.st, pane_id) {
            tilrd_common::fail::point_async(format!("reconnect-unwatched-output:{pane_id}")).await;
        }
        let Some(pane) = self.panes.get_mut(&pane_id) else {
            return;
        };
        pane.counters.frames += 1;
        pane.counters.frame_bytes += packet.len() as u64;
        if head.is_some_and(|head| head.full) {
            pane.full_asked = false;
        }
        if let Some(head) = head {
            serve::pane_output(self, pane_id, head, &packet);
        }
    }

    fn on_pane_link_closed(
        &mut self,
        pane_id: PaneId,
        exit_code: Option<i32>,
        error: Option<String>,
    ) {
        if let Some(starting) = self.starting.remove(&pane_id) {
            let reason = error.unwrap_or_else(|| "pane process died during startup".into());
            if starting.pane.sandboxed {
                crate::sandbox::remove_pane_dir(
                    &crate::sandbox::server_dirs().runtime,
                    &pane_id.to_string(),
                );
            }
            serve::create_failed(self, pane_id, &reason);
            return;
        }
        let Some(pane) = self.panes.remove(&pane_id) else {
            return;
        };
        let exit_code = exit_code.unwrap_or_else(|| {
            tracing::error!(pane = %pane_id, "pane process died, taking its program with it");
            -1
        });
        tracing::info!(pane = %pane_id, exit_code, "pane exited");
        serve::panes_changed(self);
        serve::exited(self, pane_id, &pane.created_by, exit_code);
    }

    /// Tell every pane process to forget the counters of `identity`.
    pub fn forget_input(&self, identity: &str) {
        if identity.is_empty() {
            return;
        }
        let command = ClientMessage {
            input_identity: identity.to_owned(),
            input_forget: true,
            ..Default::default()
        };
        let packet = tilr_proto::encode(&command);
        for pane in self.panes.values() {
            let _ = pane.to_pane.send((packet.clone(), None));
        }
    }

    /// Forget the input of identities disconnected for longer than they are kept:
    /// on every tick, and as a connection makes its session, as `tilr.v1`'s
    /// `Hello` did.
    pub fn expire_input(&mut self, now: Instant) {
        // Tests can expire disconnected identities without waiting an hour.
        let retention = if tilrd_common::fail::point("input-retention").is_err() {
            Duration::ZERO
        } else {
            INPUT_RETENTION
        };
        let expired = self.input_retention.expire(now, retention);
        for identity in &expired {
            self.forget_input(identity);
        }
        if !expired.is_empty() {
            serve::forget_delivered(self);
        }
    }

    /// Start a pane process for `create`, created by `creator`, with `extra_env`
    /// added to the environment every pane gets, inside `sandbox` when given (a
    /// sandboxed profile's: handed over in a file the pane process's arguments
    /// name). It is answered once the process reports that its program runs, or
    /// that it could not start. An error of the handover starts with `sandbox: `.
    pub fn create_pane(
        &mut self,
        create: &CreatePane,
        creator: String,
        profile: String,
        extra_env: &[(OsString, OsString)],
        sandbox: Option<&crate::sandbox::Handover>,
    ) -> Result<PaneId> {
        let cols = create.cols.clamp(1, u32::from(u16::MAX)) as u16;
        let rows = create.rows.clamp(1, u32::from(u16::MAX)) as u16;
        let pane_id = PaneId::new_v4();
        let sandbox_args = match sandbox {
            Some(handover) => handover
                .write(&pane_id.to_string())
                .map_err(anyhow::Error::msg)?
                .to_vec(),
            None => Vec::new(),
        };
        let cwd = start_dir(&create.cwd);
        let mut env = self.pane_env.clone();
        env.extend_from_slice(extra_env);
        if let Some(dir) = &self.agent_dir {
            env.push((
                OsString::from(AGENT_SOCK_ENV),
                dir.join(format!("{pane_id}.sock")).into_os_string(),
            ));
        }
        let started = start_pane_process(
            pane_id,
            create,
            &cwd,
            cols,
            rows,
            &sandbox_args,
            &env,
            self.events.clone(),
            Arc::clone(&self.metrics),
        );
        let (pid, to_pane, link) = match started {
            Ok(started) => started,
            Err(err) => {
                if let Some(handover) = sandbox {
                    crate::sandbox::remove_pane_dir(&handover.dirs.runtime, &pane_id.to_string());
                }
                return Err(err);
            }
        };
        let created_at_ms = now_ms();
        let pane = Pane {
            command: create.command.clone(),
            title: String::new(),
            cwd,
            created_at_ms,
            used_at_ms: created_at_ms,
            cols,
            rows,
            pid,
            to_pane,
            link,
            counters: PaneCounters::default(),
            tally: Arc::default(),
            full_asked: false,
            probe_killed: false,
            created_by: creator,
            profile,
            sandboxed: sandbox.is_some(),
        };
        self.starting.insert(pane_id, Starting { pane });
        Ok(pane_id)
    }
}

/// The variable the SSH agent socket of a pane is named by in its environment.
pub const AGENT_SOCK_ENV: &str = "SSH_AUTH_SOCK";

/// Ask the pane for a full frame, unless one is asked for already. A subscribe is
/// what makes a pane send one.
pub fn ask_full_frame(pane_id: PaneId, pane: &mut Pane) {
    if pane.full_asked {
        return;
    }
    pane.full_asked = true;
    let ask = ClientMessage::from(Msg::Subscribe(tilr_proto::Subscribe {
        pane_id: pane_id.to_string(),
    }));
    let _ = pane.to_pane.send((tilr_proto::encode(&ask), None));
}

/// The directory a new pane starts in: the one asked for, or the home directory
/// when none was asked for or one that is not on this machine.
fn start_dir(requested: &str) -> String {
    if !requested.is_empty() && std::path::Path::new(requested).is_dir() {
        return requested.to_owned();
    }
    std::env::home_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Start the pane process, which opens the pty and runs the program, and wire it
/// to the actor over its stdin and stdout. Returns its pid, the sender for packets
/// going to it, and the tasks behind both directions.
#[expect(
    clippy::too_many_arguments,
    reason = "all of it describes the new pane"
)]
fn start_pane_process(
    pane_id: PaneId,
    create: &CreatePane,
    cwd: &str,
    cols: u16,
    rows: u16,
    sandbox_args: &[OsString],
    env: &[(OsString, OsString)],
    events: HostHandle,
    metrics: Arc<Metrics>,
) -> Result<(u32, mpsc::UnboundedSender<ToPane>, Link)> {
    let mut cmd = Command::new(tilrd_common::exe());
    // What `ps` shows of a pane for as long as it lives: a reload execs the pane
    // process with these same arguments.
    cmd.arg("pane").args(["--id", &pane_id.to_string()]);
    if cols != DEFAULT_COLS {
        cmd.args(["--cols", &cols.to_string()]);
    }
    if rows != DEFAULT_ROWS {
        cmd.args(["--rows", &rows.to_string()]);
    }
    if !cwd.is_empty() {
        cmd.args(["--cwd", cwd]);
    }
    // A sandboxed pane's `--sandbox <file>`: the request is in the file.
    cmd.args(sandbox_args);
    if !create.command.is_empty() {
        cmd.arg("--").args(&create.command);
    }
    // What the runner gave the provider is not the pane's: its bus connection
    // would let a program in the pane speak as the provider.
    for name in tilrd_common::pane_env::INSTANCE_ENV {
        cmd.env_remove(name);
    }
    cmd.env_remove(tilrd_common::pane_env::PANES_RESUME_ENV);
    cmd.envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    // A session of its own: what goes to the provider's process group (the
    // runner's SIGTERM) is not the pane's business. The provider ends the pane by
    // closing its stdin.
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child =
        tilrd_common::reload::spawn_unblocked(|| cmd.spawn()).context("spawn pane process")?;
    let pid = child.id().context("pane process pid")?;
    // Plain pipes rather than tokio's child handles: on a reload they are handed
    // to the next provider as bare descriptors.
    let to_pane = child.stdin.take().context("pane process stdin")?;
    let from_pane = child.stdout.take().context("pane process stdout")?;
    let to_pane =
        pipe::Sender::from_owned_fd(to_pane.into_owned_fd()?).context("pane process stdin")?;
    let from_pane =
        pipe::Receiver::from_owned_fd(from_pane.into_owned_fd()?).context("pane process stdout")?;
    let detached = Detached {
        process: pty::Process::Spawned(child),
        from_pane,
        unparsed: BytesMut::new(),
    };
    let (sender, link) = attach(pane_id, to_pane, detached, events, metrics);
    Ok((pid, sender, link))
}

/// Start the tasks that move packets to and from a pane process.
pub fn attach(
    pane_id: PaneId,
    to_pane: pipe::Sender,
    reader: Detached,
    events: HostHandle,
    metrics: Arc<Metrics>,
) -> (mpsc::UnboundedSender<ToPane>, Link) {
    let (sender, outgoing) = mpsc::unbounded_channel();
    let stop_reader = Arc::new(Notify::new());
    let fds = (to_pane.as_raw_fd(), reader.from_pane.as_raw_fd());
    let link = Link {
        fds,
        writer: tokio::spawn(write_pane(to_pane, outgoing, metrics)),
        reader: tokio::spawn(read_pane(pane_id, reader, Arc::clone(&stop_reader), events)),
        stop_reader,
    };
    (sender, link)
}

/// Write queued packets to the pane process until the queue's sender is dropped,
/// then return the pipe. `None` if the process stopped reading.
async fn write_pane(
    mut to_pane: pipe::Sender,
    mut outgoing: mpsc::UnboundedReceiver<ToPane>,
    metrics: Arc<Metrics>,
) -> Option<pipe::Sender> {
    while let Some((packet, received)) = outgoing.recv().await {
        link::write_packet(&mut to_pane, &packet).await.ok()?;
        if let Some(received) = received {
            metrics.route_input.observe(received.elapsed());
        }
    }
    Some(to_pane)
}

/// Turn what the pane process sends into events, until it exits (`None`) or
/// `stop` is notified, which hands back everything needed to carry on.
async fn read_pane(
    pane_id: PaneId,
    reader: Detached,
    stop: Arc<Notify>,
    events: HostHandle,
) -> Option<Detached> {
    let Detached {
        mut process,
        mut from_pane,
        mut unparsed,
    } = reader;
    let mut exit_code = None;
    let mut error = None;
    'read: loop {
        loop {
            let mut packet = match link::take_packet(&mut unparsed) {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(_) => break 'read,
            };
            if packet.is_empty() {
                continue;
            }
            let kind = packet.split_to(1)[0];
            let event = match kind {
                link::kind::RELAY => Event::PaneOutput {
                    pane_id,
                    packet,
                    head: None,
                },
                link::kind::FRAME => match FrameHead::split(packet) {
                    Some((head, packet)) => Event::PaneOutput {
                        pane_id,
                        packet,
                        head: Some(head),
                    },
                    None => continue,
                },
                link::kind::STATUS => match tilr_proto::decode::<PaneStatus>(&packet) {
                    Ok(status) => Event::PaneStatus { pane_id, status },
                    Err(_) => continue,
                },
                link::kind::CLIPBOARD => match tilr_proto::decode::<ClipboardWrite>(&packet) {
                    Ok(copy) => Event::PaneCopy { pane_id, copy },
                    Err(_) => continue,
                },
                link::kind::ACTIVITY => {
                    match tilr_proto::decode::<tilr_proto::PaneActivity>(&packet) {
                        Ok(activity) => Event::PaneActivity { pane_id, activity },
                        Err(_) => continue,
                    }
                }
                link::kind::INPUT_ACK => {
                    match tilr_proto::decode::<tilr_proto::PaneInputAck>(&packet) {
                        Ok(ack) => Event::PaneInputAck { pane_id, ack },
                        Err(_) => continue,
                    }
                }
                link::kind::STARTED => Event::PaneStarted { pane_id },
                link::kind::TEXT => Event::Text { pane_id, packet },
                link::kind::EXITED => {
                    exit_code = tilr_proto::decode::<PaneExited>(&packet)
                        .ok()
                        .map(|exited| exited.exit_code);
                    continue;
                }
                link::kind::FAILED => {
                    error = tilr_proto::decode::<ProtoError>(&packet)
                        .ok()
                        .map(|failed| failed.message);
                    continue;
                }
                _ => continue,
            };
            if !events.send(event) {
                return None;
            }
        }
        unparsed.reserve(READ_BUF);
        tokio::select! {
            biased;
            () = stop.notified() => {
                return Some(Detached { process, from_pane, unparsed });
            }
            // Reading into the buffer is cancel-safe: nothing is lost if the stop
            // wins.
            read = from_pane.read_buf(&mut unparsed) => match read {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
    let _ = process.wait().await;
    let _ = events.send(Event::PaneLinkClosed {
        pane_id,
        exit_code,
        error,
    });
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec protocol/input-delivery-identities-have-a-bounded-lifetime
    #[test]
    fn input_retention_expires_at_one_hour_and_reconnect_cancels_it() {
        let start = Instant::now();
        let mut retention = InputRetention::default();
        retention.disconnect("a".into(), start);
        retention.disconnect("b".into(), start);
        retention.reconnect("b");
        assert!(
            retention
                .expire(
                    start + INPUT_RETENTION - Duration::from_secs(1),
                    INPUT_RETENTION
                )
                .is_empty()
        );
        assert_eq!(
            retention.expire(start + INPUT_RETENTION, INPUT_RETENTION),
            ["a"]
        );
        assert!(retention.disconnected.is_empty());
    }
}

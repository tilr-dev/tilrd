//! Per-pane process: opens the pty, runs the shell on it, keeps the screen
//! model, turns it into frames, and turns client input into pty bytes.
//!
//! The pty and the shell live and die with this process. It talks to the
//! supervisor over its own stdin and stdout.
//!
//! New code is picked up without losing the shell: asked to reload, the
//! process execs the executable now on disk. The pty, the shell (still its
//! child) and the pipes to the supervisor carry over as they are; the screen
//! and the rest travel in a file named after the pane, which the new process
//! finds by the id it is started with.

use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use prost::Message;
use tilr_proto::{
    ClientMessage, ClipboardWrite, FrameTiming, PaneActivity, PaneActivityKind, PaneExited,
    PaneHandover, PendingInput, ServerMessage, client_message::Msg, server_message,
};
use tilr_screen::{GhosttyScreen, Screen};
use tokio::io::Stdout;
use tokio::io::unix::AsyncFd;
use tokio::net::unix::pipe;
use tokio::sync::mpsc;
use tokio::time::Instant;
use uuid::Uuid;

use crate::{link, pty};
use tilrd_common::reload;
use tilrd_common::time::{activity_instant, measurement_instant, now_ms, shared_clock_us};

/// Minimum spacing between frames. Output arriving faster is coalesced.
const FRAME_INTERVAL: Duration = Duration::from_millis(8);
const READ_BUF: usize = 64 * 1024;
/// How long a shell gets to exit after SIGHUP before it is killed.
const KILL_GRACE: Duration = Duration::from_secs(2);

/// Size of a pane started without one.
pub const DEFAULT_COLS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 24;

/// How the pane process is started. A reload execs it with the same
/// arguments, so they describe how the pane began: a pane taking over from
/// another has its size from the state left for it.
#[derive(clap::Args)]
pub struct Args {
    #[arg(long)]
    pub id: Uuid,
    #[arg(long, default_value_t = DEFAULT_COLS)]
    pub cols: u16,
    #[arg(long, default_value_t = DEFAULT_ROWS)]
    pub rows: u16,
    /// Working directory of the shell. Empty = this process's own.
    #[arg(long, default_value = "")]
    pub cwd: String,
    /// The sandbox of a pane of a sandboxed profile: the file its request was handed over
    /// in (`sandbox::Handover`), not the request itself, so no value of the profile's
    /// `[env]` is on this process's command line.
    #[arg(long, hide = true)]
    pub sandbox: Option<PathBuf>,
    /// Command to run instead of the shell.
    #[arg(last = true)]
    pub command: Vec<String>,
}

/// Version of what a reloading pane process leaves its successor
/// ([`PaneHandover`]); kept with the other formats `state-formats` prints
/// ([`reload::PANE_STATE_FORMAT`]).
pub const STATE_FORMAT: u32 = reload::PANE_STATE_FORMAT;

/// The state the pane process that exec'd this one left for it. `None` if
/// this process starts a pane of its own.
fn take_handover(pane_id: &Uuid) -> Result<Option<PaneHandover>> {
    reload::take_file(&reload::pane_state_path(pane_id))?
        .map(|bytes| decode_handover(&bytes))
        .transpose()
}

fn decode_handover(bytes: &[u8]) -> Result<PaneHandover> {
    let handover = PaneHandover::decode(bytes).context("decode state")?;
    if !reload::format_matches(handover.format, STATE_FORMAT) {
        bail!(
            "state is in format {}, this pane process reads {STATE_FORMAT}",
            handover.format
        );
    }
    Ok(handover)
}

/// The check child of a pane's reload: show that a pane process started
/// with `args` resumes from the state in the file `state`, screen included,
/// up to where it would take over the pty and the shell.
pub fn check(args: &Args, state: &Path) -> Result<()> {
    let handover = decode_handover(&reload::read_check_file(state)?)?;
    tilrd_common::fail::point("pane-resume")?;
    tilrd_common::fail::point(&format!("pane-resume:{}", args.id))?;
    if handover.master < 0 || handover.shell_pid == 0 {
        bail!("the state names no pty or no shell");
    }
    let size = |cells: u32| cells.clamp(1, u32::from(u16::MAX)) as u16;
    let cell = if handover.cell_width_px > 0 && handover.cell_height_px > 0 {
        (handover.cell_width_px, handover.cell_height_px)
    } else {
        tilr_screen::DEFAULT_CELL_PX
    };
    GhosttyScreen::restore(
        size(handover.cols),
        size(handover.rows),
        cell,
        &handover.snapshot,
    )
    .context("restore the screen")?;
    Ok(())
}

enum FromSupervisor {
    Packet(Bytes),
    Reload,
    /// The supervisor closed the pipe.
    Closed,
}

/// Read packets from the supervisor into `tx`. Reading a length-prefixed
/// packet is not cancel-safe, so it gets its own task and the main loop
/// selects on a channel instead.
///
/// The task ends with a reload request, leaving the rest of the pipe unread
/// for the process that takes over.
fn read_supervisor(tx: mpsc::Sender<FromSupervisor>) {
    tokio::spawn(async move {
        let mut from_supervisor = match supervisor_pipe() {
            Ok(pipe) => pipe,
            Err(err) => {
                tracing::error!("cannot read from the supervisor: {err}");
                let _ = tx.send(FromSupervisor::Closed).await;
                return;
            }
        };
        loop {
            let (message, last) = match link::read_packet(&mut from_supervisor).await {
                Ok(Some(packet)) if packet.is_empty() => (FromSupervisor::Reload, true),
                Ok(Some(packet)) => (FromSupervisor::Packet(packet), false),
                _ => (FromSupervisor::Closed, true),
            };
            if tx.send(message).await.is_err() || last {
                break;
            }
        }
    });
}

/// The pipe from the supervisor (descriptor 0), read without a buffer.
///
/// The standard input handle would read ahead, and what it had read past a
/// reload request would be lost to the process that takes over. The reader
/// works on a duplicate, so that dropping it leaves descriptor 0 open for
/// that process.
fn supervisor_pipe() -> std::io::Result<pipe::Receiver> {
    // SAFETY: dup has no memory-safety preconditions.
    let fd = unsafe { libc::dup(0) };
    if fd == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: dup returned a fresh descriptor that we now own.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    pty::set_cloexec(fd.as_raw_fd(), true)?;
    pipe::Receiver::from_owned_fd(fd)
}

pub fn run(args: Args) -> Result<()> {
    ignore_reload_requests();
    let start_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let title = crate::title::Title::new(&start_args);
    // The screen model is not Send, so everything runs on this one thread.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let sandboxed = args.sandbox.is_some().then(|| args.id.to_string());
    let result = runtime.block_on(serve(args, start_args, title));
    // The pane has ended (a reload does not get here): its sandbox's leftovers go.
    if let Some(id) = sandboxed {
        crate::sandbox::remove_pane_dir(&tilrd_common::paths::runtime_dir(), &id);
    }
    // The stdin reader may sit in a blocking read that only ends when the
    // supervisor closes the pipe; exit without waiting for it.
    runtime.shutdown_background();
    result
}

/// A reload request (SIGUSR1) is for a server: one that reaches a pane process
/// by mistake would end it, and its shell with it. A handler that does nothing
/// takes it instead of ignoring it: a handler goes back to the default on exec,
/// so the shell and the successor of a reload start as usual (the mask is left
/// as it is).
fn ignore_reload_requests() {
    extern "C" fn nothing(_: libc::c_int) {}
    // SAFETY: a zeroed sigaction with a valid handler and an empty mask.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = nothing as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = libc::SA_RESTART;
        libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut());
    }
}

struct Pane {
    start_args: Vec<std::ffi::OsString>,
    title: crate::title::Title,
    cwd: String,
    foreground: Option<libc::pid_t>,
    foreground_command: Option<Vec<u8>>,
    /// As it goes into every frame.
    id: String,
    /// Where a reload leaves the state for the process that takes over.
    state_path: PathBuf,
    /// Where a reload puts the copy of that state its successor is checked
    /// with.
    check_path: PathBuf,
    pty: AsyncFd<OwnedFd>,
    screen: GhosttyScreen,
    to_supervisor: Stdout,
    shell: pty::Process,
    last_bell_at: Option<Instant>,
    /// When to kill a shell that was asked to close and has not exited.
    kill_at: Option<Instant>,
    /// The process groups hung up (the shell's, the pty's foreground one),
    /// killed if they have not emptied by `kill_at`.
    hung_up: Vec<libc::pid_t>,
    /// Input waiting for the pty to accept it.
    pending_input: Vec<u8>,
    delivery: HashMap<String, tilr_proto::InputDeliveryState>,
    pending_delivery: VecDeque<tilr_proto::PendingDelivery>,
    delivery_acks: Vec<tilr_proto::PaneInputAck>,
    seq: u64,
    dirty: bool,
    want_full: bool,
    last_frame: Instant,
    /// Bytes written to the pty so far (by this process), to tell when a
    /// marked input has gone through.
    written: u64,
    /// Input messages named by a `seq`, oldest first, until their last byte
    /// is written to the pty.
    inputs: VecDeque<InputMark>,
    /// The `seq` of the input credited last: `Frame.last_input_seq`.
    last_input_seq: u64,
    /// An input was credited since the last frame: the next frame goes out
    /// even if the screen did not change, to carry its `seq`.
    input_credited: bool,
    /// What went into the next frame, for its `FrameTiming`.
    stats: FrameStats,
    /// How long encoding the last frame took; reported with the next one.
    last_encode: Duration,
}

/// An input message the client named by `ClientMessage.seq`.
struct InputMark {
    seq: u64,
    /// Through once `Pane::written` reaches this.
    end: u64,
    received: Instant,
}

/// Measurements of what led to the next frame. A few clock readings per
/// read and per frame, nothing more.
#[derive(Default)]
struct FrameStats {
    /// The first pty output since the last frame was built.
    first_output_at: Option<Instant>,
    /// Feeding output to the screen model, summed.
    parse: Duration,
    output_bytes: u64,
    reads: u32,
    /// `FrameTiming.input_us` of the input that last went through.
    input_us: u32,
}

/// A duration in whole microseconds, `u32::MAX` if it does not fit.
fn micros(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}

async fn serve(
    args: Args,
    start_args: Vec<std::ffi::OsString>,
    title: crate::title::Title,
) -> Result<()> {
    let cwd = if args.cwd.is_empty() {
        std::env::current_dir()?.to_string_lossy().into_owned()
    } else {
        args.cwd.clone()
    };
    let mut to_supervisor = tokio::io::stdout();
    let mut pending_input = Vec::new();
    let delivery = HashMap::new();
    let pending_delivery = VecDeque::new();
    let id = args.id.to_string();
    let mut last_input_seq = 0;
    let mut inputs = VecDeque::new();
    let mut kill_at = None;
    let mut hung_up = Vec::new();
    let (master, shell, screen, seq) = if let Some(handover) = take_handover(&args.id)? {
        tilrd_common::fail::point("pane-resume-live")?;
        tilrd_common::fail::point(&format!("pane-resume-live:{id}"))?;
        // SAFETY: the process that exec'd this one left the descriptor open
        // for it and nothing else here owns it.
        let master = unsafe { OwnedFd::from_raw_fd(handover.master) };
        pty::set_cloexec(master.as_raw_fd(), true)?;
        pending_input = handover.pending_input;
        last_input_seq = handover.last_input_seq;
        let now = Instant::now();
        let measurement_now = measurement_instant();
        // The ages were taken before the successor check and the exec: the
        // time since counts too.
        let held = Duration::from_micros(match handover.ages_taken_us {
            0 => 0,
            taken => shared_clock_us().saturating_sub(taken),
        });
        inputs = handover
            .pending_inputs
            .iter()
            .map(|mark| InputMark {
                seq: mark.seq,
                end: mark.end,
                received: measurement_now
                    .checked_sub(Duration::from_micros(mark.age_us).saturating_add(held))
                    .unwrap_or(measurement_now),
            })
            .collect();
        // A close under way goes on: what was hung up is killed when the
        // deadline the old process armed passes.
        if handover.kill_in_ms > 0 {
            kill_at = Some(now + Duration::from_millis(u64::from(handover.kill_in_ms)));
        }
        hung_up = handover
            .kill_pgids
            .iter()
            .filter_map(|&group| libc::pid_t::try_from(group).ok())
            .collect();
        let size = |cells: u32| cells.clamp(1, u32::from(u16::MAX)) as u16;
        let cell = if handover.cell_width_px > 0 && handover.cell_height_px > 0 {
            (handover.cell_width_px, handover.cell_height_px)
        } else {
            tilr_screen::DEFAULT_CELL_PX
        };
        let mut screen = GhosttyScreen::restore(
            size(handover.cols),
            size(handover.rows),
            cell,
            &handover.snapshot,
        )?;
        // Whoever was reading history keeps their place.
        if handover.scrolled_back > 0 {
            screen.scroll(-(handover.scrolled_back.min(i32::MAX as u32) as i32));
        }
        tracing::info!(pane = id, "resumed after reload");
        (
            master,
            pty::Process::inherited(handover.shell_pid),
            screen,
            handover.seq,
        )
    } else {
        let sandbox = args
            .sandbox
            .as_deref()
            .map(crate::sandbox::Handover::read)
            .transpose();
        let pty::Spawned { master, child } = match sandbox
            .as_ref()
            .map_err(|err| anyhow::anyhow!("{err}"))
            .and_then(|sandbox| {
                pty::spawn_shell(
                    &id,
                    &args.command,
                    &args.cwd,
                    args.cols,
                    args.rows,
                    sandbox.as_ref(),
                )
            }) {
            Ok(spawned) => spawned,
            Err(err) => {
                let packet = tilr_proto::encode(&tilr_proto::Error {
                    message: format!("{err:#}"),
                });
                return link::write_tagged(&mut to_supervisor, link::kind::FAILED, &packet)
                    .await
                    .context("report failure to supervisor");
            }
        };
        pty::set_nonblocking(master.as_raw_fd())?;
        link::write_tagged(&mut to_supervisor, link::kind::STARTED, &[])
            .await
            .context("report start to supervisor")?;
        let screen = GhosttyScreen::new(args.cols, args.rows)?;
        (master, pty::Process::Spawned(child), screen, 0)
    };

    let (packet_tx, mut packets) = mpsc::channel(256);
    read_supervisor(packet_tx.clone());

    let mut pane = Pane {
        start_args,
        title,
        cwd,
        foreground: None,
        foreground_command: None,
        id,
        state_path: reload::pane_state_path(&args.id),
        check_path: reload::pane_check_path(&args.id),
        // SAFETY: `master` is an `OwnedFd`, so its descriptor stays open and unchanged
        // until the `AsyncFd` drops it, and the pane never swaps it out.
        pty: unsafe { AsyncFd::register(master) }.context("register pty")?,
        screen,
        to_supervisor,
        shell,
        last_bell_at: None,
        kill_at,
        hung_up,
        pending_input,
        delivery,
        pending_delivery,
        delivery_acks: Vec::new(),
        seq,
        // A resumed pane redraws its clients from the restored screen.
        dirty: seq > 0,
        want_full: seq > 0,
        last_frame: Instant::now() - FRAME_INTERVAL,
        // The pending input handed over counts from 0, as the marks do.
        written: 0,
        inputs,
        last_input_seq,
        input_credited: false,
        stats: FrameStats::default(),
        last_encode: Duration::ZERO,
    };
    pane.poll_foreground(false).await?;
    let mut foreground_tick = tokio::time::interval(Duration::from_secs(1));
    let mut buf = vec![0u8; READ_BUF];

    // Keep the frame wait alive across other events: a test can hold frame
    // delivery while the pane continues to read output and credit input.
    let frame_ready = wait_for_frame(pane.last_frame + FRAME_INTERVAL);
    tokio::pin!(frame_ready);
    loop {
        for mut ack in std::mem::take(&mut pane.delivery_acks) {
            let (cols, rows) = pane.screen.size();
            ack.cols = cols.into();
            ack.rows = rows.into();
            tilrd_common::fail::point("input-before-ack")?;
            link::write_tagged(
                &mut pane.to_supervisor,
                link::kind::INPUT_ACK,
                &tilr_proto::encode(&ack),
            )
            .await
            .context("acknowledge input")?;
        }
        tokio::select! {
            guard = pane.pty.readable() => {
                let read = guard?.try_io(|fd| pty::read(fd.as_raw_fd(), &mut buf));
                match read {
                    // EOF, or EIO once the last slave descriptor is closed:
                    // the shell is gone.
                    Ok(Ok(0)) => break,
                    Ok(Err(err)) if err.raw_os_error() == Some(libc::EIO) => break,
                    Ok(Ok(n)) => {
                        pane.on_output(&buf[..n]).await?;
                        pane.send_copies().await?;
                        #[cfg(feature = "failpoints")]
                        tilrd_common::fail::point_async("pane-output-applied".into()).await;
                    }
                    Ok(Err(err)) => return Err(err).context("read pty"),
                    Err(_would_block) => {}
                }
            }
            guard = pane.pty.writable(), if !pane.pending_input.is_empty() => {
                let input = &pane.pending_input;
                let written = guard?.try_io(|fd| pty::write(fd.as_raw_fd(), input));
                match written {
                    Ok(Ok(n)) => pane.on_written(n),
                    Ok(Err(err)) if err.raw_os_error() == Some(libc::EIO) => break,
                    Ok(Err(err)) => return Err(err).context("write pty"),
                    Err(_would_block) => {}
                }
            }
            packet = packets.recv() => match packet {
                Some(FromSupervisor::Packet(packet)) if packet.first() == Some(&link::READ_TEXT) => {
                    pane.send_text(&packet[1..]).await?;
                }
                Some(FromSupervisor::Packet(packet)) => {
                    match tilr_proto::decode::<ClientMessage>(&packet) {
                        Ok(msg) => {
                            pane.on_message(msg)?;
                            #[cfg(feature = "failpoints")]
                            tilrd_common::fail::point_async("pane-input-applied".into()).await;
                        }
                        Err(err) => tracing::warn!(pane = pane.id, "bad packet from supervisor: {err}"),
                    }
                }
                Some(FromSupervisor::Reload) => {
                    // Only returns if this process carries on.
                    let err = pane.reload().await;
                    tracing::error!(pane = pane.id, "reload failed: {err:#}");
                    read_supervisor(packet_tx.clone());
                }
                // The supervisor is gone (the server stops, or died):
                // nothing left to serve. What a closed terminal would end
                // is ended, a program ignoring SIGHUP included, before this
                // process exits and closes the pty.
                Some(FromSupervisor::Closed) | None => {
                    pane.hang_up();
                    let deadline = Instant::now() + KILL_GRACE;
                    if tokio::time::timeout_at(deadline, pane.shell.wait()).await.is_err() {
                        pane.kill_groups();
                        let _ = tokio::time::timeout(KILL_GRACE, pane.shell.wait()).await;
                    }
                    pane.end_groups(deadline).await;
                    return Ok(());
                }
            },
            () = &mut frame_ready, if pane.dirty => {
                pane.send_frame().await?;
                frame_ready.set(wait_for_frame(pane.last_frame + FRAME_INTERVAL));
            }
            _ = foreground_tick.tick() => {
                // A leader can exec without changing its process group. Keep
                // the pty-read cache, but refresh its cmdline on every tick.
                pane.poll_foreground(true).await?;
            },
            () = tokio::time::sleep_until(pane.kill_at.unwrap_or_else(Instant::now)), if pane.kill_at.is_some() => {
                pane.kill_at = None;
                pane.kill_groups();
            }
        }
    }

    // Show whatever the shell printed last, as a full frame: a client that
    // skipped frames (lagging, `pane.output`) still gets the last screen.
    pane.want_full = true;
    pane.send_frame().await?;
    let exit_code = match tokio::time::timeout(KILL_GRACE, pane.shell.wait()).await {
        Ok(code) => code.unwrap_or(-1),
        // The pty is closed but the shell lingers.
        Err(_) => {
            pane.signal_shell(libc::SIGKILL);
            -1
        }
    };
    // Closed: what of the groups hung up is left goes at the deadline.
    if let Some(deadline) = pane.kill_at {
        pane.end_groups(deadline).await;
    }
    let packet = tilr_proto::encode(&PaneExited {
        pane_id: pane.id.clone(),
        exit_code,
    });
    link::write_tagged(&mut pane.to_supervisor, link::kind::EXITED, &packet)
        .await
        .context("report exit to supervisor")
}

async fn wait_for_frame(deadline: Instant) {
    tokio::time::sleep_until(deadline).await;
    #[cfg(feature = "failpoints")]
    tilrd_common::fail::point_async("pane-frame-ready".into()).await;
}

impl Pane {
    async fn on_output(&mut self, bytes: &[u8]) -> Result<()> {
        let start = measurement_instant();
        self.screen.feed(bytes);
        self.pending_input.extend(self.screen.take_replies());
        #[cfg(feature = "failpoints")]
        tilrd_common::time::advance_frame_stage(tilrd_common::time::FrameStage::Parse);
        let stats = &mut self.stats;
        stats.parse += measurement_instant().saturating_duration_since(start);
        stats.first_output_at.get_or_insert(start);
        stats.output_bytes += bytes.len() as u64;
        stats.reads = stats.reads.saturating_add(1);
        self.dirty = true;
        if self.screen.take_bells() > 0 {
            let at = activity_instant();
            if self
                .last_bell_at
                .is_none_or(|last| at.saturating_duration_since(last) >= Duration::from_secs(1))
            {
                self.last_bell_at = Some(at);
                self.report_activity(PaneActivityKind::Bell, now_ms())
                    .await?;
            }
        }
        self.poll_foreground(false).await
    }

    /// Read the pty's foreground process group once: the process title
    /// follows it, and its return from another group to the shell's is a
    /// finished command.
    async fn poll_foreground(&mut self, refresh_command: bool) -> Result<()> {
        let foreground = pty::foreground_group(self.pty.as_fd());
        let shell = self.shell.pid().unwrap_or_default() as libc::pid_t;
        let finished = self.shell.pid().is_some()
            && foreground == Some(shell)
            && self.foreground.is_some_and(|old| old != shell);
        if refresh_command || foreground != self.foreground {
            self.foreground = foreground;
            #[cfg(feature = "failpoints")]
            if foreground.is_some_and(|pid| pid != shell) {
                tilrd_common::fail::point(&format!("pane-title-read-command:{}", self.id))
                    .expect("pane command title test synchronization");
            }
            self.foreground_command = foreground
                .filter(|pid| *pid != shell)
                .map(crate::title::foreground_command);
        }
        self.title
            .set(shell, &self.cwd, self.foreground_command.as_deref());
        #[cfg(feature = "failpoints")]
        tilrd_common::fail::point(&format!("pane-title-polled:{}", self.id))
            .expect("pane title test synchronization");
        if finished {
            self.report_activity(PaneActivityKind::CommandFinished, now_ms())
                .await?;
        }
        Ok(())
    }

    async fn report_activity(&mut self, kind: PaneActivityKind, at_ms: u64) -> Result<()> {
        let packet = tilr_proto::encode(&PaneActivity {
            pane_id: self.id.clone(),
            kind: kind as i32,
            at_ms,
        });
        link::write_tagged(&mut self.to_supervisor, link::kind::ACTIVITY, &packet)
            .await
            .context("report activity to supervisor")
    }

    /// The pty took the first `n` bytes of the pending input.
    fn on_written(&mut self, n: usize) {
        self.pending_input.drain(..n);
        self.written += n as u64;
        self.settle_inputs();
        self.settle_delivery();
    }

    /// Note an input message named by `seq`: it is credited once what is
    /// pending now has been written to the pty.
    fn mark_input(&mut self, seq: u64, received: Instant) {
        self.inputs.push_back(InputMark {
            seq,
            end: self.written + self.pending_input.len() as u64,
            received,
        });
        self.settle_inputs();
    }

    /// Credit the marked inputs whose bytes are all written, in the order
    /// they came.
    fn settle_inputs(&mut self) {
        while let Some(mark) = self.inputs.front()
            && mark.end <= self.written
        {
            self.credit_input(mark.seq, mark.received);
            self.inputs.pop_front();
        }
    }

    /// The input named by `seq` has taken effect: the next frame carries it,
    /// whether or not the screen changes.
    fn credit_input(&mut self, seq: u64, received: Instant) {
        self.last_input_seq = seq;
        self.stats.input_us = micros(measurement_instant().saturating_duration_since(received));
        self.input_credited = true;
        self.dirty = true;
    }

    /// Hang up the pane's program as a closed terminal would: SIGHUP to the
    /// shell's process group and to the pty's foreground process group (a
    /// job of the shell in a group of its own), both noted for
    /// [`Pane::kill_groups`]. Background jobs in other groups are left.
    fn hang_up(&mut self) {
        let shell = self.shell.pid().map(|pid| pid as libc::pid_t);
        let foreground = pty::foreground_group(self.pty.get_ref().as_fd());
        for group in [shell, foreground].into_iter().flatten() {
            if !self.hung_up.contains(&group) {
                self.hung_up.push(group);
            }
        }
        for &group in &self.hung_up {
            pty::signal_group(group as u32, libc::SIGHUP);
        }
    }

    /// SIGKILL what is left of the groups [`Pane::hang_up`] hung up.
    fn kill_groups(&self) {
        for &group in &self.hung_up {
            if pty::group_alive(group) {
                pty::signal_group(group as u32, libc::SIGKILL);
            }
        }
    }

    /// Wait for the groups hung up to empty; at `deadline`, kill what is
    /// left of them.
    async fn end_groups(&self, deadline: Instant) {
        while self.hung_up.iter().any(|&group| pty::group_alive(group)) {
            if Instant::now() >= deadline {
                self.kill_groups();
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn signal_shell(&self, signal: libc::c_int) {
        if let Some(pid) = self.shell.pid() {
            pty::signal_group(pid, signal);
        }
    }

    /// Replace this process with the executable now on disk, which resumes
    /// the pane where this one stops. Returns only on failure, with the pane
    /// still in working order.
    async fn reload(&mut self) -> anyhow::Error {
        let (cols, rows) = self.screen.size();
        let cell = self.screen.cell_px();
        let scrolled_back = self.screen.scrolled_back();
        let snapshot = match GhosttyScreen::new(cols, rows) {
            Ok(blank) => std::mem::replace(&mut self.screen, blank).snapshot(),
            Err(err) => return err,
        };
        self.want_full = true;
        self.dirty = true;
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(err) => return err.context("snapshot screen (its contents are lost)"),
        };
        let err = self
            .exec_successor(cols, rows, cell, &snapshot, scrolled_back)
            .await;
        match GhosttyScreen::restore(cols, rows, cell, &snapshot) {
            Ok(mut screen) => {
                screen.scroll(-(scrolled_back.min(i32::MAX as u32) as i32));
                self.screen = screen;
            }
            Err(restore) => tracing::error!(pane = self.id, "screen lost: {restore:#}"),
        }
        err
    }

    async fn exec_successor(
        &self,
        cols: u16,
        rows: u16,
        cell: (u32, u32),
        snapshot: &[u8],
        scrolled_back: u32,
    ) -> anyhow::Error {
        let Some(shell_pid) = self.shell.pid() else {
            return anyhow::anyhow!("the shell has already exited");
        };
        if let Err(err) = tilrd_common::fail::point("pane-reload-before-exec") {
            return err;
        }
        let exe = tilrd_common::exe();
        let master = self.pty.get_ref().as_raw_fd();
        let handover = PaneHandover {
            format: STATE_FORMAT,
            master,
            shell_pid,
            seq: self.seq,
            scrolled_back,
            cols: u32::from(cols),
            rows: u32::from(rows),
            pending_input: self.pending_input.clone(),
            // Delivery history ends at exec; queued PTY bytes remain above.
            delivery_states: Vec::new(),
            pending_delivery: Vec::new(),
            snapshot: snapshot.to_vec(),
            cell_width_px: cell.0,
            cell_height_px: cell.1,
            last_input_seq: self.last_input_seq,
            // The successor counts written bytes from 0, from the start of
            // `pending_input`.
            pending_inputs: self
                .inputs
                .iter()
                .map(|mark| PendingInput {
                    seq: mark.seq,
                    end: mark.end.saturating_sub(self.written),
                    age_us: u64::try_from(
                        measurement_instant()
                            .saturating_duration_since(mark.received)
                            .as_micros(),
                    )
                    .unwrap_or(u64::MAX),
                })
                .collect(),
            // At least 1 ms while a deadline is armed: 0 means none.
            kill_in_ms: self.kill_at.map_or(0, |at| {
                let left = at.saturating_duration_since(Instant::now()).as_millis();
                u32::try_from(left).unwrap_or(u32::MAX).max(1)
            }),
            kill_pgids: self.hung_up.iter().map(|&group| group as u32).collect(),
            ages_taken_us: shared_clock_us(),
        };
        let handover = handover.encode_to_vec();
        // Between the snapshot and the successor taking over.
        if let Err(err) = tilrd_common::fail::point("pane-reload-after-snapshot") {
            return err;
        }
        // The successor shows it can resume before this process is gone.
        let checked = reload::check_successor(
            exe,
            self.start_args.iter().skip(1).cloned().collect(),
            self.check_path.clone(),
            &handover,
        )
        .await;
        if let Err(err) = checked {
            return err.context("the new executable could not resume");
        }
        let state = &self.state_path;
        if let Err(err) = reload::write_file(state, &handover) {
            return err.context("write resume state");
        }
        // The pty must survive the exec.
        let err = match pty::set_cloexec(master, false) {
            Ok(()) => {
                tracing::info!(pane = self.id, exe = %exe.display(), "reloading");
                let err = std::process::Command::new(exe)
                    .args(self.start_args.iter().skip(1))
                    .exec();
                // First thing: `exec` left SIGPIPE at its default.
                reload::ignore_sigpipe();
                anyhow::Error::new(err).context(format!("exec {}", exe.display()))
            }
            Err(err) => anyhow::Error::new(err).context("make the pty inheritable"),
        };
        let _ = pty::set_cloexec(master, true);
        let _ = std::fs::remove_file(state);
        err
    }

    fn settle_delivery(&mut self) {
        while self
            .pending_delivery
            .front()
            .is_some_and(|mark| mark.end <= self.written)
        {
            let mark = self.pending_delivery.pop_front().expect("front exists");
            let state = self
                .delivery
                .get_mut(&mark.identity)
                .expect("accepted identity");
            state.applied = mark.seq;
            self.delivery_acks.push(tilr_proto::PaneInputAck {
                identity: mark.identity,
                seq: mark.seq,
                probe: 0,
                ..Default::default()
            });
        }
    }

    fn on_message(&mut self, msg: ClientMessage) -> Result<()> {
        if msg.input_forget {
            self.delivery.remove(&msg.input_identity);
            self.pending_delivery
                .retain(|mark| mark.identity != msg.input_identity);
            self.delivery_acks
                .retain(|ack| ack.identity != msg.input_identity);
            return Ok(());
        }
        if msg.input_probe != 0 {
            tilrd_common::fail::point("input-before-probe")?;
            tilrd_common::fail::point(&format!("input-before-probe:{}", self.id))?;
            let seq = self
                .delivery
                .get(&msg.input_identity)
                .map_or(0, |state| state.applied);
            self.delivery_acks.push(tilr_proto::PaneInputAck {
                identity: msg.input_identity,
                seq,
                probe: msg.input_probe,
                ..Default::default()
            });
            return Ok(());
        }
        let delivery_seq = msg.input_seq;
        let identity = msg.input_identity.clone();
        let reliable = delivery_seq != 0
            && !identity.is_empty()
            && msg.msg.as_ref().and_then(tilr_proto::input::pane).is_some();
        if reliable {
            let state = self.delivery.entry(identity.clone()).or_insert_with(|| {
                tilr_proto::InputDeliveryState {
                    identity: identity.clone(),
                    accepted: 0,
                    applied: 0,
                }
            });
            if delivery_seq <= state.accepted {
                self.delivery_acks.push(tilr_proto::PaneInputAck {
                    identity,
                    seq: state.applied,
                    probe: 0,
                    ..Default::default()
                });
                return Ok(());
            }
            // WebSocket ordering and ordered replay guarantee increasing sequences.
            state.accepted = delivery_seq;
            tilrd_common::fail::point("input-before-apply")?;
        }
        /// How an input message is credited.
        enum Credit {
            /// Once its bytes are written to the pty.
            Written,
            /// When applied, which is at once.
            Applied,
        }
        let seq = msg.seq;
        let received = (seq != 0).then(measurement_instant);
        let credit = match msg.msg {
            Some(Msg::Key(_) | Msg::Mouse(_) | Msg::Paste(_) | Msg::Raw(_)) => {
                Some(Credit::Written)
            }
            Some(Msg::Scroll(_) | Msg::Resize(_) | Msg::ClearPane(_)) => Some(Credit::Applied),
            _ => None,
        };
        let resize = matches!(msg.msg, Some(Msg::Resize(_)));
        self.handle_message(msg)?;
        if resize {
            // Publish the applied size even when earlier PTY input keeps the
            // cumulative delivery acknowledgement behind this resize.
            self.delivery_acks.push(tilr_proto::PaneInputAck {
                seq: self
                    .delivery
                    .get(&identity)
                    .map_or(0, |state| state.applied),
                identity: identity.clone(),
                ..Default::default()
            });
        }
        if reliable {
            self.pending_delivery
                .push_back(tilr_proto::PendingDelivery {
                    identity,
                    seq: delivery_seq,
                    end: self.written + self.pending_input.len() as u64,
                });
            self.settle_delivery();
        }
        match (received, credit) {
            (Some(received), Some(Credit::Written)) => self.mark_input(seq, received),
            (Some(received), Some(Credit::Applied)) => self.credit_input(seq, received),
            _ => {}
        }
        Ok(())
    }

    fn handle_message(&mut self, msg: ClientMessage) -> Result<()> {
        match msg.msg {
            Some(Msg::ClosePane(_)) => {
                self.hang_up();
                self.kill_at.get_or_insert(Instant::now() + KILL_GRACE);
            }
            Some(Msg::Subscribe(_)) => {
                self.want_full = true;
                self.dirty = true;
            }
            Some(Msg::Resize(resize)) => {
                let cols = resize.cols.clamp(1, u32::from(u16::MAX)) as u16;
                let rows = resize.rows.clamp(1, u32::from(u16::MAX)) as u16;
                let cell = if resize.cell_width_px > 0 && resize.cell_height_px > 0 {
                    (resize.cell_width_px, resize.cell_height_px)
                } else {
                    self.screen.cell_px()
                };
                if (cols, rows) != self.screen.size() || cell != self.screen.cell_px() {
                    pty::set_window_size(self.pty.get_ref().as_fd(), cols, rows)
                        .context("set pty size")?;
                    self.screen.resize(cols, rows, cell)?;
                    self.want_full = true;
                    self.dirty = true;
                }
            }
            // A single input event that cannot be encoded is dropped; it must
            // never take the pane down with it.
            Some(Msg::Key(key)) => {
                self.screen.scroll_to_bottom();
                if let Err(err) = self.screen.encode_key(&key, &mut self.pending_input) {
                    tracing::warn!(pane = self.id, "dropped key event: {err:#}");
                }
                self.dirty = true;
            }
            Some(Msg::Mouse(mouse)) => {
                if let Err(err) = self.screen.encode_mouse(&mouse, &mut self.pending_input) {
                    tracing::warn!(pane = self.id, "dropped mouse event: {err:#}");
                }
            }
            Some(Msg::Paste(paste)) => {
                self.screen.scroll_to_bottom();
                if let Err(err) = self
                    .screen
                    .encode_paste(&paste.text, &mut self.pending_input)
                {
                    tracing::warn!(pane = self.id, "dropped paste: {err:#}");
                }
                self.dirty = true;
            }
            Some(Msg::Raw(raw)) => self.pending_input.extend_from_slice(&raw.data),
            Some(Msg::ClearPane(clear)) => {
                self.screen.erase(clear.history);
                self.want_full = true;
                self.dirty = true;
            }
            Some(Msg::Scroll(scroll)) => {
                if scroll.to_bottom {
                    self.screen.scroll_to_bottom();
                } else {
                    self.screen.scroll(scroll.delta);
                }
                self.dirty = true;
            }
            // Everything else is handled by the supervisor.
            _ => {}
        }
        Ok(())
    }

    /// Pass what the program copied to the clipboard on to the supervisor,
    /// which decides (the clipboard on, its limit) and gives it to the
    /// clients.
    async fn send_copies(&mut self) -> Result<()> {
        for copy in self.screen.take_copies() {
            let size = copy.data.len() as u64;
            // The link takes no packet larger than its limit, whatever the
            // clipboard's.
            if copy.data.len() > link::MAX_PACKET / 2 {
                tracing::warn!(
                    pane = self.id,
                    size,
                    "clipboard: a copy over the limit was dropped"
                );
                continue;
            }
            let packet = tilr_proto::encode(&ClipboardWrite {
                mime: copy.mime,
                total_size: size,
                data: copy.data.into(),
                last: true,
                ..Default::default()
            });
            link::write_tagged(&mut self.to_supervisor, link::kind::CLIPBOARD, &packet)
                .await
                .context("send a copy to supervisor")?;
        }
        Ok(())
    }

    /// Answer a [`link::READ_TEXT`] request (`pane.read`) with the screen as
    /// text and the seq of the last frame sent.
    async fn send_text(&mut self, request: &[u8]) -> Result<()> {
        let (Some(id), Some(history)) = (
            request.get(..8).and_then(|id| <[u8; 8]>::try_from(id).ok()),
            request.get(8..12).and_then(|n| <[u8; 4]>::try_from(n).ok()),
        ) else {
            tracing::warn!(pane = self.id, "bad text request from supervisor");
            return Ok(());
        };
        let history = u32::from_le_bytes(history);
        let text = match self.screen.text(history) {
            Ok(text) => text,
            Err(err) => {
                tracing::warn!(pane = self.id, "screen text: {err:#}");
                let mut packet = id.to_vec();
                packet.push(if err.is::<tilr_screen::TextTooLarge>() {
                    link::TEXT_TOO_LARGE
                } else {
                    link::TEXT_FAILED
                });
                packet.extend_from_slice(format!("{err:#}").as_bytes());
                return link::write_tagged(&mut self.to_supervisor, link::kind::TEXT, &packet)
                    .await
                    .context("send text to supervisor");
            }
        };
        let (cols, rows) = self.screen.size();
        let reply = tilr_bus::pane::ReadReply {
            seq: self.seq,
            cols: cols.into(),
            rows: rows.into(),
            lines: text.lines,
            cursor: Some(tilr_bus::pane::Cursor {
                visible: text.cursor.visible,
                x: text.cursor.x,
                y: text.cursor.y,
                shape: text.cursor.shape,
                blinking: text.cursor.blinking,
            }),
            title: text.title,
            cwd: self.cwd.clone(),
            alive: true,
            exit_code: None,
            history: text.history,
        };
        let mut packet = Vec::with_capacity(9 + reply.encoded_len());
        packet.extend_from_slice(&id);
        packet.push(link::TEXT_OK);
        reply.encode(&mut packet).context("encode text")?;
        link::write_tagged(&mut self.to_supervisor, link::kind::TEXT, &packet)
            .await
            .context("send text to supervisor")
    }

    async fn send_frame(&mut self) -> Result<()> {
        self.dirty = false;
        self.last_frame = Instant::now();
        if let Some(status) = self.screen.take_status() {
            if !status.cwd.is_empty() {
                self.cwd.clone_from(&status.cwd);
                self.poll_foreground(false).await?;
            }
            let packet = tilr_proto::encode(&status);
            link::write_tagged(&mut self.to_supervisor, link::kind::STATUS, &packet)
                .await
                .context("send status to supervisor")?;
        }
        let full = std::mem::take(&mut self.want_full);
        let build_start = measurement_instant();
        let built = match self.screen.frame(full)? {
            Some(frame) => Some(frame),
            // Input that changed nothing on the screen is answered all the
            // same, so the client knows it went through.
            None if self.input_credited => self.screen.unchanged_frame(),
            None => None,
        };
        let Some(mut frame) = built else {
            // The output seen so far waits for the frame that shows it, and
            // `wait_us` counts from the first of it.
            #[cfg(feature = "failpoints")]
            tilrd_common::fail::point("frame-stage-no-frame")?;
            return Ok(());
        };
        #[cfg(feature = "failpoints")]
        tilrd_common::time::advance_frame_stage(tilrd_common::time::FrameStage::Build);
        let build = measurement_instant().saturating_duration_since(build_start);
        self.input_credited = false;
        let stats = std::mem::take(&mut self.stats);
        let first_output_at = stats.first_output_at;
        self.seq += 1;
        frame.pane_id.clone_from(&self.id);
        frame.seq = self.seq;
        frame.last_input_seq = self.last_input_seq;
        frame.timing = Some(FrameTiming {
            wait_us: first_output_at
                .map_or(0, |at| micros(build_start.saturating_duration_since(at))),
            parse_us: micros(stats.parse),
            build_us: micros(build),
            encode_us: micros(self.last_encode),
            output_bytes: u32::try_from(stats.output_bytes).unwrap_or(u32::MAX),
            reads: stats.reads,
            input_us: stats.input_us,
        });
        let head = link::FrameHead {
            full: frame.full,
            last_input_seq: frame.last_input_seq,
        };
        let encode_start = measurement_instant();
        let packet = tilr_proto::encode(&ServerMessage::from(server_message::Msg::Frame(frame)));
        #[cfg(feature = "failpoints")]
        tilrd_common::time::advance_frame_stage(tilrd_common::time::FrameStage::Encode);
        self.last_encode = measurement_instant().saturating_duration_since(encode_start);
        link::write_tagged(
            &mut self.to_supervisor,
            link::kind::FRAME,
            &head.prepend(&packet),
        )
        .await
        .context("send frame to supervisor")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handover(format: u32) -> Vec<u8> {
        PaneHandover {
            format,
            shell_pid: 500,
            ..Default::default()
        }
        .encode_to_vec()
    }

    #[test]
    fn state_in_the_current_format_is_read() {
        let handover = decode_handover(&handover(STATE_FORMAT)).unwrap();
        assert_eq!(handover.shell_pid, 500);
    }

    #[test]
    fn state_in_another_format_is_refused() {
        for format in [0, STATE_FORMAT - 1, STATE_FORMAT + 1] {
            let err = decode_handover(&handover(format)).unwrap_err();
            assert!(
                err.to_string().contains(&format!("format {format}")),
                "{err}"
            );
        }
    }
}

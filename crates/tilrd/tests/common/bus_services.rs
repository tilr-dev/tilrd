//! Helpers of `bus-core-services` for the bus tests, beside `bus.rs`: a whole
//! stream read, the method listing, a FIFO whose writer's end the test waits
//! for, and a program run with `exec.run`.
//!
//! Owner: `bus-core-services`.

#![allow(
    dead_code,
    reason = "each test binary that declares `mod common` uses some of these"
)]

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use prost::Message;
use tilr_bus::bus::{MethodInfo, MethodsReply, MethodsRequest};
use tilr_bus::exec::{ExecExit, RunChunk, RunRequest, run_chunk};
use tilr_bus::{Bus, BusError, ChunkStream, StreamOptions};
use tokio::io::{Interest, unix::AsyncFd};
use tokio::sync::oneshot;

pub use super::bus_panes::call;
use super::bus_streams::bounded;

/// What a stream gave: its chunks' payloads, then its `End` payload or error.
pub struct Streamed {
    pub chunks: Vec<Bytes>,
    pub end: Result<Bytes, BusError>,
}

/// Read a stream to its end.
pub async fn read_all(mut stream: ChunkStream) -> Streamed {
    bounded("waiting for the bus stream to end", async {
        let mut chunks = Vec::new();
        loop {
            match stream.next().await {
                Some(Ok(chunk)) => chunks.push(chunk.bytes().expect("chunk payload")),
                Some(Err(err)) => {
                    return Streamed {
                        chunks,
                        end: Err(err),
                    };
                }
                None => {
                    let end = stream.end_payload().cloned().unwrap_or_default();
                    return Streamed {
                        chunks,
                        end: Ok(end),
                    };
                }
            }
        }
    })
    .await
}

/// Open the stream `method` with `request` and a `window` (0: the default),
/// and read it to its end.
pub async fn stream_all(bus: &Bus, method: &str, request: &impl Message, window: u32) -> Streamed {
    let stream = bounded(
        method,
        bus.stream(
            method,
            request.encode_to_vec(),
            StreamOptions::default().window(window),
        ),
    )
    .await;
    match stream {
        Ok(stream) => read_all(stream).await,
        Err(err) => Streamed {
            chunks: Vec::new(),
            end: Err(err),
        },
    }
}

/// `bus.methods` as the owner.
pub async fn methods(bus: &Bus) -> Vec<MethodInfo> {
    call::<_, MethodsReply>(bus, "bus.methods", &MethodsRequest {})
        .await
        .expect("bus.methods")
        .methods
}

fn make_fifo(path: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let name = CString::new(path.as_os_str().as_bytes()).expect("FIFO path contains a NUL");
    // SAFETY: name is a valid NUL-terminated path that stays alive during the call.
    let result = unsafe { libc::mkfifo(name.as_ptr(), 0o666) };
    assert_eq!(
        result,
        0,
        "mkfifo {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
}

/// Open both ends without waiting for a pane or program to open its own writer.
pub(super) fn open_fifo(path: &Path) -> (AsyncFd<File>, File) {
    make_fifo(path);
    let reader = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .expect("open the FIFO for reading");
    let writer = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .expect("open the FIFO for writing");
    // SAFETY: File owns the nonblocking descriptor and keeps it unchanged until drop.
    let reader = unsafe { AsyncFd::register(reader) }.expect("watch the FIFO");
    (reader, writer)
}

pub(super) async fn read_fifo(reader: &AsyncFd<File>, buf: &mut [u8]) -> std::io::Result<usize> {
    reader
        .async_io(Interest::READABLE, |mut file| file.read(buf))
        .await
}

/// Release the guard writer once the program has opened its own writer and sent the marker.
pub(super) async fn wait_fifo_marker(reader: &AsyncFd<File>, writer: File) -> bool {
    let mut marker = [0];
    let result = read_fifo(reader, &mut marker).await;
    drop(writer);
    matches!(result, Ok(1)) && marker == *b"x"
}

/// The first receiver hears when the program writes a marker to the FIFO;
/// the second hears after all of the program's writers close.
pub fn fifo_held(path: &Path) -> (oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let (reader, writer) = open_fifo(path);
    let (mut opened_tx, opened) = oneshot::channel();
    let (mut closed_tx, closed) = oneshot::channel();
    tokio::spawn(async move {
        let opened_by_program = tokio::select! {
            _ = async { tokio::join!(opened_tx.closed(), closed_tx.closed()); } => return,
            opened = wait_fifo_marker(&reader, writer) => opened,
        };
        if !opened_by_program {
            return;
        }
        let _ = opened_tx.send(());
        tokio::select! {
            _ = closed_tx.closed() => {},
            ended = writers_closed(reader) => {
                if matches!(ended, Ok(true)) {
                    let _ = closed_tx.send(());
                }
            }
        }
    });
    (opened, closed)
}

/// Whether every writer of the FIFO closed it without writing more: a blocking
/// read on a thread, which returns 0 then. Not a read through `AsyncFd`: on macOS
/// kqueue and poll never report that a FIFO's last writer closed, so such a read
/// waits forever (as of 2026-12-10, macOS 27.2.1; recheck: `cargo nextest run -p
/// tilrd --test bus_terminal fifo_held` with this read made through `read_fifo`).
fn writers_closed(reader: AsyncFd<File>) -> oneshot::Receiver<bool> {
    let mut file = reader.into_inner();
    set_blocking(&file);
    let (tx, rx) = oneshot::channel();
    // A detached thread: if a writer never closes, it ends with the test process.
    std::thread::spawn(move || {
        let mut extra = [0];
        let read = loop {
            match file.read(&mut extra) {
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                read => break read,
            }
        };
        let _ = tx.send(matches!(read, Ok(0)));
    });
    rx
}

fn set_blocking(file: &File) {
    use std::os::fd::AsRawFd;

    let fd = file.as_raw_fd();
    // SAFETY: fd is the open descriptor `file` owns for the duration of both calls.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    assert!(flags >= 0, "F_GETFL: {}", std::io::Error::last_os_error());
    // SAFETY: as above; only the file status flags change.
    let result = unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) };
    assert_eq!(result, 0, "F_SETFL: {}", std::io::Error::last_os_error());
}

/// `/bin/sh -c` holding the FIFO `fifo` open on descriptor 3 while `sleep`
/// runs, as does a child of it it leaves behind: both go with the group.
pub fn holding(fifo: &Path) -> Vec<String> {
    vec![
        "/bin/sh".into(),
        "-c".into(),
        format!(
            "exec 3>'{}'; printf x >&3; sleep 1000 & exec sleep 1000",
            fifo.display()
        ),
    ]
}

/// The chunks of `exec.run` and its end.
pub struct Ran {
    pub exec_id: u64,
    pub pid: u32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: ExecExit,
}

/// What a stream of `exec.run` (or `server.command`, `server.update`) gave.
pub fn ran(streamed: Streamed) -> Ran {
    ran_after(streamed, None)
}

/// [`ran`] of the rest of a stream whose `started` (exec id, pid) was read.
pub fn ran_after(streamed: Streamed, started: Option<(u64, u32)>) -> Ran {
    let end = streamed
        .end
        .expect("the program's stream ended with an error");
    let (exec_id, pid) = started.unwrap_or_default();
    let mut ran = Ran {
        exec_id,
        pid,
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit: ExecExit::decode(end).expect("ExecExit"),
    };
    for (n, chunk) in streamed.chunks.into_iter().enumerate() {
        match RunChunk::decode(chunk).expect("RunChunk").chunk {
            Some(run_chunk::Chunk::Started(started)) => {
                assert_eq!((n, ran.exec_id), (0, 0), "started comes first, once");
                ran.exec_id = started.exec_id;
                ran.pid = started.pid;
            }
            Some(run_chunk::Chunk::Output(output)) => {
                assert_eq!(output.exec_id, ran.exec_id);
                match output.stream {
                    1 => ran.stdout.extend_from_slice(&output.data),
                    2 => ran.stderr.extend_from_slice(&output.data),
                    other => panic!("output of stream {other}"),
                }
            }
            None => panic!("an empty RunChunk"),
        }
    }
    ran
}

/// `exec.run` of `argv`, read to its end.
pub async fn run(bus: &Bus, argv: &[&str]) -> Ran {
    let request = RunRequest {
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        ..Default::default()
    };
    ran(stream_all(bus, "exec.run", &request, 0).await)
}

/// The first chunk of an `exec.run` stream: its `started`.
pub async fn started(stream: &mut ChunkStream) -> (u64, u32) {
    let chunk = bounded("waiting for the first exec.run chunk", stream.next())
        .await
        .expect("the stream ended before started")
        .expect("exec.run did not start");
    match RunChunk::decode(chunk.bytes().unwrap()).unwrap().chunk {
        Some(run_chunk::Chunk::Started(started)) => (started.exec_id, started.pid),
        other => panic!("first chunk {other:?}"),
    }
}

/// A path under the server's home directory, without links (as `fs.*`
/// answers paths).
pub fn real(dir: &Path, name: &str) -> PathBuf {
    std::fs::canonicalize(dir).unwrap().join(name)
}

//! The pane provider, `tilrd panes` (change `panes-out-of-core`, D1): a
//! participant of the bus that holds the namespace `pane` (`bus.toml`
//! `[namespaces]`) and serves the panes. It owns the pane table and the pane
//! processes (`tilrd pane`, its children), provides `pane.*`, `pane.output` and
//! `metrics.text` with the Rust client on its descriptor 3 (`TILR_BUS_FD`), and
//! emits the pane events scoped to the pane and owned by its creator. Pane rights
//! are the broker's (`bus.authorize`).
//!
//! The pane environment of the server (its socket, the host socket, the clipboard
//! shims, the agent directory) comes in the file `TILR_PANES_ENV` names: entries
//! `NAME=VALUE` separated by NUL bytes, each put into every pane's environment,
//! except [`AGENT_DIR`], the directory of the panes' SSH agent sockets.
//!
//! Its reload follows the server's ([`reload`]): told `reloading`, it execs the
//! executable on disk with its panes.

pub mod clipboard;
pub mod host;
pub mod metrics;
pub mod reload;
pub mod serve;

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use tilr_bus::bus::ConnectionEnded;
use tilr_bus::{Bus, ConnectOptions, ReloadingHook, Transport};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot};

use host::{Event, Host, HostHandle};

/// The variable naming the file of the pane environment.
pub const PANES_ENV: &str = "TILR_PANES_ENV";
/// The entry of that file naming the directory of the panes' SSH agent sockets
/// (`<dir>/<pane id>.sock`); not put into the panes' environment.
pub const AGENT_DIR: &str = "TILR_PANES_AGENT_DIR";

/// Run the pane provider until its connection ends or it is told to stop; its
/// panes end with it.
pub fn run() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the runtime")?;
    runtime.block_on(serve())
}

/// The check child of a reload of the provider.
pub fn check(state: &Path) -> Result<()> {
    reload::check(state)
}

/// What the file `TILR_PANES_ENV` names gives: the variables of every pane and the
/// directory of the agent sockets.
type PaneEnv = (Vec<(OsString, OsString)>, Option<PathBuf>);

/// The pane environment from the file `TILR_PANES_ENV` names; none without it.
fn pane_env() -> Result<PaneEnv> {
    let Some(path) = std::env::var_os(PANES_ENV).filter(|path| !path.is_empty()) else {
        return Ok((Vec::new(), None));
    };
    let bytes =
        std::fs::read(&path).with_context(|| format!("read {}", Path::new(&path).display()))?;
    Ok(parse_env(&bytes))
}

fn parse_env(bytes: &[u8]) -> PaneEnv {
    let mut env = Vec::new();
    let mut agent_dir = None;
    for entry in bytes.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let Some(at) = entry.iter().position(|&b| b == b'=') else {
            continue;
        };
        let name = std::ffi::OsStr::from_bytes(&entry[..at]).to_owned();
        let value = std::ffi::OsStr::from_bytes(&entry[at + 1..]).to_owned();
        if name == AGENT_DIR {
            agent_dir = Some(PathBuf::from(value));
        } else {
            env.push((name, value));
        }
    }
    (env, agent_dir)
}

async fn serve() -> Result<()> {
    let (pane_env, agent_dir) = pane_env()?;
    let metrics = Arc::new(metrics::Metrics::default());
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = HostHandle(tx);
    let mut host = Host::new(handle.clone(), pane_env, agent_dir, metrics);
    let resumed = reload::take_state()?.map(|state| reload::resume(&mut host, state));
    // What sandboxed panes of a provider killed with them left (S8); the panes
    // resumed from a reload keep theirs.
    crate::sandbox::at_server_start(&crate::sandbox::server_dirs().runtime, |id| {
        id.parse::<host::PaneId>()
            .is_ok_and(|id| host.panes.contains_key(&id))
    });
    let order = Arc::new(serve::Order::default());
    let serving = serve::Serve {
        host: handle.clone(),
        order: Arc::clone(&order),
    };
    let reloading = handle.clone();
    let options = ConnectOptions::new("tilr-panes")
        .resume_on_reload(true)
        .on_reloading(ReloadingHook::new(move || {
            let host = reloading.clone();
            async move {
                let (done, reloaded) = oneshot::channel();
                if host.send(Event::Reload(done)) {
                    let _ = reloaded.await;
                }
            }
        }));
    let options = serve::provide(options, &serving);
    let mut terminate = signal(SignalKind::terminate()).context("SIGTERM handler")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("SIGINT handler")?;
    let actor = tokio::spawn(host.run(rx));
    let connected = async {
        let transport = Transport::from_env()?;
        Bus::connect(transport, options).await
    }
    .await;
    let bus = match connected {
        Ok(bus) => bus,
        Err(err) => {
            handle.send(Event::Shutdown);
            let _ = actor.await;
            return Err(anyhow::Error::new(err).context("connect to the bus"));
        }
    };
    tracing::info!(identity = bus.identity(), "pane provider connected");
    // Said once its methods are on the bus: the panes are served again from here.
    if let Some(panes) = resumed {
        tracing::info!("pane provider took over {panes} pane(s) after a reload");
    }
    handle.send(Event::Connected(bus.clone()));
    match bus
        .subscribe(tilr_bus::methods::events::BUS_CONNECTION_ENDED)
        .await
    {
        Ok(mut ended) => {
            let host = handle.clone();
            tokio::spawn(async move {
                while let Some(event) = ended.next().await {
                    let Ok(ended) = event.decode::<ConnectionEnded>() else {
                        continue;
                    };
                    let conn = ended.connection_id;
                    order.forget(conn);
                    if host
                        .with(move |h| serve::connection_ended(h, conn))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        Err(err) => tracing::warn!(
            "no bus.connection_ended: the input of callers is forgotten only when it expires: {err}"
        ),
    }
    tokio::select! {
        closed = bus.closed() => tracing::info!("the connection to the bus ended: {closed:?}"),
        _ = terminate.recv() => tracing::info!("SIGTERM: stopping"),
        _ = interrupt.recv() => tracing::info!("SIGINT: stopping"),
    }
    handle.send(Event::Shutdown);
    let _ = actor.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pane_environment_is_nul_separated_and_names_the_agent_directory() {
        let (env, agent) =
            parse_env(b"TILR_SOCKET=/r/tilrd.sock\0A=b=c\0TILR_PANES_AGENT_DIR=/r/agent\0junk\0");
        assert_eq!(
            env,
            [
                (
                    OsString::from("TILR_SOCKET"),
                    OsString::from("/r/tilrd.sock")
                ),
                (OsString::from("A"), OsString::from("b=c")),
            ]
        );
        assert_eq!(agent, Some(PathBuf::from("/r/agent")));
    }
}

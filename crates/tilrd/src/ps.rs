//! `tilrd ps`: the panes of a running server, one per line.

use std::time::Duration;

use anyhow::{Context, Result};
use tilr_bus::{
    Bus, CallOptions, ConnectOptions, Transport, methods,
    pane::{ListReply, ListRequest, PaneInfo},
    server::{InfoReply, InfoRequest},
};

const TIMEOUT: Duration = Duration::from_secs(5);

/// `url`: the server's TCP address; `None`: its Unix socket.
pub fn run(url: Option<&str>, server_version: bool) -> Result<()> {
    let socket = tilr_proto::local::socket_path();
    let what = url.map_or_else(|| socket.display().to_string(), str::to_owned);
    let transport = match url {
        Some(url) => Transport::WebSocket {
            url: url.to_owned(),
            access_token: crate::auth::stored_token()?,
            credential: None,
            origin: None,
        },
        None => Transport::UnixWebSocket {
            path: socket,
            credential: None,
            origin: None,
        },
    };
    let output = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(TIMEOUT, query(transport, server_version))
                .await
                .with_context(|| format!("{what} did not answer"))?
        })?;
    print!("{output}");
    Ok(())
}

async fn query(transport: Transport, server_version: bool) -> Result<String> {
    let bus = Bus::connect(transport, ConnectOptions::new("tilrd ps")).await?;
    if server_version {
        let info: InfoReply = bus
            .call_typed(
                methods::SERVER_INFO.name,
                &InfoRequest {},
                CallOptions::default(),
            )
            .await?;
        Ok(format!("{}\n", info.server_version))
    } else {
        let listed: ListReply = bus
            .call_typed(
                methods::PANE_LIST.name,
                &ListRequest {},
                CallOptions::default(),
            )
            .await?;
        Ok(table(&listed.panes))
    }
}

/// One line per pane, oldest first. The pid is that of the pane process, as
/// `ps` shows it; the shell is its child.
fn table(panes: &[PaneInfo]) -> String {
    let mut out = format!(
        "{:<36}  {:>7}  {:>7}  {:>7}  {}\n",
        "PANE", "PID", "SIZE", "VIEWERS", "CWD  COMMAND"
    );
    for pane in panes {
        let size = format!("{}x{}", pane.cols, pane.rows);
        let command = match pane.command.as_slice() {
            [] => "(shell)".to_owned(),
            command => command.join(" "),
        };
        out.push_str(&format!(
            "{:<36}  {:>7}  {:>7}  {:>7}  {}  {}\n",
            pane.pane_id, pane.pid, size, pane.viewers, pane.cwd, command
        ));
    }
    out
}

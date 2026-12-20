//! Pane management and commands executed by the local server.
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use prost::Message;
use tilr_bus::{Bus, BusError, codes, exec, methods, pane, server};

use crate::conn::Conn;

fn request_error(error: BusError) -> anyhow::Error {
    if error.code == codes::TIMEOUT {
        anyhow::anyhow!("the server did not answer")
    } else {
        anyhow::Error::msg(error.message)
    }
}

impl Conn {
    pub async fn list_panes(&self) -> Result<Vec<pane::PaneInfo>> {
        let reply: pane::ListReply = self
            .bus
            .call_typed(
                methods::PANE_LIST.name,
                &pane::ListRequest {},
                crate::conn::request_options(),
            )
            .await
            .map_err(request_error)?;
        Ok(reply.panes)
    }

    pub async fn create_pane(
        &self,
        cols: u16,
        rows: u16,
        command: Vec<String>,
        cwd: PathBuf,
        profile: String,
    ) -> Result<pane::PaneInfo> {
        let request = pane::CreateRequest {
            cols: cols.into(),
            rows: rows.into(),
            command,
            cwd: cwd.to_string_lossy().into_owned(),
            profile,
        };
        self.bus
            .call_typed(
                methods::PANE_CREATE.name,
                &request,
                crate::conn::request_options(),
            )
            .await
            .map_err(request_error)
    }

    pub async fn close_pane(&self, pane_id: &str) -> Result<()> {
        let request = pane::CloseRequest {
            pane_id: pane_id.into(),
        };
        // The reply itself confirms the process ended.
        let _: pane::CloseReply = self
            .bus
            .call_typed(
                methods::PANE_CLOSE.name,
                &request,
                crate::conn::request_options(),
            )
            .await
            .map_err(|error| {
                if error.code == codes::TIMEOUT {
                    anyhow::anyhow!("pane {pane_id} is still there")
                } else {
                    request_error(error)
                }
            })?;
        Ok(())
    }

    pub async fn print_profiles(&self) -> Result<()> {
        let reply: pane::ProfilesReply = self
            .bus
            .call_typed(
                methods::PANE_PROFILES.name,
                &pane::ProfilesRequest {},
                crate::conn::request_options(),
            )
            .await
            .map_err(request_error)?;
        for profile in reply.profiles {
            if profile.error.is_empty() {
                let sandbox = if profile.sandboxed { "sandbox" } else { "-" };
                println!(
                    "{}  {sandbox}  {}",
                    profile.name,
                    profile.description.replace(['\r', '\n'], " ")
                );
            } else {
                println!(
                    "{}  error: {}",
                    profile.name,
                    profile.error.replace(['\r', '\n'], " ")
                );
            }
        }
        Ok(())
    }
}

pub async fn server_command(bus: &Bus, args: &[String]) -> Result<exec::ExecExit> {
    let request = server::CommandRequest {
        argv: args.to_vec(),
        ..Default::default()
    };
    let mut stream = bus
        .stream(
            methods::SERVER_COMMAND.name,
            request.encode_to_vec(),
            Default::default(),
        )
        .await?;
    loop {
        let chunk = tokio::select! {
            chunk = stream.next() => chunk,
            _ = tokio::signal::ctrl_c() => {
                stream.cancel();
                bus.flush().await?;
                bail!("interrupted");
            }
        };
        let Some(chunk) = chunk else { break };
        let chunk: exec::RunChunk = chunk.map_err(request_error)?.decode()?;
        if let Some(exec::run_chunk::Chunk::Output(output)) = chunk.chunk {
            if output.stream == 2 {
                std::io::stderr().write_all(&output.data)?;
            } else {
                let mut out = std::io::stdout().lock();
                out.write_all(&output.data)?;
                out.flush()?;
            }
        }
    }
    Ok(exec::ExecExit::decode(
        stream
            .end_payload()
            .context("missing command exit")?
            .clone(),
    )?)
}

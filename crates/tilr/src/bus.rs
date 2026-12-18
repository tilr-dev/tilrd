//! Commands for calling, observing and administering the bus.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::{ArgGroup, Args, Subcommand};
use serde_json::{Value, json};
use tilr_bus::methods::{self, events};
use tilr_bus::{Bus, BusError, CONTENT_TYPE_JSON, CallOptions, Credential, Event, bus, fs, pane};
use tilrd_common::json::Json;

#[derive(Subcommand)]
pub enum Command {
    /// Call a method and write the reply payload unchanged.
    Call(Call),
    /// Print matching events, one per line, until interrupted.
    Sub { pattern: String },
    /// List instances and connected participants.
    Ls,
    /// Start a configured instance.
    Start { instance: String },
    /// Drain and stop an instance.
    Stop { instance: String },
    /// Restart an instance, a module's instances, or all instances.
    Reload(Reload),
    /// Read bus.toml again and apply its changes.
    ReloadConfig,
    /// Mint a participant token with the given rights (default lifetime 24h).
    Token(Token),
    /// Revoke a token by its value or its revocation id.
    Revoke(Revoke),
    /// Replace the signing key, invalidating all issued tokens.
    RotateKey,
}

#[derive(Args)]
pub struct Call {
    method: String,
    /// Literal payload, or - to read stdin.
    #[arg(conflicts_with = "file")]
    payload: Option<String>,
    /// Read the payload from a file.
    #[arg(long, value_name = "PATH")]
    file: Option<PathBuf>,
    /// Provider identity, e.g. instance:t-1.
    #[arg(long, value_name = "NAME")]
    target: Option<String>,
    /// Deadline, e.g. 500ms or 10s.
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    timeout: Option<Duration>,
    #[arg(long, default_value = CONTENT_TYPE_JSON, value_name = "TYPE")]
    content_type: String,
    /// Authorize this call with a minted token.
    #[arg(long, value_name = "TOKEN")]
    credential: Option<String>,
}

#[derive(Args)]
#[command(group(ArgGroup::new("what").required(true).args(["instance", "module", "all"])))]
pub struct Reload {
    instance: Option<String>,
    #[arg(long)]
    module: Option<String>,
    #[arg(long)]
    all: bool,
}

#[derive(Args)]
pub struct Token {
    #[arg(long)]
    name: String,
    #[arg(long, num_args = 1..)]
    call: Vec<String>,
    #[arg(long, num_args = 1..)]
    provide: Vec<String>,
    #[arg(long, num_args = 1..)]
    emit: Vec<String>,
    #[arg(long, num_args = 1..)]
    subscribe: Vec<String>,
    #[arg(long, num_args = 1..)]
    control: Vec<String>,
    #[arg(long, num_args = 1..)]
    pane: Vec<String>,
    #[arg(long, default_value = "")]
    origin: String,
    /// Token lifetime, e.g. 30m or 1h (at most 24h).
    #[arg(long, value_name = "DURATION", value_parser = duration)]
    ttl: Option<Duration>,
}

#[derive(Args)]
#[command(group(ArgGroup::new("what").required(true).args(["credential", "id"])))]
pub struct Revoke {
    #[arg(value_name = "TOKEN")]
    credential: Option<String>,
    #[arg(long, value_name = "REVOCATION_ID")]
    id: Option<String>,
}

fn duration(text: &str) -> Result<Duration, String> {
    let invalid = || "expected a positive duration in ms, s, m or h".to_owned();
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit())
            .ok_or_else(invalid)?,
    );
    let scale = match unit {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return Err(invalid()),
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|&n| n > 0)
        .map(Duration::from_millis)
        .ok_or_else(invalid)
}

impl Call {
    fn payload(&mut self) -> Result<Vec<u8>> {
        let source: Box<dyn Read> = if let Some(path) = &self.file {
            Box::new(std::fs::File::open(path).with_context(|| path.display().to_string())?)
        } else if self.payload.as_deref() == Some("-") {
            Box::new(io::stdin())
        } else {
            return Ok(self.payload.take().unwrap_or_default().into_bytes());
        };
        let mut bytes = Vec::new();
        source
            .take(u64::from(tilr_bus::limits::MAX_FRAME) + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= tilr_bus::codec::MAX_FRAME,
            "payload exceeds the bus frame limit"
        );
        Ok(bytes)
    }
}

pub async fn run(client: &Bus, command: Command) -> Result<ExitCode> {
    match execute(client, command).await {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error) if error.is::<BusError>() => {
            eprintln!("{error}");
            Ok(ExitCode::FAILURE)
        }
        Err(error) => Err(error),
    }
}

async fn execute(client: &Bus, command: Command) -> Result<()> {
    let (method, request) = match command {
        Command::Call(mut call) => {
            let payload = call.payload()?;
            let options = CallOptions {
                target: call.target,
                timeout: call.timeout,
                content_type: Some(call.content_type),
                credential: call
                    .credential
                    .as_deref()
                    .map(Credential::from_base64url)
                    .transpose()?,
                ..Default::default()
            };
            let reply = client.call(&call.method, payload, options).await?;
            io::stdout().write_all(&reply.payload)?;
            return Ok(());
        }
        Command::Sub { pattern } => {
            let mut subscription = client.subscribe(&pattern).await?;
            while let Some(event) = subscription.next().await {
                writeln!(io::stdout(), "{} {}", event.subject, event_payload(&event)?)?;
            }
            return Err(BusError::unavailable("subscription ended").into());
        }
        Command::Token(token) => {
            let ttl = token.ttl.unwrap_or_default();
            ensure!(ttl <= Duration::from_secs(86_400), "ttl is at most 24h");
            let request = bus::TokenRequest {
                name: token.name,
                call: token.call,
                provide: token.provide,
                emit: token.emit,
                subscribe: token.subscribe,
                control: token.control,
                pane: token.pane,
                origin: token.origin,
                ttl_ms: ttl.as_millis().try_into()?,
            };
            let reply: bus::TokenReply = client
                .call_typed(methods::BUS_TOKEN.name, &request, CallOptions::default())
                .await?;
            println!(
                "{}",
                Credential::from_bytes(reply.credential).to_base64url()
            );
            return Ok(());
        }
        Command::Revoke(revoke) => {
            use bus::revoke_request::What;
            let what = match revoke.id {
                Some(id) => What::RevocationId(id),
                None => What::Credential(
                    Credential::from_base64url(&revoke.credential.context("missing token")?)?
                        .as_bytes()
                        .clone(),
                ),
            };
            let _: bus::RevokeReply = client
                .call_typed(
                    methods::BUS_REVOKE.name,
                    &bus::RevokeRequest { what: Some(what) },
                    CallOptions::default(),
                )
                .await?;
            return Ok(());
        }
        Command::RotateKey => {
            let _: bus::RotateKeyReply = client
                .call_typed(
                    methods::BUS_ROTATE_KEY.name,
                    &bus::RotateKeyRequest {},
                    CallOptions::default(),
                )
                .await?;
            return Ok(());
        }
        Command::Ls => (methods::BUS_INSTANCES, json!({})),
        Command::Start { instance } => (methods::BUS_START, json!({"instance": instance})),
        Command::Stop { instance } => (methods::BUS_STOP, json!({"instance": instance})),
        Command::Reload(reload) => {
            let request = if let Some(instance) = reload.instance {
                json!({"instance": instance})
            } else if let Some(module) = reload.module {
                json!({"module": module})
            } else {
                json!({"all": reload.all})
            };
            (methods::BUS_RELOAD, request)
        }
        Command::ReloadConfig => (methods::BUS_RELOAD_CONFIG, json!({})),
    };
    let reply = client
        .call(
            method.name,
            request.to_string(),
            CallOptions::default().content_type(CONTENT_TYPE_JSON),
        )
        .await?;
    let mut out = io::stdout().lock();
    out.write_all(&reply.payload)?;
    out.write_all(b"\n")?;
    Ok(())
}

// Core events are always protobuf. Use the same proto3 JSON representation as
// the core's unary methods, including string-valued uint64s and enum names.
fn event_payload(event: &Event) -> Result<String, BusError> {
    let value: Value = match event.subject.as_str() {
        events::PANE_CREATED | events::PANE_CHANGED | events::PANE_TITLE => {
            event.decode::<pane::PaneInfo>()?.to_json()
        }
        events::PANE_EXITED => event.decode::<pane::PaneExited>()?.to_json(),
        events::PANE_BELL | events::PANE_COMMAND_FINISHED => {
            let activity = event.decode::<pane::PaneActivity>()?;
            json!({
                "paneId": activity.pane_id,
                "kind": activity.kind().as_str_name(),
                "atMs": activity.at_ms.to_string(),
            })
        }
        events::PANE_COPIED => {
            let copied = event.decode::<pane::Copied>()?;
            json!({
                "paneId": copied.pane_id,
                "transferId": copied.transfer_id.to_string(),
                "mime": copied.mime,
                "totalSize": copied.total_size.to_string(),
            })
        }
        events::BUS_CONNECTION_ENDED => {
            let ended = event.decode::<bus::ConnectionEnded>()?;
            json!({
                "connectionId": ended.connection_id.to_string(),
                "supersededBy": ended.superseded_by.to_string(),
            })
        }
        subject if subject.starts_with(events::FS_CHANGED_PREFIX) => {
            let changed = event.decode::<fs::FsChanged>()?;
            json!({
                "watch": changed.watch,
                "path": changed.path,
                "kind": changed.kind().as_str_name(),
                "pathBytes": STANDARD.encode(&changed.path_bytes),
                "watchId": changed.watch_id.to_string(),
            })
        }
        _ => return Ok(STANDARD.encode(&event.payload)),
    };
    Ok(value.to_string())
}

mod agent;
mod auth;
mod clipboard;
mod cloud;
mod config;
mod durable;
mod exec;
mod files;
mod host;
mod identity;
mod local;
mod metrics;
mod notify;
mod outbox;
#[cfg(all(feature = "failpoints", target_os = "macos"))]
mod pipe_hook;
mod private;
mod ps;
mod reload_request;
mod socks;
mod supervisor;
mod test_owner;
mod update;

// The pane process, launch profiles and the pane sandbox (crate tilr-panes) and
// what the server shares with them (tilrd-common), under the paths the server uses.
#[cfg(feature = "panes")]
use tilr_panes::{pane, profile, sandbox, shell};
pub use tilrd_common::exe;
use tilrd_common::pane_env;
use tilrd_common::{fail, reload, time};

/// The bus broker, declared in `supervisor` (see `bus/mod.rs`).
use supervisor::bus;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use sha2::{Digest, Sha256};

/// The build: package version and commit, e.g. `0.1.0-26449dd`.
pub const VERSION: &str = env!("TILR_VERSION");
/// What the build runs on, as releases name it, e.g. `linux-aarch64`.
pub const PLATFORM: &str = env!("TILR_PLATFORM");

#[derive(Parser)]
#[command(
    name = "tilrd",
    version = concat!(env!("TILR_VERSION"), " (", env!("TILR_PLATFORM"), ")"),
    about = "Terminal server: ptys behind a WebSocket",
    long_about = "Terminal server: ptys behind a WebSocket. A service: started by `tilr`, \
        a service manager or the Tilr app, not run by hand. Users type `tilr …` \
        (`tilr token`, `tilr cloud login`, `tilr update`, `tilr ps`)."
)]
struct Cli {
    /// The TCP address for WebSocket clients, which present the access
    /// token: the Tilr app, remote clients through an SSH or Cloud tunnel.
    /// Loopback unless told otherwise, e.g. 0.0.0.0:7890 or [::]:7890.
    #[arg(long, env = "TILR_LISTEN", default_value = "127.0.0.1:7890")]
    listen: SocketAddr,

    /// No TCP port: serve the Unix socket only.
    #[arg(long)]
    no_listen: bool,

    /// The Unix socket for local clients (`tilr`), which need no token.
    /// Default: $TILR_SOCKET, else tilrd.sock in $XDG_RUNTIME_DIR/tilr, else
    /// in tilr-<uid> in the temporary directory. With a TCP port and no
    /// --socket, a socket that cannot be taken (another tilrd serves it) is
    /// a warning, not an error.
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Serve no Unix socket (not with --no-listen).
    #[arg(long, conflicts_with = "socket")]
    no_socket: bool,

    /// Internal: the descriptor of the socket's lock file, locked by the
    /// `tilr` that started this server. Such a server goes on without TCP
    /// when its port is taken (the Tilr app's server, another user's): the
    /// socket is what `tilr` needs.
    #[arg(long, hide = true)]
    lock_fd: Option<i32>,

    /// Browser origins allowed to connect. Clients that send no Origin header
    /// (anything that is not a browser) are always allowed. Given, replaces
    /// the configuration file's list; neither: tilr://app, tilr://tilr,
    /// http://127.0.0.1:7891, http://localhost:7891.
    #[arg(long = "allow-origin")]
    allow_origins: Vec<String>,

    /// The configuration file, see config.rs. Default:
    /// $XDG_CONFIG_HOME/tilr/server.toml (~/.config/tilr/server.toml), which
    /// may be missing; a file named here must exist.
    #[arg(long, env = config::CONFIG_ENV)]
    config: Option<PathBuf>,

    /// Let anyone who can reach the server use it, without the access token.
    /// A server started this way gets no tunnel from tilr Cloud.
    #[arg(long)]
    no_auth: bool,

    /// The `cloudflared` that carries the tunnel of a server linked to tilr
    /// Cloud.
    #[arg(long, env = "TILR_CLOUDFLARED", default_value = "cloudflared")]
    cloudflared: PathBuf,

    /// Do not offer the shared clipboard: clients cannot upload content, and
    /// the panes get no `xclip` and `wl-paste` of the server's.
    #[arg(long)]
    no_clipboard: bool,

    /// Largest clipboard copy or upload. Overrides `[clipboard] max_bytes` (default 64MB).
    #[arg(long, value_parser = clipboard::parse_size)]
    clipboard_max: Option<u64>,

    /// Seconds uploaded clipboard content stays available. 0 = until replaced.
    #[arg(long, default_value_t = 300)]
    clipboard_ttl: u64,

    /// Seconds a client may stay silent before it is dropped. The server
    /// pings its clients, so only one that is gone stays silent. 0 = never.
    #[arg(long, default_value_t = 30)]
    client_timeout: u64,

    /// Serve a SOCKS5 proxy on the same port, so a browser elsewhere reaches
    /// what listens on this machine: the WebSocket at /socks (through a
    /// tunnel too) and raw SOCKS5 with the access token as the password.
    /// Also `socks = true` in the configuration file.
    #[arg(long)]
    socks: bool,

    /// Do not offer the files of this machine to clients (no file browser,
    /// no editing). Also `[files] enabled = false` in the configuration
    /// file, which says which directories are offered.
    #[arg(long)]
    no_files: bool,

    /// Do not forward the SSH agent of the clients to the panes (no
    /// SSH_AUTH_SOCK in them). Also `agent = false` in the configuration
    /// file.
    #[arg(long)]
    no_agent: bool,

    /// Do not let clients run programs on this machine outside a pane
    /// (Exec). Also `exec = false` in the configuration file.
    #[arg(long)]
    no_exec: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Internal: per-pane process started by the supervisor.
    #[cfg(feature = "panes")]
    #[command(hide = true)]
    Pane(pane::Args),
    /// Internal: the pane provider, an instance of the bus (`bus.toml`) that
    /// holds the namespace `pane` and runs the pane processes.
    #[cfg(feature = "panes")]
    #[command(hide = true)]
    Panes,
    /// Internal: print the versions of the reload state this executable
    /// reads. A running server asks before reloading into it. Kept for the
    /// Tilr app; see the daemon-lifecycle spec.
    #[command(hide = true)]
    StateFormats,
    /// Internal: request reload from servers running from this installation.
    #[command(hide = true)]
    Reload,
    /// List the panes of a running server: id, pid of the pane process,
    /// size, viewers, directory and command. For users: `tilr ps`; kept
    /// for the Tilr app, which asks with --url and --server-version; see the
    /// daemon-lifecycle spec.
    #[command(hide = true)]
    Ps {
        /// Where the server listens, e.g. ws://127.0.0.1:7890. Default: its
        /// Unix socket (see --socket).
        #[arg(long)]
        url: Option<String>,
        /// Internal health check: print the connected server's version.
        #[arg(long, hide = true)]
        server_version: bool,
    },
    /// Print the access token clients must present. For users: `tilr
    /// token`, which runs this in the server; kept for the Tilr app; see the
    /// daemon-lifecycle spec.
    #[command(hide = true)]
    Token,
    /// Link this machine to tilr Cloud, which lists it among your machines
    /// and gives it a tunnel. For users: `tilr cloud`, which runs this in the
    /// server.
    #[command(hide = true)]
    Cloud {
        #[command(subcommand)]
        command: CloudCommand,
    },
    /// Replace this executable and the tilr next to it with the latest
    /// release. A running server reloads itself and keeps its shells. For
    /// users: `tilr update`, which runs this in the server.
    #[command(hide = true)]
    Update {
        /// Show installed/available versions and channel without installing.
        /// Exit 0: same version; 2: different version; 1: error.
        #[arg(long)]
        check: bool,
        /// Where releases are fetched from.
        #[arg(long, env = "TILR_CDN", default_value = update::DEFAULT_CDN)]
        cdn: String,
    },
    /// Internal: fetch and validate a release for deploy.
    #[command(hide = true)]
    FetchRelease {
        #[arg(long)]
        platform: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, env = "TILR_CDN", default_value = update::DEFAULT_CDN)]
        cdn: String,
        #[arg(long)]
        archive: Option<PathBuf>,
    },
    /// Run in a pane: ask the tilr client watching it to open something.
    #[command(flatten)]
    Host(host::Command),
}

#[derive(Subcommand)]
enum CloudCommand {
    /// Link this machine to your account: shows a code to confirm in a
    /// browser.
    Login {
        /// Where tilr Cloud is.
        #[arg(
            long,
            env = "TILR_CLOUD",
            default_value = cloud::DEFAULT_URL,
            value_parser = cloud::parse_url
        )]
        url: String,
        /// What to call this machine there. The host name, if not given.
        #[arg(long)]
        name: Option<String>,
    },
    /// Unlink this machine and remove its tunnel.
    Logout,
    /// Say whether this machine is linked.
    Status,
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn main() -> anyhow::Result<ExitCode> {
    #[cfg(feature = "failpoints")]
    {
        if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("state-formats")) {
            // The child of the pane provider's check has a point of its own.
            match std::env::var(fail::SCOPE_ENV) {
                Ok(scope) => fail::point(&format!("{scope}-state-formats-before-startup"))?,
                Err(_) => fail::point("state-formats-before-startup")?,
            }
        }
        if std::env::var_os(reload::CHECK_ENV).is_some() {
            fail::point("check-successor-before-startup")?;
        }
        fail::probe_started()?;
    }
    let exe = exe();
    let mut args = std::env::args_os();
    // Started as `xclip` or `wl-paste` through the links the server puts on
    // the PATH of its panes.
    if let Some(tool) = args.next().as_deref().and_then(clipboard::shim_name) {
        return Ok(clipboard::shim(tool, exe, args.collect()));
    }
    // Started as `tilr` through the link the server puts on the PATH of its
    // panes.
    if std::env::args_os()
        .next()
        .is_some_and(|argv0| host::is_shim(&argv0))
    {
        return Ok(host::shim(exe, args.collect()));
    }

    // Started by a reloading server or pane process to show that this
    // executable can resume from the state it would be left. Nothing is
    // logged: the answer goes to stdout.
    if let Some(state) = std::env::var_os(reload::CHECK_ENV) {
        return Ok(reload::answer_check(|| check_resume(Path::new(&state))));
    }

    // A supervisor exec'd by a reload starts with SIGUSR1, SIGHUP, SIGTERM
    // and SIGINT held: note what came meanwhile and let them in again before
    // any thread or child is started.
    reload::take_held_signals();

    // Write errors are dropped: stderr may be a terminal that hung up (EIO),
    // and reporting that to stderr again would panic.
    // Colors for a terminal only: the log of a server `tilr` started is a file.
    let colors = std::io::IsTerminal::is_terminal(&std::io::stderr())
        && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    let (filter, ignored) = log_filter(std::env::var_os("RUST_LOG"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(colors)
        .with_writer(std::io::stderr)
        .log_internal_errors(false)
        .init();
    if let Some(reason) = ignored {
        tracing::warn!("RUST_LOG ignored: {reason}");
    }

    let cli = Cli::parse();
    match cli.command {
        #[cfg(feature = "panes")]
        Some(Command::Pane(args)) => pane::run(args)?,
        #[cfg(feature = "panes")]
        Some(Command::Panes) => {
            pane_provider_dirs(cli.config.as_deref())?;
            tilr_panes::provider::run()?
        }
        Some(Command::Reload) => reload_request::request(exe)?,
        Some(Command::StateFormats) => print!("{}", reload::formats()),
        Some(Command::Ps {
            url,
            server_version,
        }) => ps::run(url.as_deref(), server_version)?,
        Some(Command::Token) => {
            apply_strict_modes(cli.config.as_deref())?;
            auth::print()?;
        }
        Some(Command::Cloud { command }) => {
            apply_strict_modes(cli.config.as_deref())?;
            match command {
                CloudCommand::Login { url, name } => cloud::login(&url, name)?,
                CloudCommand::Logout => cloud::logout()?,
                CloudCommand::Status => cloud::status()?,
            }
        }
        Some(Command::Update { cdn, check }) => {
            let config = config::load(cli.config.as_deref())?;
            if check {
                return update::check(&cdn, config.update_channel);
            }
            update::run(&cdn, config.update_channel, exe)?;
        }
        Some(Command::FetchRelease {
            platform,
            out,
            cdn,
            archive,
        }) => update::fetch_release(&cdn, &platform, &out, archive.as_deref())?,
        Some(Command::Host(command)) => return Ok(host::run(command)),
        None => {
            // Before anything is bound: a signal from here until the
            // supervisor's handlers is recorded for them, not fatal. No
            // thread runs yet (tracing's subscriber starts none).
            reload::record_signals();
            // From here on they are blocked on every thread but the one
            // their handlers run on, so that a reload can hold them all.
            reload::serve_signals()?;
            test_owner::watch()?;
            let options = server_options(cli)?;
            tracing::info!(origins = ?options.allow_origins, "browser origins allowed");
            supervisor::run(options)?
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The log filter from `RUST_LOG` (tracing directives), `info` when it is
/// unset or empty; an invalid value gives `info` and the reason to log once
/// the logger is up.
fn log_filter(
    value: Option<std::ffi::OsString>,
) -> (tracing_subscriber::EnvFilter, Option<String>) {
    let info = || tracing_subscriber::EnvFilter::new("info");
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return (info(), None);
    };
    let Some(value) = value.to_str() else {
        return (info(), Some("not valid UTF-8".to_owned()));
    };
    match tracing_subscriber::EnvFilter::try_new(value) {
        Ok(filter) => (filter, None),
        Err(err) => (info(), Some(err.to_string())),
    }
}

/// `strict_modes` of the configuration `config`, for a command that touches
/// the state directory as the server does (`token`, `cloud`).
fn apply_strict_modes(config: Option<&Path>) -> anyhow::Result<()> {
    let config = config::load(config)?;
    let strict = config::strict_modes(&config);
    private::set_strict_modes(strict);
    if let Some(dir) = identity::state_dir()
        && let Some(warning) = tilr_proto::local::check_dir(&dir, "state directory", None, strict)
            .map_err(anyhow::Error::msg)?
    {
        tracing::warn!("{warning}");
    }
    Ok(())
}

/// What the command line and the configuration file make of a server.
fn server_options(cli: Cli) -> anyhow::Result<supervisor::Options> {
    if cli.no_listen && cli.no_socket {
        anyhow::bail!("nothing to listen on: --no-socket and --no-listen");
    }
    let listen = (!cli.no_listen).then_some(supervisor::ListenOptions {
        addr: cli.listen,
        required: cli.lock_fd.is_none(),
    });
    let local = (!cli.no_socket).then(|| supervisor::LocalOptions {
        // A socket asked for by name, or the only way in, must work.
        required: cli.socket.is_some() || cli.no_listen,
        path: cli.socket.as_deref().map_or_else(
            tilr_proto::local::socket_path,
            tilr_proto::local::mapped_socket,
        ),
        lock_fd: cli.lock_fd,
    });
    let config = config::load(cli.config.as_deref())?;
    private::set_strict_modes(config::strict_modes(&config));
    if let Some(file) = cli.config.as_deref() {
        config::set_server_file(file);
    }
    let allow_origins = config::allow_origins(cli.allow_origins, &config);
    #[cfg(feature = "panes")]
    {
        if let Some(dir) = config::profiles_dir(cli.config.as_deref(), &config)? {
            profile::set_dir(dir);
        }
        sandbox::set_server_dirs(cli.config.as_deref(), profile::dir());
    }
    Ok(supervisor::Options {
        listen,
        local,
        allow_origins,
        update_channel: config.update_channel,
        config_path: cli.config.map(std::path::absolute).transpose()?,
        clipboard: if cli.no_clipboard {
            None
        } else {
            Some(clipboard::Limits {
                max_bytes: config::clipboard_max(cli.clipboard_max, &config)?,
                ttl: (cli.clipboard_ttl > 0).then(|| Duration::from_secs(cli.clipboard_ttl)),
            })
        },
        auth: !cli.no_auth,
        cloudflared: cli.cloudflared,
        client_timeout: (cli.client_timeout > 0).then(|| Duration::from_secs(cli.client_timeout)),
        socks: config::socks(cli.socks, &config),
        files: config::files(cli.no_files, &config)?,
        agent: config::agent(cli.no_agent, &config),
        exec: config::exec(cli.no_exec, &config),
    })
}

#[cfg(feature = "panes")]
/// Where the pane provider finds the profiles and puts what its sandboxes need:
/// where the server would, from the same configuration file.
fn pane_provider_dirs(config_file: Option<&Path>) -> anyhow::Result<()> {
    let config = config::load(config_file)?;
    private::set_strict_modes(config::strict_modes(&config));
    if let Some(dir) = config::profiles_dir(config_file, &config)? {
        profile::set_dir(dir);
    }
    sandbox::set_server_dirs(config_file, profile::dir());
    Ok(())
}

/// The check child of a reload (see [`reload`]): take the command line and
/// the configuration as the successor will, and resume from the copy of the
/// state at `state` up to where the successor would take over.
fn check_resume(state: &Path) -> anyhow::Result<()> {
    let cli = Cli::try_parse().map_err(|err| {
        let message = err.to_string();
        let first = message.lines().next().unwrap_or_default();
        anyhow::anyhow!(
            "the command line: {}",
            first.strip_prefix("error: ").unwrap_or(first)
        )
    })?;
    match cli.command {
        None => supervisor::check(&server_options(cli)?, state),
        #[cfg(feature = "panes")]
        Some(Command::Pane(args)) => pane::check(&args, state),
        #[cfg(feature = "panes")]
        Some(Command::Panes) => tilr_panes::provider::check(state),
        Some(_) => {
            anyhow::bail!("not the command line of a server, a pane process or the pane provider")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_cloud_url_on_the_command_line_is_the_default() {
        let cli = Cli::try_parse_from(["tilrd", "cloud", "login", "--url", ""]).unwrap();
        let Some(Command::Cloud {
            command: CloudCommand::Login { url, .. },
        }) = cli.command
        else {
            panic!("not cloud login");
        };
        assert_eq!(url, cloud::DEFAULT_URL);
    }
}

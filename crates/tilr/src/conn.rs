//! One verified WebSocket connection to the server's bus.

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow};
use tilr_bus::{
    Bus, CallOptions, ConnectOptions,
    client::{ws_config, ws_request},
    methods,
    server::{InfoReply, InfoRequest},
};
use tokio::net::{TcpStream, UnixStream};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::target::Target;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Keep a client-side deadline even if the server never answers.
pub fn request_options() -> CallOptions {
    CallOptions::default().timeout(Duration::from_secs(10))
}

pub struct Conn {
    pub bus: Bus,
    server_pid: Option<i32>,
}

/// Why a connection could not be made.
#[derive(Debug)]
pub enum ConnectError {
    /// Nothing listens there: no socket, or one nobody accepts on.
    NoServer(std::io::Error),
    /// Something answered, but not as tilrd does, or turned this client away.
    Other(anyhow::Error),
    /// Not talked to: the runtime directory is not this user's alone, or
    /// another user serves the socket.
    Untrusted(anyhow::Error),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoServer(err) => write!(f, "{err}"),
            Self::Other(err) | Self::Untrusted(err) => write!(f, "{err:#}"),
        }
    }
}

impl std::error::Error for ConnectError {}

impl Conn {
    pub async fn connect(target: &Target, client_id: &str) -> Result<Self, ConnectError> {
        let attempt = async {
            let options = ConnectOptions::new("tilr").client_id(client_id);
            let (bus, server_pid) = match target {
                Target::Local(path) => {
                    let ws = open_local(path).await?;
                    let pid = ws.get_ref().peer_cred().ok().and_then(|peer| peer.pid());
                    (
                        Bus::connect_websocket(ws, String::new(), options).await,
                        pid,
                    )
                }
                Target::Remote { url, token } => {
                    let ws = open_remote(url).await?;
                    (
                        Bus::connect_websocket(ws, token.clone(), options).await,
                        None,
                    )
                }
            };
            let bus = bus.map_err(|err| ConnectError::Other(anyhow!(err.message)))?;
            Ok(Self { bus, server_pid })
        };
        tokio::time::timeout(CONNECT_TIMEOUT, attempt)
            .await
            .map_err(|_| ConnectError::Other(anyhow!("{target} did not answer")))?
    }

    pub fn server_pid(&self) -> Option<i32> {
        self.server_pid
    }

    pub async fn server_info(&self) -> Result<InfoReply> {
        Ok(self
            .bus
            .call_typed(
                methods::SERVER_INFO.name,
                &InfoRequest {},
                request_options(),
            )
            .await?)
    }
}

/// The local server's WebSocket. Nothing is sent before the socket is known
/// to be this user's: in the runtime directory (the default socket), the
/// directory must be private to the user; wherever it is, the process on the
/// other end must run as this user.
async fn open_local(path: &Path) -> Result<WebSocketStream<UnixStream>, ConnectError> {
    if tilr_proto::local::is_default(path)
        && let Some(dir) = path.parent()
    {
        tilr_proto::local::check_runtime_dir(dir)
            .map_err(|err| ConnectError::Untrusted(anyhow!(err)))?;
    }
    let stream = UnixStream::connect(path).await.map_err(|err| {
        use std::io::ErrorKind::{ConnectionRefused, NotFound};
        match err.kind() {
            NotFound | ConnectionRefused => ConnectError::NoServer(err),
            _ => ConnectError::Other(
                anyhow::Error::new(err).context(format!("connect to {}", path.display())),
            ),
        }
    })?;
    check_peer(&stream, path)?;
    let request =
        ws_request(tilr_proto::local::URL, None).map_err(|err| ConnectError::Other(err.into()))?;
    let (ws, _) = tokio_tungstenite::client_async_with_config(request, stream, Some(ws_config()))
        .await
        .map_err(|err| {
            ConnectError::Other(anyhow!(
                "{} does not answer as tilrd does: {err}",
                path.display()
            ))
        })?;
    Ok(ws)
}

/// The process on the other end of `stream` must run as this user.
fn check_peer(stream: &UnixStream, path: &Path) -> Result<(), ConnectError> {
    use std::os::fd::AsFd;
    tilr_proto::local::check_peer(stream.as_fd(), path)
        .map_err(|err| ConnectError::Untrusted(anyhow!(err)))
}

async fn open_remote(
    url: &str,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, ConnectError> {
    let request = ws_request(url, None).map_err(|err| ConnectError::Other(err.into()))?;
    let (ws, _) = tilr_websocket::connect_with_config(request, Some(ws_config()))
        .await
        .map_err(|err| {
            use tokio_tungstenite::tungstenite::Error;
            match err {
                Error::Io(err) => ConnectError::NoServer(err),
                err => ConnectError::Other(
                    anyhow::Error::new(err).context(format!("connect to {url}")),
                ),
            }
        })?;
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Plain(tcp) => tcp,
        MaybeTlsStream::Rustls(tls) => tls.get_ref().0,
        _ => return Ok(ws),
    };
    tcp.set_nodelay(true)
        .map_err(|err| ConnectError::Other(err.into()))?;
    Ok(ws)
}

#[cfg(test)]
mod bundled_tls_tests {
    use tilr_websocket::test_support;

    #[tokio::test]
    async fn client_uses_the_bundled_trust_anchors() {
        let (url, server) = test_support::peer_with_bundled_issuer_name().await;
        let error = super::open_remote(&url).await.unwrap_err();
        server.await.unwrap();
        test_support::assert_bundled_root_was_used(error);
    }
}

#[cfg(test)]
#[path = "../../tilr-bus/tests/common/mod.rs"]
pub(crate) mod peer;

#[cfg(test)]
mod update_wait_tests {
    use super::peer;
    use crate::commands::server_command;
    use prost::Message;
    use tilr_bus::{Bus, exec, methods, server};
    use tilr_bus::{
        ConnectOptions,
        bus::{End, envelope::Msg},
    };

    #[tokio::test]
    async fn update_waits_for_the_version_even_if_the_first_bus_closes_after_hello() {
        use tilr_bus::bus::{Reply, envelope::Msg, reply};
        use tokio::net::TcpListener;

        peer::within(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let target = crate::Target::Remote {
                url: format!("ws://{}", listener.local_addr().unwrap()),
                token: String::new(),
            };
            let broker = async {
                for answer in [false, true] {
                    let mut socket = peer::Peer::accept_ws(&listener).await;
                    socket.greet(peer::ack("owner")).await;
                    let Msg::Call(call) = socket.recv().await else {
                        panic!("expected server.info")
                    };
                    assert_eq!(call.method, "server.info");
                    if answer {
                        let info = tilr_bus::server::InfoReply {
                            server_version: "updated".into(),
                            ..Default::default()
                        };
                        socket
                            .send(Msg::Reply(Reply {
                                id: call.id,
                                result: Some(reply::Result::Payload(info.encode_to_vec().into())),
                                ..Default::default()
                            }))
                            .await;
                    }
                }
            };
            let client = async {
                assert_eq!(
                    crate::after_update(&target, "client").await.unwrap(),
                    std::process::ExitCode::SUCCESS
                );
            };
            tokio::join!(broker, client);
        })
        .await;
    }

    #[tokio::test]
    async fn update_waits_for_command_exit_after_a_long_launch_delay() {
        let (transport, mut peer) = peer::Peer::pair();
        let task = tokio::spawn(async move {
            let bus = Bus::connect(transport, ConnectOptions::new("tilr"))
                .await
                .unwrap();
            server_command(&bus, &["update".into()]).await.unwrap()
        });
        peer.greet(peer::ack("owner")).await;
        let Msg::Call(call) = peer.recv().await else {
            panic!("expected command")
        };
        assert_eq!(call.method, methods::SERVER_COMMAND.name);
        let request = server::CommandRequest::decode(call.payload).unwrap();
        assert_eq!(request.argv, ["update"]);
        assert_eq!(request.timeout_ms, 0);
        assert_eq!(call.timeout_ms, 0);
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(86_400)).await;
        assert!(!task.is_finished());
        peer.send(Msg::End(End {
            id: call.id,
            payload: exec::ExecExit {
                exec_id: 1,
                ..Default::default()
            }
            .encode_to_vec()
            .into(),
        }))
        .await;
        let exit = task.await.unwrap();
        assert_eq!(exit.code, 0);
        assert!(exit.reason.is_empty());
    }
}

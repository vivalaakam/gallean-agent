use core::option::Option::None;
use gallean_agent::utils::hex;
use sha3::{Digest, Sha3_256};
use std::cell::{Cell, OnceCell};
use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use gallean_agent::credential::{Credential, CredentialError};
use gallean_agent::protobuf;
use gallean_agent::protocol::ActRequest;
use gallean_agent::protocol::Inspected;
use gallean_agent::protocol::ToolResult;
use prost::Message;
use protobuf::game_control_client::GameControlClient;
use protobuf::{ControlArguments, ControlCommand, ToolKind};
use tokio::runtime::Runtime;
use tonic::transport::{Channel, Endpoint};

const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the game signing sequence is exhausted")]
    SequenceExhausted,
    #[error("the game has not issued a signing challenge")]
    NoChallenge,
    #[error("the game did not provide a signing epoch")]
    NoEpoch,
    #[error("the game did not provide a signing sequence")]
    NoSequence,
    #[error(transparent)]
    Runtime(#[from] std::io::Error),
    #[error(transparent)]
    Transport(#[from] tonic::transport::Error),
    #[error(transparent)]
    Rpc(#[from] Box<tonic::Status>),
    #[error(transparent)]
    Protocol(#[from] gallean_agent::protocol::ProtocolError),
}
pub const DEFAULT_ADDRESS: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 7421);

pub struct AgentIdentity {
    pub address: SocketAddr,
    credential: Credential,
}

#[derive(Debug, thiserror::Error)]
pub enum AgentIdentityError {
    #[error("the game control server uses a loopback address")]
    LoopBack,
    #[error(transparent)]
    Credential(#[from] CredentialError),
}

impl AgentIdentity {
    pub fn load(address: SocketAddr, key: Option<&str>) -> Result<Self, AgentIdentityError> {
        if !address.ip().is_loopback() {
            return Err(AgentIdentityError::LoopBack);
        }

        let credential = match key {
            Some(seed) => Credential::from_seed(seed)?,
            None => {
                let hash = Sha3_256::digest(b"default");
                Credential::from_u8(&hash)?
            }
        };
        Ok(Self {
            address,
            credential,
        })
    }
}

pub fn watch(
    identity: AgentIdentity,
    mut update: impl FnMut(Option<ActRequest>),
    stopped: impl Fn() -> bool,
    pairing_notice: impl Fn(&str),
) -> Result<(), ClientError> {
    let mut connection = Connection::new(identity, &pairing_notice);
    let mut previous = None;
    let mut nonce = None;
    while !stopped() {
        let result = connection.request(protobuf::observe(false, nonce));
        let unchanged = result
            .as_ref()
            .is_ok_and(|result| observation_unchanged(result, nonce));
        if !unchanged {
            let snapshot = match result {
                Ok(result) => {
                    nonce = result.nonce.filter(|_| result.snapshot.is_some());
                    result.snapshot
                }
                Err(error) => {
                    tracing::debug!(%error, "waiting for the game server");
                    nonce = None;
                    None
                }
            };
            if snapshot != previous {
                previous = snapshot.clone();
                update(snapshot);
            }
        }
        if !stopped() {
            std::thread::sleep(Duration::from_millis(350));
        }
    }
    Ok(())
}

pub struct InspectRequest {
    pub target: protobuf::InspectTarget,
    pub reply: Sender<Vec<Inspected>>,
}

fn service_inspect(connection: &Connection, requests: &Receiver<InspectRequest>) {
    while let Ok(request) = requests.try_recv() {
        let cards = connection
            .call(protobuf::inspect(request.target))
            .ok()
            .filter(|result| result.status == "ready")
            .map(|result| result.inspected)
            .unwrap_or_default();
        let _ = request.reply.send(cards);
    }
}

pub fn play_shared(
    identity: AgentIdentity,
    mut update: impl FnMut(Option<(ActRequest, Sender<u16>)>),
    stopped: impl Fn() -> bool,
    pairing_notice: impl Fn(&str),
    inspect: &Receiver<InspectRequest>,
) -> Result<(), ClientError> {
    let mut connection = Connection::new(identity, &pairing_notice);
    let mut pending = None;
    while !stopped() {
        let nonce = pending.as_ref().map(|(id, _)| *id);
        let result = connection.request(protobuf::observe(true, nonce));
        if !result
            .as_ref()
            .is_ok_and(|result| observation_unchanged(result, nonce))
        {
            let next = result
                .ok()
                .and_then(|result| result.nonce.zip(result.snapshot));
            match next {
                Some((id, snapshot)) if nonce != Some(id) => {
                    let (reply, selection) = mpsc::channel();
                    pending = Some((id, selection));
                    update(Some((snapshot, reply)));
                }
                None if pending.take().is_some() => update(None),
                _ => {}
            }
        }

        if let Some((id, selection)) = &pending {
            if let Ok(command) = selection.recv_timeout(Duration::from_millis(200)) {
                if stopped() {
                    break;
                }
                if let Err(error) = connection.call(protobuf::act(*id, command)) {
                    tracing::warn!(%error, "command rejected");
                }
                pending = None;
            }
        } else {
            std::thread::sleep(Duration::from_millis(200));
        }
        service_inspect(&connection, inspect);
    }
    Ok(())
}

fn observation_unchanged(result: &ToolResult, nonce: Option<u64>) -> bool {
    nonce.is_some()
        && result.nonce == nonce
        && result.status == "unchanged"
        && result.snapshot.is_none()
}

pub(crate) struct GameSession<'a> {
    connection: Connection<'a>,
}

impl<'a> GameSession<'a> {
    pub(crate) fn new(identity: AgentIdentity, pairing_notice: &'a dyn Fn(&str)) -> Self {
        Self {
            connection: Connection::new(identity, pairing_notice),
        }
    }

    pub(crate) fn request(&mut self, command: ControlCommand) -> Result<ToolResult, ClientError> {
        self.connection.request(command)
    }
}

struct Connection<'a> {
    address: SocketAddr,
    transport: OnceCell<(Runtime, GameControlClient<Channel>)>,
    credential: Credential,
    signing: Option<Signing>,
    last_notice: Option<(String, Option<String>)>,
    pairing_notice: &'a dyn Fn(&str),
}

struct Signing {
    epoch: String,
    sequence: Cell<u64>,
}

impl<'a> Connection<'a> {
    fn new(identity: AgentIdentity, pairing_notice: &'a dyn Fn(&str)) -> Self {
        Self {
            address: identity.address,
            transport: OnceCell::new(),
            credential: identity.credential,
            signing: None,
            last_notice: None,
            pairing_notice,
        }
    }

    fn call(&self, command: ControlCommand) -> Result<ToolResult, ClientError> {
        let signing = self.signing.as_ref().ok_or(ClientError::NoChallenge)?;
        tool_call(self, command, (&self.credential, signing))
    }

    fn refresh_signing(&mut self) -> Result<ToolResult, ClientError> {
        let key_id = self.credential.id().to_owned();
        let mut result = self.grpc(|runtime, mut client| {
            runtime.block_on(client.challenge(protobuf::ChallengeRequest { key_id }))
        })?;
        self.signing = if result.status == "challenge" {
            Some(Signing {
                epoch: result.epoch.take().ok_or(ClientError::NoEpoch)?,
                sequence: Cell::new(result.sequence.ok_or(ClientError::NoSequence)?),
            })
        } else {
            None
        };
        Ok(result)
    }

    fn request(&mut self, command: ControlCommand) -> Result<ToolResult, ClientError> {
        if self.signing.is_none() {
            let challenge = self.refresh_signing()?;
            if self.signing.is_none() {
                return Ok(challenge);
            }
        }
        let response = self.call(command)?;
        match response.status.as_str() {
            "connection_required" => {
                let challenge = self.refresh_signing()?;
                if self.signing.is_none() {
                    return Ok(challenge);
                }
            }
            "player_approval_required" => {}
            _ => {
                if response.status == "ready" || response.status == "controlled" {
                    (self.pairing_notice)("");
                    self.last_notice = None;
                }
                return Ok(response);
            }
        }

        let result = self.call(ControlCommand {
            tool: ToolKind::Connect as i32,
            arguments: Some(ControlArguments {
                public_key: Some(hex(self.credential.public_key())),
                ..Default::default()
            }),
        })?;
        let notice = (result.status.clone(), result.phrase.clone());
        if self.last_notice.as_ref() != Some(&notice) {
            match (&*result.status, &result.phrase) {
                ("pending", Some(phrase)) => (self.pairing_notice)(&format!(
                    "Pairing code: {phrase}  •  Compare and approve in Gallean"
                )),
                ("approved", _) => (self.pairing_notice)(""),
                ("declined", _) => {
                    (self.pairing_notice)("The current player declined agent access.")
                }
                _ => {}
            }
            self.last_notice = Some(notice);
        }
        Ok(result)
    }
}

pub fn play(
    identity: AgentIdentity,
    mut choose: impl FnMut(ActRequest, &mut dyn FnMut()) -> Option<u16>,
    stopped: impl Fn() -> bool,
    pairing_notice: impl Fn(&str),
    inspect: &Receiver<InspectRequest>,
) -> Result<(), ClientError> {
    let mut connection = Connection::new(identity, &pairing_notice);

    while !stopped() {
        let session = match connection.request(ControlCommand {
            tool: ToolKind::TakeControl as i32,
            arguments: Some(ControlArguments {
                autoplay: true,
                ..Default::default()
            }),
        }) {
            Ok(result) => result.session,
            Err(error) => {
                tracing::debug!(%error, "waiting for the game server");
                None
            }
        };
        service_inspect(&connection, inspect);
        if let Some(session) = session {
            let result = play_session(&connection, &session, &mut choose, &stopped, inspect);
            let _ = connection.call(ControlCommand {
                tool: ToolKind::ReleaseControl as i32,
                arguments: Some(ControlArguments {
                    session: Some(session),
                    ..Default::default()
                }),
            });
            if let Err(error) = result {
                tracing::warn!(%error, "control session ended");
            }
        }
        std::thread::sleep(Duration::from_millis(350));
    }

    Ok(())
}

fn play_session(
    connection: &Connection,
    session: &str,
    choose: &mut impl FnMut(ActRequest, &mut dyn FnMut()) -> Option<u16>,
    stopped: &impl Fn() -> bool,
    inspect: &Receiver<InspectRequest>,
) -> Result<(), ClientError> {
    while !stopped() {
        let result = connection.call(ControlCommand {
            tool: ToolKind::Observe as i32,
            arguments: Some(ControlArguments {
                session: Some(session.to_owned()),
                ..Default::default()
            }),
        })?;
        if !matches!(result.status.as_str(), "ready" | "waiting") {
            break;
        }
        if let (Some(decision), Some(snapshot)) = (result.decision, result.snapshot) {
            if let Some(report) = result.report {
                tracing::info!(%report, "game");
            }
            let Some(command) = choose(snapshot, &mut || service_inspect(connection, inspect))
            else {
                break;
            };
            if stopped() {
                break;
            }
            connection.call(ControlCommand {
                tool: ToolKind::Act as i32,
                arguments: Some(ControlArguments {
                    session: Some(session.to_owned()),
                    decision: Some(decision),
                    command: Some(u32::from(command)),
                    ..Default::default()
                }),
            })?;
        } else {
            std::thread::sleep(Duration::from_millis(150));
        }
        service_inspect(connection, inspect);
    }

    Ok(())
}

fn tool_call(
    connection: &Connection<'_>,
    command: ControlCommand,
    (credential, signing): (&Credential, &Signing),
) -> Result<ToolResult, ClientError> {
    let sequence = signing
        .sequence
        .get()
        .checked_add(1)
        .filter(|sequence| *sequence <= i64::MAX as u64)
        .ok_or(ClientError::SequenceExhausted)?;
    signing.sequence.set(sequence);
    let mut message = format!("{}\n{sequence}\n", signing.epoch).into_bytes();
    message.extend_from_slice(&command.encode_to_vec());
    let request = protobuf::SignedCommand {
        key_id: credential.id().to_owned(),
        sequence,
        signature: credential.sign(&message).as_ref().to_vec(),
        command: Some(command),
    };
    connection.grpc(|runtime, mut client| runtime.block_on(client.execute(request)))
}

impl Connection<'_> {
    fn grpc(
        &self,
        call: impl FnOnce(
            &Runtime,
            GameControlClient<Channel>,
        ) -> Result<tonic::Response<protobuf::ControlResult>, tonic::Status>,
    ) -> Result<ToolResult, ClientError> {
        let (runtime, client) = match self.transport.get() {
            Some(transport) => transport,
            None => {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let timeout = Duration::from_secs(3);
                let endpoint = Endpoint::from_shared(format!("http://{}", self.address))?
                    .connect_timeout(timeout)
                    .timeout(timeout);
                let channel = runtime.block_on(async { endpoint.connect_lazy() });
                let client =
                    GameControlClient::new(channel).max_decoding_message_size(MAX_RESPONSE);
                self.transport.get_or_init(|| (runtime, client))
            }
        };
        let result = call(runtime, client.clone())
            .map_err(Box::new)?
            .into_inner();
        Ok(protobuf::decode_result(result)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_seed_uses_the_expected_ed25519_identity() {
        // RFC 8032, section 7.1, test 1.
        let seed = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
        let identity = AgentIdentity::load(DEFAULT_ADDRESS, Some(seed)).unwrap();
        assert_eq!(
            hex(identity.credential.public_key()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert!(AgentIdentity::load(DEFAULT_ADDRESS, Some("invalid")).is_err());
    }

    #[test]
    fn missing_key_falls_back_to_the_default_identity() {
        let default = AgentIdentity::load(DEFAULT_ADDRESS, None).unwrap();
        let again = AgentIdentity::load(DEFAULT_ADDRESS, None).unwrap();
        assert_eq!(default.credential.id(), again.credential.id());
    }

    #[test]
    fn observation_sends_the_signed_protobuf_command() {
        use prost::Message;
        use protobuf::game_control_server::{GameControl, GameControlServer};
        use tonic::{Request, Response, Status};

        struct TestGame {
            key: [u8; 32],
        }

        #[tonic::async_trait]
        impl GameControl for TestGame {
            async fn challenge(
                &self,
                _: Request<protobuf::ChallengeRequest>,
            ) -> Result<Response<protobuf::ControlResult>, Status> {
                Ok(Response::new(protobuf::ControlResult {
                    status: protobuf::ControlStatus::Challenge as i32,
                    epoch: Some("0123456789abcdef0123456789abcdef".into()),
                    sequence: Some(0),
                    ..Default::default()
                }))
            }

            async fn execute(
                &self,
                request: Request<protobuf::SignedCommand>,
            ) -> Result<Response<protobuf::ControlResult>, Status> {
                let request = request.into_inner();
                let mut message = b"0123456789abcdef0123456789abcdef\n1\n".to_vec();
                let command = request.command.unwrap();
                message.extend_from_slice(&command.encode_to_vec());
                ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, self.key)
                    .verify(&message, &request.signature)
                    .map_err(|_| Status::unauthenticated("invalid signature"))?;
                assert_eq!(request.sequence, 1);
                assert_eq!(command.tool, ToolKind::Observe as i32);
                Ok(Response::new(protobuf::ControlResult {
                    status: protobuf::ControlStatus::Waiting as i32,
                    ..Default::default()
                }))
            }
        }

        let listener = std::net::TcpListener::bind((DEFAULT_ADDRESS.ip(), 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let identity = AgentIdentity::load(address, Some(&"01".repeat(32))).unwrap();
        let service = TestGame {
            key: identity.credential.public_key().try_into().unwrap(),
        };
        let (stop, shutdown) = tokio::sync::oneshot::channel::<()>();
        let server = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let incoming = tokio_stream::wrappers::TcpListenerStream::new(
                        tokio::net::TcpListener::from_std(listener).unwrap(),
                    );
                    tonic::transport::Server::builder()
                        .add_service(GameControlServer::new(service))
                        .serve_with_incoming_shutdown(incoming, async {
                            let _ = shutdown.await;
                        })
                        .await
                        .unwrap()
                });
        });

        let mut connection = Connection::new(identity, &|_| {});
        connection.refresh_signing().unwrap();
        assert_eq!(
            connection
                .call(protobuf::observe(false, None))
                .unwrap()
                .status,
            "waiting"
        );
        drop(connection);
        stop.send(()).unwrap();
        server.join().unwrap();
    }
}

use core::option::Option::None;
use gallean_agent::utils::hex;
use sha3::{Digest, Sha3_256};
use std::cell::{Cell, OnceCell};
use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use gallean_agent::credential::{Credential, CredentialError};
use gallean_agent::game_log::GameLog;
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
    logs: Arc<GameLog>,
    mut update: impl FnMut(Option<(ActRequest, Sender<u16>, Option<uuid::Uuid>)>),
    stopped: impl Fn() -> bool,
    pairing_notice: impl Fn(&str),
    inspect: &Receiver<InspectRequest>,
) -> Result<(), ClientError> {
    let mut connection = Connection::new(identity, &pairing_notice, logs);
    let mut pending = None;
    let mut refresh = true;
    while !stopped() {
        if refresh {
            let nonce = pending.as_ref().map(|(id, _)| *id);
            let result = connection.request(protobuf::observe(true, nonce));
            refresh = !result
                .as_ref()
                .is_ok_and(|result| matches!(result.status.as_str(), "ready" | "unchanged"));
            if !result
                .as_ref()
                .is_ok_and(|result| observation_unchanged(result, nonce))
            {
                let parsed = result.ok();
                let next = parsed.and_then(|result| {
                    let play_id = result.play_id;
                    result
                        .nonce
                        .zip(result.snapshot)
                        .map(|(id, snapshot)| (id, snapshot, play_id))
                });
                match next {
                    Some((id, snapshot, play_id)) if nonce != Some(id) => {
                        let (reply, selection) = mpsc::channel();
                        pending = Some((id, selection));
                        update(Some((snapshot, reply, play_id)));
                    }
                    None if pending.take().is_some() => update(None),
                    _ => {}
                }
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
                refresh = true;
            }
        } else {
            std::thread::sleep(Duration::from_millis(200));
        }
        service_inspect(&connection, inspect);
        if !refresh {
            refresh = connection
                .wait_for_change(Duration::from_millis(100))
                .unwrap_or(true);
        }
    }
    Ok(())
}

fn observation_unchanged(result: &ToolResult, nonce: Option<u64>) -> bool {
    nonce.is_some()
        && result.nonce == nonce
        && result.status == "unchanged"
        && result.snapshot.is_none()
}

struct Connection<'a> {
    address: SocketAddr,
    transport: OnceCell<(Runtime, GameControlClient<Channel>)>,
    credential: Credential,
    signing: Option<Signing>,
    last_notice: Option<(String, Option<String>)>,
    changes: Option<tonic::Streaming<protobuf::GameChange>>,
    pairing_notice: &'a dyn Fn(&str),
    logs: Arc<GameLog>,
    log_sequence: u64,
    log_play_id: Option<String>,
}

struct Signing {
    epoch: String,
    sequence: Cell<u64>,
}

impl<'a> Connection<'a> {
    fn new(identity: AgentIdentity, pairing_notice: &'a dyn Fn(&str), logs: Arc<GameLog>) -> Self {
        Self {
            address: identity.address,
            transport: OnceCell::new(),
            credential: identity.credential,
            signing: None,
            last_notice: None,
            changes: None,
            pairing_notice,
            logs,
            log_sequence: 0,
            log_play_id: None,
        }
    }

    fn call(&self, command: ControlCommand) -> Result<ToolResult, ClientError> {
        let signing = self.signing.as_ref().ok_or(ClientError::NoChallenge)?;
        tool_call(self, command, (&self.credential, signing))
    }

    fn refresh_signing(&mut self) -> Result<ToolResult, ClientError> {
        self.changes = None;
        self.log_sequence = 0;
        self.log_play_id = None;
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
    logs: Arc<GameLog>,
    mut choose: impl FnMut(ActRequest, &mut dyn FnMut()) -> Option<u16>,
    stopped: impl Fn() -> bool,
    pairing_notice: impl Fn(&str),
    inspect: &Receiver<InspectRequest>,
) -> Result<(), ClientError> {
    let mut connection = Connection::new(identity, &pairing_notice, logs);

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
            let result = play_session(&mut connection, &session, &mut choose, &stopped, inspect);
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
    connection: &mut Connection,
    session: &str,
    choose: &mut impl FnMut(ActRequest, &mut dyn FnMut()) -> Option<u16>,
    stopped: &impl Fn() -> bool,
    inspect: &Receiver<InspectRequest>,
) -> Result<(), ClientError> {
    let mut refresh = true;
    while !stopped() {
        if !refresh {
            service_inspect(connection, inspect);
            refresh = connection.wait_for_change(Duration::from_millis(100))?;
            if !refresh {
                continue;
            }
        }
        let result = connection.call(ControlCommand {
            tool: ToolKind::Observe as i32,
            arguments: Some(ControlArguments {
                session: Some(session.to_owned()),
                ..Default::default()
            }),
        })?;
        refresh = result.status == "ready";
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
    let request = signed_request(command, credential, signing)?;
    connection.grpc(|runtime, mut client| runtime.block_on(client.execute(request)))
}

fn signed_request(
    command: ControlCommand,
    credential: &Credential,
    signing: &Signing,
) -> Result<protobuf::SignedCommand, ClientError> {
    let sequence = signing
        .sequence
        .get()
        .checked_add(1)
        .filter(|sequence| *sequence <= i64::MAX as u64)
        .ok_or(ClientError::SequenceExhausted)?;
    signing.sequence.set(sequence);
    let mut message = format!("{}\n{sequence}\n", signing.epoch).into_bytes();
    message.extend_from_slice(&command.encode_to_vec());
    Ok(protobuf::SignedCommand {
        key_id: credential.id().to_owned(),
        sequence,
        signature: credential.sign(&message).as_ref().to_vec(),
        command: Some(command),
    })
}

impl Connection<'_> {
    fn transport(&self) -> Result<&(Runtime, GameControlClient<Channel>), ClientError> {
        Ok(match self.transport.get() {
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
        })
    }

    fn wait_for_change(&mut self, timeout: Duration) -> Result<bool, ClientError> {
        if self.changes.is_none() {
            let signing = self.signing.as_ref().ok_or(ClientError::NoChallenge)?;
            let request =
                signed_request(protobuf::observe(false, None), &self.credential, signing)?;
            let (runtime, client) = self.transport()?;
            self.changes = Some(
                runtime
                    .block_on(client.clone().watch(request))
                    .map_err(Box::new)?
                    .into_inner(),
            );
        }
        let message = {
            let (runtime, _) = self.transport.get().expect("transport was initialized");
            let stream = self.changes.as_mut().expect("subscription was initialized");
            match runtime.block_on(async { tokio::time::timeout(timeout, stream.message()).await })
            {
                Err(_) => return Ok(false),
                Ok(Ok(Some(change))) => change,
                Ok(result) => {
                    self.changes = None;
                    return Err(Box::new(result.err().unwrap_or_else(|| {
                        tonic::Status::unavailable("game change stream ended")
                    }))
                    .into());
                }
            }
        };
        Ok(self.handle_change(message))
    }

    fn handle_change(&mut self, change: protobuf::GameChange) -> bool {
        if change.commands.is_empty() {
            return true;
        }
        let refresh = change
            .commands
            .iter()
            .any(|command| command.tool == ToolKind::Observe as i32);
        if change
            .commands
            .iter()
            .any(|command| command.tool == ToolKind::Logs as i32)
        {
            self.fetch_logs();
        }
        refresh
    }

    fn fetch_logs(&mut self) {
        for _ in 0..2 {
            let result = match self.call(protobuf::logs(self.log_sequence)) {
                Ok(result) if result.status == "ready" => result,
                Ok(_) => return,
                Err(error) => {
                    tracing::debug!(%error, "could not read game logs");
                    return;
                }
            };
            let play_id = result.play_id.map(|id| id.to_string());
            if play_id.is_some() && self.log_play_id != play_id {
                self.log_play_id = play_id;
                self.log_sequence = 0;
                if result.logs.is_empty() {
                    continue;
                }
            }
            let mut latest = self.log_sequence;
            for line in &result.logs {
                latest = latest.max(line.sequence);
            }
            if let Some(sequence) = result.log_sequence {
                latest = latest.max(sequence);
            }
            self.log_sequence = latest;
            self.logs.record(self.log_play_id.as_deref(), &result.logs);
            return;
        }
    }

    fn grpc(
        &self,
        call: impl FnOnce(
            &Runtime,
            GameControlClient<Channel>,
        ) -> Result<tonic::Response<protobuf::ControlResult>, tonic::Status>,
    ) -> Result<ToolResult, ClientError> {
        let (runtime, client) = self.transport()?;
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
            type WatchStream =
                tokio_stream::wrappers::ReceiverStream<Result<protobuf::GameChange, Status>>;

            async fn watch(
                &self,
                _: Request<protobuf::SignedCommand>,
            ) -> Result<Response<Self::WatchStream>, Status> {
                let (tx, rx) = tokio::sync::mpsc::channel(1);
                tokio::spawn(async move {
                    tx.send(Ok(protobuf::GameChange {
                        revision: 7,
                        ..Default::default()
                    }))
                    .await
                    .unwrap();
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let _ = tx
                        .send(Ok(protobuf::GameChange {
                            revision: 8,
                            ..Default::default()
                        }))
                        .await;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                });
                Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
                    rx,
                )))
            }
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

        let mut connection = Connection::new(identity, &|_| {}, Arc::new(GameLog::detached()));
        connection.refresh_signing().unwrap();
        assert_eq!(
            connection
                .call(protobuf::observe(false, None))
                .unwrap()
                .status,
            "waiting"
        );
        assert!(connection.wait_for_change(Duration::from_secs(1)).unwrap());
        assert!(!connection
            .wait_for_change(Duration::from_millis(20))
            .unwrap());
        assert!(connection.wait_for_change(Duration::from_secs(1)).unwrap());
        drop(connection);
        stop.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn change_event_with_logs_fetches_and_records_game_log() {
        use prost::Message;
        use protobuf::game_control_server::{GameControl, GameControlServer};
        use tonic::{Request, Response, Status};

        struct TestGame {
            key: [u8; 32],
        }

        #[tonic::async_trait]
        impl GameControl for TestGame {
            type WatchStream =
                tokio_stream::wrappers::ReceiverStream<Result<protobuf::GameChange, Status>>;

            async fn watch(
                &self,
                _: Request<protobuf::SignedCommand>,
            ) -> Result<Response<Self::WatchStream>, Status> {
                let (tx, rx) = tokio::sync::mpsc::channel(1);
                tokio::spawn(async move {
                    tx.send(Ok(protobuf::GameChange {
                        revision: 1,
                        commands: vec![protobuf::ControlCommand {
                            tool: ToolKind::Logs as i32,
                            arguments: None,
                        }],
                    }))
                    .await
                    .unwrap();
                });
                Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
                    rx,
                )))
            }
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
                let number = request.sequence.to_string();
                let mut message =
                    format!("0123456789abcdef0123456789abcdef\n{number}\n").into_bytes();
                let command = request.command.unwrap();
                message.extend_from_slice(&command.encode_to_vec());
                ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, self.key)
                    .verify(&message, &request.signature)
                    .map_err(|_| Status::unauthenticated("invalid signature"))?;
                assert_eq!(command.tool, ToolKind::Logs as i32);
                let args = command.arguments.unwrap();
                assert_eq!(args.log_after, Some(0));
                Ok(Response::new(protobuf::ControlResult {
                    status: protobuf::ControlStatus::Ready as i32,
                    play_id: Some("11111111-2222-3333-4444-555555555555".into()),
                    logs: vec![protobuf::LogLine {
                        sequence: 1,
                        source: protobuf::LogSource::Battle as i32,
                        text: "WorldTurnEndedEvent".into(),
                    }],
                    log_sequence: Some(1),
                    ..Default::default()
                }))
            }
        }

        let listener = std::net::TcpListener::bind((DEFAULT_ADDRESS.ip(), 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let identity = AgentIdentity::load(address, Some(&"02".repeat(32))).unwrap();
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

        let logs = Arc::new(GameLog::detached());
        let mut connection = Connection::new(identity, &|_| {}, Arc::clone(&logs));
        connection.refresh_signing().unwrap();
        assert!(!connection.wait_for_change(Duration::from_secs(1)).unwrap());
        assert_eq!(connection.log_sequence, 1);
        assert_eq!(
            logs.entries()
                .into_iter()
                .map(|entry| entry.text)
                .collect::<Vec<_>>(),
            vec!["WorldTurnEndedEvent"]
        );
        drop(connection);
        stop.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn shared_client_refreshes_on_push_and_accepts_actions_while_idle() {
        use protobuf::game_control_server::{GameControl, GameControlServer};
        use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use tonic::{Request, Response, Status};

        struct Game {
            revision: Arc<AtomicU64>,
            observes: Arc<AtomicUsize>,
            acted: Sender<()>,
            subscribers:
                Arc<Mutex<Vec<tokio::sync::mpsc::Sender<Result<protobuf::GameChange, Status>>>>>,
        }
        #[tonic::async_trait]
        impl GameControl for Game {
            type WatchStream =
                tokio_stream::wrappers::ReceiverStream<Result<protobuf::GameChange, Status>>;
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
            async fn watch(
                &self,
                _: Request<protobuf::SignedCommand>,
            ) -> Result<Response<Self::WatchStream>, Status> {
                let (tx, rx) = tokio::sync::mpsc::channel(1);
                tx.send(Ok(protobuf::GameChange {
                    revision: self.revision.load(Ordering::SeqCst),
                    ..Default::default()
                }))
                .await
                .unwrap();
                self.subscribers.lock().unwrap().push(tx);
                Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
                    rx,
                )))
            }
            async fn execute(
                &self,
                request: Request<protobuf::SignedCommand>,
            ) -> Result<Response<protobuf::ControlResult>, Status> {
                let command = request.into_inner().command.unwrap();
                let args = command.arguments.unwrap_or_default();
                if command.tool == ToolKind::Act as i32 {
                    self.acted.send(()).unwrap();
                    return Ok(Response::new(protobuf::ControlResult {
                        status: protobuf::ControlStatus::Accepted as i32,
                        ..Default::default()
                    }));
                }
                self.observes.fetch_add(1, Ordering::SeqCst);
                let revision = self.revision.load(Ordering::SeqCst);
                if args.if_nonce == Some(revision) {
                    return Ok(Response::new(protobuf::ControlResult {
                        status: protobuf::ControlStatus::Unchanged as i32,
                        nonce: Some(revision),
                        ..Default::default()
                    }));
                }
                let response = protobuf::ControlResult {
                    status: protobuf::ControlStatus::Ready as i32,
                    nonce: Some(revision),
                    snapshot: Some(protobuf::Snapshot {
                        version: u32::from(gallean_agent::protocol::VERSION),
                        phase: protobuf::Phase::World as i32,
                        player_id: 1,
                        turn: revision as i32,
                        journal: Some(protobuf::JournalView::default()),
                        commands: vec![protobuf::Command {
                            kind: protobuf::CommandKind::EndTurn as i32,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                assert!(
                    protobuf::decode_result(response.clone()).is_ok(),
                    "mock response must decode: {:?}",
                    protobuf::decode_result(response.clone())
                );
                Ok(Response::new(response))
            }
        }
        let listener = std::net::TcpListener::bind((DEFAULT_ADDRESS.ip(), 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let revision = Arc::new(AtomicU64::new(1));
        let observes = Arc::new(AtomicUsize::new(0));
        let subscribers = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let (acted, actions) = mpsc::channel();
        let game = Game {
            revision: revision.clone(),
            observes: observes.clone(),
            subscribers: subscribers.clone(),
            acted,
        };
        let (shutdown, ended) = tokio::sync::oneshot::channel::<()>();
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
                        .add_service(GameControlServer::new(game))
                        .serve_with_incoming_shutdown(incoming, async {
                            let _ = ended.await;
                        })
                        .await
                        .unwrap();
                });
        });
        let (updates, frames) = mpsc::channel();
        let stop_client = stopped.clone();
        let client = std::thread::spawn(move || {
            let (_inspect, requests) = mpsc::channel();
            play_shared(
                AgentIdentity::load(address, None).unwrap(),
                Arc::new(GameLog::detached()),
                |frame| {
                    if let Some(frame) = frame {
                        let _ = updates.send(frame);
                    }
                },
                || stop_client.load(Ordering::SeqCst),
                |_| {},
                &requests,
            )
            .unwrap();
        });
        let first = frames
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|error| {
                panic!(
                    "initial frame: {error}; Observe calls: {}",
                    observes.load(Ordering::SeqCst)
                )
            });
        assert_eq!(first.0.turn, 1);
        std::thread::sleep(Duration::from_millis(700));
        assert!(
            observes.load(Ordering::SeqCst) <= 2,
            "steady state must not poll Observe"
        );
        revision.store(2, Ordering::SeqCst);
        subscribers.lock().unwrap()[0]
            .try_send(Ok(protobuf::GameChange {
                revision: 2,
                ..Default::default()
            }))
            .unwrap();
        let second = frames.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(second.0.turn, 2);
        std::thread::sleep(Duration::from_millis(350));
        second.1.send(0).unwrap();
        actions.recv_timeout(Duration::from_secs(3)).unwrap();
        stopped.store(true, Ordering::SeqCst);
        client.join().unwrap();
        shutdown.send(()).unwrap();
        server.join().unwrap();
    }
}

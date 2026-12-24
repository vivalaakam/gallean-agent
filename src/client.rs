use std::cell::Cell;
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use gallean_agent::json::{decode_tool_result, ToolResult};
use gallean_agent::protocol::ActRequest;
use ring::digest::{digest, SHA256};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};

const MAX_RESPONSE: u64 = 8 * 1024 * 1024;
pub const DEFAULT_ADDRESS: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 7421);

pub struct AgentIdentity {
    pub address: SocketAddr,
    credential: Credential,
}

impl AgentIdentity {
    pub fn load(
        address: SocketAddr,
        key_file: Option<&Path>,
        key: Option<&str>,
    ) -> Result<Self, Box<dyn Error>> {
        if !address.ip().is_loopback() {
            return Err("the game control server uses a loopback address".into());
        }

        let credential = if let Some(seed) = key {
            Credential::from_seed(seed)?
        } else if let Some(path) = key_file {
            fs::read(path)
                .map_err(|error| format!("could not read private key {}: {error}", path.display()))
                .and_then(|bytes| {
                    Credential::from_pkcs8(&bytes)
                        .map_err(|error| format!("private key {}: {error}", path.display()))
                })?
        } else {
            let path = std::env::home_dir()
                .ok_or("cannot find the home directory for the Gallean agent key")?
                .join(".gallean-agent")
                .join(format!(
                    "{}-{}-ed25519.pkcs8",
                    address.ip().to_string().replace(':', "_"),
                    address.port()
                ));
            Credential::load_or_create(&path)?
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
) -> Result<(), Box<dyn Error>> {
    let mut connection = Connection::new(identity, &pairing_notice);
    let mut previous = None;
    let mut nonce = None;
    while !stopped() {
        let result = connection.request("observe", &observe_arguments(false, nonce));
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

pub fn play_shared(
    identity: AgentIdentity,
    mut update: impl FnMut(Option<(ActRequest, Sender<u16>)>),
    stopped: impl Fn() -> bool,
    pairing_notice: impl Fn(&str),
) -> Result<(), Box<dyn Error>> {
    let mut connection = Connection::new(identity, &pairing_notice);
    let mut pending = None;
    while !stopped() {
        let nonce = pending.as_ref().map(|(id, _)| *id);
        let result = connection.request("observe", &observe_arguments(true, nonce));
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
                let arguments = format!(r#"{{"nonce":"{id}","command":{command}}}"#);
                if let Err(error) = connection.call("act", &arguments) {
                    tracing::warn!(%error, "command rejected");
                }
                pending = None;
            }
        } else {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(())
}

pub(crate) fn observe_arguments(quick_actions: bool, nonce: Option<u64>) -> String {
    match nonce {
        Some(nonce) => format!(r#"{{"quick_actions":{quick_actions},"if_nonce":"{nonce}"}}"#),
        None => format!(r#"{{"quick_actions":{quick_actions}}}"#),
    }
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

    pub(crate) fn request(
        &mut self,
        tool: &str,
        arguments: &str,
    ) -> Result<ToolResult, Box<dyn Error>> {
        self.connection.request(tool, arguments)
    }
}

struct Connection<'a> {
    address: SocketAddr,
    credential: Credential,
    signing: Option<Signing>,
    last_notice: Option<(String, Option<String>)>,
    pairing_notice: &'a dyn Fn(&str),
}

struct Credential {
    id: String,
    key: Ed25519KeyPair,
}

impl Credential {
    fn from_pkcs8(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
        let key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(bytes)
            .map_err(|_| "invalid Ed25519 PKCS#8 private key")?;
        Ok(Self::new(key))
    }

    fn from_seed(hex: &str) -> Result<Self, Box<dyn Error>> {
        const ERROR: &str =
            "the Ed25519 private key must be a 32-byte seed encoded as 64 hex characters";
        if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ERROR.into());
        }
        let mut seed = [0; 32];
        for (index, byte) in seed.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).map_err(|_| ERROR)?;
        }
        let key = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| ERROR)?;
        Ok(Self::new(key))
    }

    fn new(key: Ed25519KeyPair) -> Self {
        let id = hex(&digest(&SHA256, key.public_key().as_ref()).as_ref()[..16]);
        Self { id, key }
    }

    fn load_or_create(path: &Path) -> Result<Self, Box<dyn Error>> {
        match fs::read(path) {
            Ok(bytes) => return Self::from_pkcs8(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if let Some(parent) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| "could not generate a Gallean agent private key")?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        let result = (|| -> std::io::Result<()> {
            file.write_all(key.as_ref())?;
            file.sync_all()?;
            drop(file);
            fs::hard_link(&temp, path)
        })();
        let _ = fs::remove_file(&temp);
        match result {
            Ok(()) => Self::from_pkcs8(key.as_ref()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::from_pkcs8(&fs::read(path)?)
            }
            Err(error) => Err(error.into()),
        }
    }
}

struct Signing {
    epoch: String,
    sequence: Cell<u64>,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

impl<'a> Connection<'a> {
    fn new(identity: AgentIdentity, pairing_notice: &'a dyn Fn(&str)) -> Self {
        Self {
            address: identity.address,
            credential: identity.credential,
            signing: None,
            last_notice: None,
            pairing_notice,
        }
    }

    fn call(&self, tool: &str, arguments: &str) -> Result<ToolResult, Box<dyn Error>> {
        let signing = self
            .signing
            .as_ref()
            .ok_or("the game has not issued a signing challenge")?;
        tool_call(self.address, tool, arguments, (&self.credential, signing))
    }

    fn refresh_signing(&mut self) -> Result<ToolResult, Box<dyn Error>> {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"auth/challenge","params":{{"key_id":"{}"}}}}"#,
            self.credential.id
        );
        let mut result = call(self.address, &body, "")?;
        self.signing = if result.status == "challenge" {
            Some(Signing {
                epoch: result
                    .epoch
                    .take()
                    .ok_or("the game did not provide a signing epoch")?,
                sequence: Cell::new(
                    result
                        .sequence
                        .ok_or("the game did not provide a signing sequence")?,
                ),
            })
        } else {
            None
        };
        Ok(result)
    }

    fn request(&mut self, tool: &str, arguments: &str) -> Result<ToolResult, Box<dyn Error>> {
        if self.signing.is_none() {
            let challenge = self.refresh_signing()?;
            if self.signing.is_none() {
                return Ok(challenge);
            }
        }
        let response = self.call(tool, arguments)?;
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

        let public_key = hex(self.credential.key.public_key().as_ref());
        let result = self.call("connect", &format!(r#"{{"public_key":"{public_key}"}}"#))?;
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
    mut choose: impl FnMut(ActRequest) -> Option<u16>,
    stopped: impl Fn() -> bool,
    pairing_notice: impl Fn(&str),
) -> Result<(), Box<dyn Error>> {
    let mut connection = Connection::new(identity, &pairing_notice);

    while !stopped() {
        let session = match connection.request("take_control", r#"{"autoplay":true}"#) {
            Ok(result) => result.session,
            Err(error) => {
                tracing::debug!(%error, "waiting for the game server");
                None
            }
        };
        if let Some(session) = session {
            let arguments = format!(r#"{{"session":"{session}"}}"#);
            let result = play_session(&connection, &arguments, &session, &mut choose, &stopped);
            let _ = connection.call("release_control", &arguments);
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
    arguments: &str,
    session: &str,
    choose: &mut impl FnMut(ActRequest) -> Option<u16>,
    stopped: &impl Fn() -> bool,
) -> Result<(), Box<dyn Error>> {
    while !stopped() {
        let result = connection.call("observe", arguments)?;
        if !matches!(result.status.as_str(), "ready" | "waiting") {
            break;
        }
        if let (Some(decision), Some(snapshot)) = (result.decision, result.snapshot) {
            if let Some(report) = result.report {
                tracing::info!(%report, "game");
            }
            let Some(command) = choose(snapshot) else {
                break;
            };
            if stopped() {
                break;
            }
            let arguments =
                format!(r#"{{"session":"{session}","decision":"{decision}","command":{command}}}"#);
            connection.call("act", &arguments)?;
        } else {
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    Ok(())
}

fn tool_call(
    address: SocketAddr,
    tool: &str,
    arguments: &str,
    (credential, signing): (&Credential, &Signing),
) -> Result<ToolResult, Box<dyn Error>> {
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
    );
    let sequence = signing
        .sequence
        .get()
        .checked_add(1)
        .ok_or("game signing sequence exhausted")?;
    signing.sequence.set(sequence);
    let message = format!("{}\n{sequence}\n{body}", signing.epoch);
    let signature = credential.key.sign(message.as_bytes());
    let signature = hex(signature.as_ref());
    let headers = format!("X-Gallean-Key: {}\r\nX-Gallean-Sequence: {sequence}\r\nX-Gallean-Signature: {signature}\r\n", credential.id);
    call(address, &body, &headers)
}

fn call(address: SocketAddr, body: &str, headers: &str) -> Result<ToolResult, Box<dyn Error>> {
    let timeout = Duration::from_secs(3);
    let mut stream = TcpStream::connect_timeout(&address, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    )?;
    let mut response = Vec::new();
    stream.take(MAX_RESPONSE).read_to_end(&mut response)?;
    let headers_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("invalid HTTP response")?;
    if !response.starts_with(b"HTTP/1.1 200 ") {
        return Err("game server rejected the HTTP request".into());
    }
    Ok(decode_tool_result(&response[headers_end + 4..])?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    fn read_request(stream: &mut TcpStream) -> String {
        let mut reader = BufReader::new(stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        String::from_utf8(body).unwrap()
    }

    fn send_response(stream: &mut TcpStream, response: &str) {
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{response}",
            response.len()
        )
        .unwrap();
    }

    #[test]
    fn hex_seed_uses_the_expected_ed25519_identity() {
        // RFC 8032, section 7.1, test 1.
        let seed = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
        let identity = AgentIdentity::load(DEFAULT_ADDRESS, None, Some(seed)).unwrap();
        assert_eq!(
            hex(identity.credential.key.public_key().as_ref()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert!(AgentIdentity::load(DEFAULT_ADDRESS, None, Some("invalid")).is_err());
    }

    #[test]
    fn explicit_key_file_is_loaded_without_generating_a_replacement() {
        let rng = SystemRandom::new();
        let key = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let expected = Credential::from_pkcs8(key.as_ref()).unwrap();
        let path = std::env::temp_dir().join(format!("gallean-key-test-{}.pkcs8", expected.id));

        assert!(AgentIdentity::load(DEFAULT_ADDRESS, Some(&path), None).is_err());
        assert!(!path.exists());

        fs::write(&path, key.as_ref()).unwrap();
        let loaded = AgentIdentity::load(DEFAULT_ADDRESS, Some(&path), None);
        fs::remove_file(path).unwrap();

        assert_eq!(loaded.unwrap().credential.id, expected.id);
    }

    #[test]
    fn read_only_observation_is_signed() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let body = read_request(&mut stream);
            assert!(
                body.contains(r#""name":"observe","arguments":{}"#),
                "{body}"
            );
            send_response(
                &mut stream,
                r#"{"jsonrpc":"2.0","id":1,"result":{"status":"unavailable"}}"#,
            );
        });
        let rng = SystemRandom::new();
        let private_key = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let connection = Connection {
            address,
            credential: Credential::from_pkcs8(private_key.as_ref()).unwrap(),
            signing: Some(Signing {
                epoch: id.into(),
                sequence: Cell::new(1),
            }),
            last_notice: None,
            pairing_notice: &|_| {},
        };
        assert_eq!(
            connection.call("observe", "{}").unwrap().status,
            "unavailable"
        );
        assert_eq!(connection.signing.unwrap().sequence.get(), 2);
        server.join().unwrap();
    }
}

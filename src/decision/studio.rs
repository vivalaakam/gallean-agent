use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use super::json::{parse_json, Json};

const MAX_HTTP_RESPONSE: usize = 2 * 1024 * 1024;
/// The first Decision API call loads the model and can take several minutes.
const DECISION_READ_TIMEOUT: Duration = Duration::from_secs(600);
const PLACEHOLDER_KEY: &str = "sk-uns..._KEY";
const STUDIO_TOKEN_PROGRAM: &str = "\
from unsloth_cli._inference import _studio_token
import sys
token = _studio_token()
if not token:
    sys.exit(1)
sys.stdout.write(token)
";

#[derive(Debug, thiserror::Error)]
pub(crate) enum DecisionError {
    #[error("{0}")]
    Step(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Memory(#[from] gallean_agent::memory::MemoryError),
}

pub(super) fn ask_decision(body: &str, question: &str) -> Result<String, DecisionError> {
    let base = studio_base();
    let (host, port) = parse_studio_http(&base)?;
    let token = studio_token()?;
    if !token_is_safe(&token) {
        return Err(DecisionError::Step(String::from(
            "the Studio token cannot be sent as an HTTP header",
        )));
    }
    let response = post_decision(&base, &host, port, &token, body)?;
    decision_answer(&response, question)
}

pub(crate) struct ChatMessage {
    pub role: String,
    pub content: String,
}

const CHAT_PATH: &str = "/v1/chat/completions";
pub(crate) const MAX_CHAT_MESSAGE_CHARS: usize = 16_000;
pub(crate) const MAX_CHAT_TURNS: usize = 40;

pub(crate) fn ask_chat(messages: &[ChatMessage]) -> Result<String, DecisionError> {
    let body = chat_body(messages)?;
    let base = studio_base();
    let (host, port) = parse_studio_http(&base)?;
    let token = studio_token()?;
    if !token_is_safe(&token) {
        return Err(DecisionError::Step(String::from(
            "the Studio token cannot be sent as an HTTP header",
        )));
    }
    let response = post_studio(&base, &host, port, &token, "Unsloth chat", CHAT_PATH, &body)?;
    chat_reply(&response)
}

pub(super) fn chat_body(messages: &[ChatMessage]) -> Result<String, DecisionError> {
    if messages.is_empty() {
        return Err(DecisionError::Step(String::from(
            "the chat has no messages",
        )));
    }
    if messages.len() > MAX_CHAT_TURNS {
        return Err(DecisionError::Step(format!(
            "the chat is longer than {MAX_CHAT_TURNS} messages"
        )));
    }
    let mut turns = Vec::with_capacity(messages.len());
    for message in messages {
        if !matches!(message.role.as_str(), "user" | "assistant" | "system") {
            return Err(DecisionError::Step(String::from(
                "a chat message has an unknown role",
            )));
        }
        if message.content.trim().is_empty() {
            return Err(DecisionError::Step(String::from("a chat message is empty")));
        }
        if message.content.chars().count() > MAX_CHAT_MESSAGE_CHARS {
            return Err(DecisionError::Step(format!(
                "a chat message is longer than {MAX_CHAT_MESSAGE_CHARS} characters"
            )));
        }
        turns.push(serde_json::json!({
            "role": message.role,
            "content": message.content,
        }));
    }
    Ok(serde_json::json!({
        "model": "default",
        "messages": turns,
        "stream": false,
        "enable_tools": false,
    })
    .to_string())
}

pub(super) fn chat_reply(body: &str) -> Result<String, DecisionError> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| DecisionError::Step(String::from("Unsloth chat returned invalid JSON")))?;
    let message = value
        .pointer("/choices/0/message")
        .ok_or_else(|| DecisionError::Step(String::from("Unsloth chat returned no reply")))?;
    let content = match message.get("content") {
        Some(serde_json::Value::String(text)) => text.clone(),
        _ => String::new(),
    };
    let text = if content.trim().is_empty() {
        message
            .get("reasoning_content")
            .or_else(|| message.get("reasoning"))
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned()
    } else {
        content
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(DecisionError::Step(String::from(
            "Unsloth chat returned no reply",
        )));
    }
    Ok(text.to_owned())
}

pub(super) fn studio_base() -> String {
    std::env::var("UNSLOTH_STUDIO_URL")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8888".to_owned())
}

pub(super) fn parse_studio_http(url: &str) -> Result<(String, u16), DecisionError> {
    let rest = url
        .strip_prefix("http://")
        .ok_or(DecisionError::Step(String::from(
            "the Decision API URL must be http:// on loopback",
        )))?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(DecisionError::Step(String::from(
            "the Decision API URL has no host",
        )));
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, port) = rest
            .split_once(']')
            .ok_or(DecisionError::Step(String::from(
                "the Decision API URL has a bad IPv6 host",
            )))?;
        let port = match port {
            "" => 80,
            port => port
                .strip_prefix(':')
                .ok_or(DecisionError::Step(String::from(
                    "the Decision API URL has a bad port",
                )))?
                .parse()
                .map_err(|_| {
                    DecisionError::Step(String::from("the Decision API URL has a bad port"))
                })?,
        };
        (host.to_owned(), port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.is_empty() {
            return Err(DecisionError::Step(String::from(
                "the Decision API URL has no host",
            )));
        }
        (
            host.to_owned(),
            port.parse().map_err(|_| {
                DecisionError::Step(String::from("the Decision API URL has a bad port"))
            })?,
        )
    } else {
        (authority.to_owned(), 80)
    };
    if !is_loopback_host(&host) {
        return Err(DecisionError::Step(String::from(
            "Decision API credentials are only sent to a loopback Studio",
        )));
    }
    Ok((host, port))
}

pub(super) fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub(super) fn token_is_safe(token: &str) -> bool {
    !token.is_empty()
        && token.bytes().all(|byte| {
            byte.is_ascii() && !byte.is_ascii_whitespace() && byte != b'"' && byte != b'\\'
        })
}

pub(super) fn studio_token() -> Result<String, DecisionError> {
    if let Ok(key) = std::env::var("UNSLOTH_API_KEY") {
        let key = key.trim();
        if key == PLACEHOLDER_KEY {
            return Err(DecisionError::Step(String::from("UNSLOTH_API_KEY is the example placeholder. Unset it to use the local Studio login, or set a real key.")));
        }
        if !key.is_empty() {
            return Ok(key.to_owned());
        }
    }
    let script = find_on_path("unsloth")?;
    let python = interpreter(&script)?;
    let output = std::process::Command::new(python)
        .arg("-c")
        .arg(STUDIO_TOKEN_PROGRAM)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            DecisionError::Step(format!("could not run the Unsloth interpreter: {error}"))
        })?;
    if !output.status.success() {
        let stderr = clip(&redact(&String::from_utf8_lossy(&output.stderr)));
        return Err(DecisionError::Step(format!(
            "could not get a Studio token: {stderr}"
        )));
    }
    let text = String::from_utf8(output.stdout)
        .map_err(|_| DecisionError::Step(String::from("the Studio token was not utf-8")))?;
    let token = text
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned();
    if token.is_empty() {
        return Err(DecisionError::Step(String::from(
            "Studio did not return a token",
        )));
    }
    Ok(token)
}

pub(super) fn find_on_path(name: &str) -> Result<PathBuf, DecisionError> {
    let path =
        std::env::var_os("PATH").ok_or(DecisionError::Step(String::from("PATH is not set")))?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(DecisionError::Step(format!("{name} is not on PATH")))
}

pub(super) fn interpreter(script: &std::path::Path) -> Result<PathBuf, DecisionError> {
    let file = std::fs::File::open(script).map_err(|error| {
        DecisionError::Step(format!("could not read {}: {error}", script.display()))
    })?;
    let mut line = String::new();
    std::io::BufReader::new(file)
        .read_line(&mut line)
        .map_err(|error| {
            DecisionError::Step(format!("could not read {}: {error}", script.display()))
        })?;
    let rest = line
        .trim()
        .strip_prefix("#!")
        .ok_or_else(|| DecisionError::Step(format!("{} has no shebang", script.display())))?
        .trim();
    let mut parts = rest.split_whitespace();
    let program = parts
        .next()
        .ok_or_else(|| DecisionError::Step(format!("{} has an empty shebang", script.display())))?;
    if program.ends_with("/env") {
        let name = parts.next().ok_or(DecisionError::Step(String::from(
            "the unsloth shebang names env without an interpreter",
        )))?;
        return find_on_path(name);
    }
    Ok(PathBuf::from(program))
}

pub(super) fn post_decision(
    base: &str,
    host: &str,
    port: u16,
    token: &str,
    body: &str,
) -> Result<String, DecisionError> {
    post_studio(
        base,
        host,
        port,
        token,
        "Decision API",
        "/v1/systemone",
        body,
    )
}

fn post_studio(
    base: &str,
    host: &str,
    port: u16,
    token: &str,
    what: &str,
    path: &str,
    body: &str,
) -> Result<String, DecisionError> {
    if !path.starts_with('/') || path.contains([' ', '\r', '\n']) {
        return Err(DecisionError::Step(String::from("bad Studio path")));
    }
    let host_header = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    request.push_str(body);
    let mut stream = TcpStream::connect((host, port)).map_err(|error| {
        DecisionError::Step(format!(
            "could not reach the {what} at {}: {error}",
            redact(base)
        ))
    })?;
    stream.set_read_timeout(Some(DECISION_READ_TIMEOUT))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    stream.write_all(request.as_bytes())?;
    drop(request);
    let (status, response) =
        read_http_response(&mut stream).map_err(|error| relabel(error, what))?;
    if !(200..300).contains(&status) {
        return Err(DecisionError::Step(format!(
            "{what} HTTP {status}: {}",
            api_message(&response)
        )));
    }
    Ok(response)
}

fn relabel(error: DecisionError, what: &str) -> DecisionError {
    match error {
        DecisionError::Step(text) => DecisionError::Step(text.replace("Decision API", what)),
        other => other,
    }
}

pub(super) fn read_http_response(stream: &mut TcpStream) -> Result<(u16, String), DecisionError> {
    let mut buf = Vec::new();
    let header_end = loop {
        if let Some(end) = find_subsequence(&buf, b"\r\n\r\n") {
            break end;
        }
        if read_some(stream, &mut buf)? == 0 {
            return Err(DecisionError::Step(String::from(
                "Decision API closed before the response headers",
            )));
        }
    };
    let headers = std::str::from_utf8(&buf[..header_end])
        .map_err(|_| DecisionError::Step(String::from("Decision API headers are not utf-8")))?;
    let status = http_status(headers)?;
    let mut body = buf[header_end + 4..].to_vec();
    let chunked = header_value(headers, "transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let content_length =
        header_value(headers, "content-length").and_then(|value| value.parse().ok());
    if chunked {
        body = decode_chunked(body, |pending| read_some(stream, pending))?;
    } else if let Some(length) = content_length {
        if length > MAX_HTTP_RESPONSE {
            return Err(DecisionError::Step(String::from(
                "Decision API response is too large",
            )));
        }
        while body.len() < length {
            if read_some(stream, &mut body)? == 0 {
                return Err(DecisionError::Step(String::from(
                    "Decision API closed before the response body",
                )));
            }
        }
        body.truncate(length);
    } else {
        while read_some(stream, &mut body)? > 0 {}
    }
    String::from_utf8(body)
        .map(|text| (status, text))
        .map_err(|_| DecisionError::Step(String::from("Decision API body is not utf-8")))
}

pub(super) fn read_some(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<usize, DecisionError> {
    let mut tmp = [0; 8192];
    match stream.read(&mut tmp) {
        Ok(0) => Ok(0),
        Ok(read) => {
            if buf.len().saturating_add(read) > MAX_HTTP_RESPONSE {
                return Err(DecisionError::Step(String::from(
                    "Decision API response is too large",
                )));
            }
            buf.extend_from_slice(&tmp[..read]);
            Ok(read)
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::TimedOut
                || error.kind() == std::io::ErrorKind::WouldBlock =>
        {
            Err(DecisionError::Step(String::from(
                "Decision API timed out waiting for the model",
            )))
        }
        Err(error) => Err(DecisionError::Step(format!(
            "Decision API read failed: {error}"
        ))),
    }
}

pub(super) fn decode_chunked(
    mut pending: Vec<u8>,
    mut fill: impl FnMut(&mut Vec<u8>) -> Result<usize, DecisionError>,
) -> Result<Vec<u8>, DecisionError> {
    let mut out = Vec::new();
    loop {
        let line_end = loop {
            if let Some(index) = find_subsequence(&pending, b"\r\n") {
                break index;
            }
            if fill(&mut pending)? == 0 {
                return Err(DecisionError::Step(String::from(
                    "Decision API closed during a chunk",
                )));
            }
        };
        let line = std::str::from_utf8(&pending[..line_end])
            .map_err(|_| DecisionError::Step(String::from("bad chunk header")))?;
        let size_hex = line.split(';').next().unwrap_or("").trim();
        if size_hex.is_empty() {
            return Err(DecisionError::Step(String::from("bad chunk size")));
        }
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| DecisionError::Step(String::from("bad chunk size")))?;
        pending.drain(..line_end + 2);
        if size == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(size) > MAX_HTTP_RESPONSE {
            return Err(DecisionError::Step(String::from(
                "Decision API response is too large",
            )));
        }
        while pending.len() < size + 2 {
            if fill(&mut pending)? == 0 {
                return Err(DecisionError::Step(String::from(
                    "Decision API closed during a chunk",
                )));
            }
        }
        out.extend_from_slice(&pending[..size]);
        if &pending[size..size + 2] != b"\r\n" {
            return Err(DecisionError::Step(String::from("bad chunk trailer")));
        }
        pending.drain(..size + 2);
    }
}

pub(super) fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub(super) fn http_status(headers: &str) -> Result<u16, DecisionError> {
    let line = header_lines(headers).next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(DecisionError::Step(String::from(
            "Decision API returned a non-HTTP response",
        )));
    }
    parts
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| DecisionError::Step(String::from("Decision API status was not a number")))
}

pub(super) fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    header_lines(headers).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

pub(super) fn header_lines(headers: &str) -> impl Iterator<Item = &str> {
    headers.lines().map(|line| line.trim_end_matches('\r'))
}

#[cfg(test)]
pub(super) fn decision_reply(body: &str) -> Result<String, DecisionError> {
    decision_answer(body, "action")
}

pub(super) fn decision_answer(body: &str, question: &str) -> Result<String, DecisionError> {
    let value = parse_json(body).map_err(DecisionError::Step)?;
    let choice = value
        .get("answers")
        .and_then(|answers| answers.get(question))
        .and_then(|action| action.get("choice"))
        .ok_or(DecisionError::Step(format!(
            "Decision API response has no answers.{question}.choice"
        )))?;
    match choice {
        Json::Null => Ok("null".to_owned()),
        Json::String(text) => Ok(text.trim().to_owned()),
        _ => Err(DecisionError::Step(String::from(
            "Decision API choice was not a string",
        ))),
    }
}

pub(super) fn api_message(body: &str) -> String {
    if let Ok(value) = parse_json(body) {
        if let Some(message) = detail_message(&value) {
            return clip(&redact(&message));
        }
    }
    clip(&redact(body))
}

pub(super) fn detail_message(value: &Json) -> Option<String> {
    let detail = value.get("detail").or_else(|| value.get("error"))?;
    match detail {
        Json::String(text) => Some(text.clone()),
        Json::Object(_) => match detail.get("message")? {
            Json::String(text) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn clip(text: &str) -> String {
    text.chars().take(1000).collect()
}

pub(super) fn redact(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if text[index..].starts_with("sk-unsloth-") {
            out.push_str("sk-unsloth-***");
            index += "sk-unsloth-".len();
            while index < bytes.len()
                && !bytes[index].is_ascii_whitespace()
                && bytes[index] != b'"'
                && bytes[index] != b'\''
            {
                index += 1;
            }
            continue;
        }
        if let Some(length) = jwt_len(&text[index..]) {
            out.push_str("***");
            index += length;
            continue;
        }
        let ch = text[index..].chars().next().unwrap();
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

pub(super) fn jwt_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || !text.starts_with("eyJ") {
        return None;
    }
    let mut dots = 0;
    let mut index = 0;
    let mut segment = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' {
            segment += 1;
            index += 1;
            continue;
        }
        if byte == b'.' && dots < 2 && segment > 0 {
            dots += 1;
            segment = 0;
            index += 1;
            continue;
        }
        break;
    }
    (dots == 2 && segment > 0).then_some(index)
}

#[cfg(test)]
mod tests {
    use super::{chat_body, chat_reply, ChatMessage};

    fn user(content: &str) -> ChatMessage {
        ChatMessage {
            role: "user".to_owned(),
            content: content.to_owned(),
        }
    }

    #[test]
    fn chat_body_uses_the_loaded_model_and_disables_tools() {
        let body = chat_body(&[user("say \"hi\"\nnext")]).unwrap();
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["model"], "default");
        assert_eq!(value["stream"], false);
        assert_eq!(value["enable_tools"], false);
        assert_eq!(value["messages"][0]["role"], "user");
        assert_eq!(value["messages"][0]["content"], "say \"hi\"\nnext");
    }

    #[test]
    fn chat_reply_reads_the_assistant_text() {
        let text =
            chat_reply(r#"{"choices":[{"message":{"role":"assistant","content":" hello "}}]}"#)
                .unwrap();
        assert_eq!(text, "hello");
    }

    #[test]
    fn chat_reply_uses_reasoning_when_the_answer_is_empty() {
        let text = chat_reply(
            r#"{"choices":[{"message":{"content":"","reasoning_content":" thought "}}]}"#,
        )
        .unwrap();
        assert_eq!(text, "thought");
    }

    #[test]
    fn chat_reply_rejects_an_empty_choice() {
        assert!(chat_reply(r#"{"choices":[]}"#).is_err());
    }
}

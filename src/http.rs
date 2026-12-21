use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::binary;
use crate::json;
use crate::policy;
use crate::protocol::{fail, ActRequest, ProtocolError};

const MAX_BODY: usize = 8 * 1024 * 1024;

pub fn serve(listener: TcpListener) -> std::io::Result<()> {
    for stream in listener.incoming() {
        handle_connection(stream?)?;
    }
    Ok(())
}

pub fn serve_with<F>(listener: TcpListener, choose: F) -> std::io::Result<()>
where
    F: Fn(&ActRequest) -> Result<u16, String> + Send + Sync + 'static,
{
    let choose = Arc::new(choose);
    for stream in listener.incoming() {
        let stream = stream?;
        let choose = Arc::clone(&choose);
        thread::spawn(move || {
            if let Err(error) = handle_with(stream, choose.as_ref()) {
                tracing::warn!(%error, "connection failed");
            }
        });
    }
    Ok(())
}

pub fn handle_connection(stream: TcpStream) -> std::io::Result<()> {
    handle_with(stream, &policy::choose)
}

fn handle_with(
    mut stream: TcpStream,
    choose: &dyn Fn(&ActRequest) -> Result<u16, String>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            tracing::warn!(error = %error.0, "rejected turn");
            return write_response(
                &mut stream,
                400,
                "application/json",
                json::encode_response_error(&error.0),
            );
        }
    };
    if request.method != "POST" {
        tracing::warn!(method = %request.method, path = %request.path, "not found");
        return write_response(
            &mut stream,
            404,
            "application/json",
            json::encode_response_error("not found"),
        );
    }
    match request.path.as_str() {
        "/v1/messages" => return handle_message(&mut stream, &request.body),
        "/v1/act" => {}
        _ => {
            tracing::warn!(method = %request.method, path = %request.path, "not found");
            return write_response(
                &mut stream,
                404,
                "application/json",
                json::encode_response_error("not found"),
            );
        }
    }
    let binary_body = is_binary(&request.content_type, &request.body);
    let decoded = if binary_body {
        binary::decode_request(&request.body)
    } else {
        json::decode_request(&request.body)
    };
    let response = match decoded {
        Ok(act) => match choose(&act).map_err(fail) {
            Ok(index) => {
                if binary_body {
                    (
                        200,
                        "application/octet-stream",
                        binary::encode_response(index),
                    )
                } else {
                    (200, "application/json", json::encode_response(index))
                }
            }
            Err(error) => {
                tracing::warn!(error = %error.0, "rejected turn");
                (
                    400,
                    "application/json",
                    json::encode_response_error(&error.0),
                )
            }
        },
        Err(error) => {
            tracing::warn!(error = %error.0, "rejected turn");
            (
                400,
                "application/json",
                json::encode_response_error(&error.0),
            )
        }
    };
    write_response(&mut stream, response.0, response.1, response.2)
}

fn handle_message(stream: &mut TcpStream, body: &[u8]) -> std::io::Result<()> {
    match json::decode_message(body) {
        Ok(text) => {
            tracing::info!(%text, "message");
            write_response(stream, 204, "application/json", Vec::new())
        }
        Err(error) => {
            tracing::warn!(error = %error.0, "rejected message");
            write_response(
                stream,
                400,
                "application/json",
                json::encode_response_error(&error.0),
            )
        }
    }
}

fn is_binary(content_type: &str, body: &[u8]) -> bool {
    if content_type.contains("application/octet-stream") {
        return true;
    }
    if content_type.contains("application/json") {
        return false;
    }
    body.first() != Some(&b'{')
}

struct Incoming {
    method: String,
    path: String,
    content_type: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Result<Incoming, ProtocolError> {
    let mut header = Vec::new();
    let mut byte = [0; 1];
    loop {
        if header.len() > 64 * 1024 {
            return Err(fail("headers are too large"));
        }
        let read = stream
            .read(&mut byte)
            .map_err(|error| fail(error.to_string()))?;
        if read == 0 {
            return Err(fail("truncated headers"));
        }
        header.push(byte[0]);
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8(header).map_err(|_| fail("headers are not utf-8"))?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut content_length = None;
    let mut content_type = String::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse::<usize>().ok();
        } else if name.eq_ignore_ascii_case("content-type") {
            content_type = value.trim().to_owned();
        }
    }
    let length = content_length.ok_or_else(|| fail("missing content-length"))?;
    if length > MAX_BODY {
        return Err(fail("body is too large"));
    }
    let mut body = vec![0; length];
    stream
        .read_exact(&mut body)
        .map_err(|_| fail("truncated body"))?;
    Ok(Incoming {
        method,
        path,
        content_type,
        body,
    })
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: Vec<u8>,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&body)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn post_json_returns_the_chosen_command() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            handle_connection(stream).unwrap();
        });

        let body = br#"{"version":9,"phase":"world","player_id":1,"turn":1,"gold":0,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"battle_units":[],"commands":[{"index":0,"name":"end_turn"}]}"#;
        let mut stream = TcpStream::connect(address).unwrap();
        let request = format!(
            "POST /v1/act HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let text = String::from_utf8(response).unwrap();
        assert!(text.contains("200 OK"), "{text}");
        assert!(text.contains(r#""command":0"#), "{text}");
    }

    #[test]
    fn post_message_is_accepted() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            handle_connection(stream).unwrap();
        });

        let body = br#"{"text":"WorldTurnEndedEvent { PlayerId = 1 }"}"#;
        let mut stream = TcpStream::connect(address).unwrap();
        let request = format!(
            "POST /v1/messages HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let text = String::from_utf8(response).unwrap();
        assert!(text.contains("204 No Content"), "{text}");
    }
}

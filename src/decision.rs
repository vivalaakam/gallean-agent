use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use gallean_agent::protocol::Command;

use crate::client::{self, AgentIdentity, GameSession};
use crate::tui::{
    decision_action_prompt, decision_kind_prompt, DECISION_INSTRUCTIONS, KIND_INSTRUCTIONS,
};

const MAX_CHOICES: usize = 255;
const MAX_STATE_CHARS: usize = 200_000;
const MAX_QUESTION_CHARS: usize = 20_000;
const MAX_HTTP_RESPONSE: usize = 2 * 1024 * 1024;
/// The first Decision API call loads the model and can take several minutes.
const DECISION_READ_TIMEOUT: Duration = Duration::from_secs(600);
const PLACEHOLDER_KEY: &str = "sk-unsloth-YOUR_KEY";
const STUDIO_TOKEN_PROGRAM: &str = "\
from unsloth_cli._inference import _studio_token
import sys
token = _studio_token()
if not token:
    sys.exit(1)
sys.stdout.write(token)
";

pub fn run(
    identity: AgentIdentity,
    model: &str,
    pairing_notice: impl Fn(&str),
) -> Result<(), Box<dyn std::error::Error>> {
    let pairing_notice = &pairing_notice as &dyn Fn(&str);
    let mut session = GameSession::new(identity, pairing_notice);
    let memory = gallean_agent::memory::SessionMemory::open_default()?;
    let mut skipped = None;
    let mut hold: Option<(gallean_agent::protocol::ActRequest, Instant)> = None;
    loop {
        let result = session.request("observe", &client::observe_arguments(true, skipped));
        let ready = match result {
            Ok(result) => result,
            Err(error) => {
                tracing::debug!(%error, "waiting for the game server");
                thread::sleep(Duration::from_millis(350));
                continue;
            }
        };
        if ready.status != "ready" {
            thread::sleep(Duration::from_millis(350));
            continue;
        }
        let Some(nonce) = ready.nonce else {
            thread::sleep(Duration::from_millis(350));
            continue;
        };
        let Some(snapshot) = ready.snapshot else {
            thread::sleep(Duration::from_millis(350));
            continue;
        };
        if skipped == Some(nonce)
            || hold
                .as_ref()
                .is_some_and(|(previous, until)| previous == &snapshot && Instant::now() < *until)
        {
            thread::sleep(Duration::from_millis(350));
            continue;
        }
        hold = None;

        let play_id = ready.play_id.clone();
        let history = match play_id.as_deref() {
            Some(id) => memory.recent(id, 40).unwrap_or_else(|error| {
                tracing::warn!(%error, "could not read the session memory");
                Vec::new()
            }),
            None => Vec::new(),
        };
        let details = session
            .request("inspect", "{}")
            .ok()
            .filter(|result| result.status == "ready")
            .map(|result| result.inspected)
            .unwrap_or_default();
        let Some((index, inputs)) = choose_command(model, &snapshot, &details, &history)? else {
            skipped = Some(nonce);
            continue;
        };
        let action = snapshot
            .commands
            .get(usize::from(index))
            .map(|command| command.to_string())
            .unwrap_or_default();
        tracing::info!(index, %action, "decision");
        let arguments = format!(r#"{{"nonce":"{nonce}","command":{index}}}"#);
        if let Err(error) = session.request("act", &arguments) {
            tracing::warn!(%error, "command rejected");
        } else {
            if let Some(id) = play_id.as_deref() {
                let action_line = format!(
                    "{index}. {}",
                    crate::tui::command_line(
                        snapshot.commands.get(usize::from(index)).unwrap(),
                        &snapshot
                    )
                );
                if let Err(error) = memory.record(id, snapshot.turn, &inputs, &action_line) {
                    tracing::warn!(%error, "could not store the decision");
                }
            }
            hold = Some((snapshot, Instant::now() + Duration::from_secs(2)));
        }
    }
}

fn approve_on_console(prompt: &str) -> Result<bool, Box<dyn std::error::Error>> {
    let mut stdout = io::stdout();
    writeln!(stdout, "\n{prompt}")?;
    if !io::stdin().is_terminal() {
        writeln!(
            stdout,
            "Decision prompt skipped because stdin is not a terminal."
        )?;
        stdout.flush()?;
        return Ok(false);
    }
    write!(stdout, "\nSend this prompt to the model? [y/N] ")?;
    stdout.flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        writeln!(stdout)?;
        return Ok(false);
    }
    Ok(approved(&line))
}

pub(crate) fn approved(answer: &str) -> bool {
    matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "д" | "да"
    )
}

fn screen_state(prompt: &str) -> &str {
    let marker = ["\nActions:", "\nKinds:"]
        .into_iter()
        .filter_map(|marker| prompt.rfind(marker))
        .max();
    match marker {
        Some(index) => prompt[..index].trim_end_matches(['\n', '\r']),
        None => prompt,
    }
}

pub(crate) struct ActionGroup {
    pub id: &'static str,
    pub blurb: &'static str,
    pub indexes: Vec<u16>,
    pub lines: Vec<String>,
}

pub(crate) fn group_actions(request: &gallean_agent::protocol::ActRequest) -> Vec<ActionGroup> {
    let mut groups: Vec<ActionGroup> = Vec::new();
    for (index, command) in request.commands.iter().enumerate() {
        let Ok(index) = u16::try_from(index) else {
            break;
        };
        let (id, blurb) = kind_of(command);
        let line = crate::tui::command_line(command, request);
        if let Some(group) = groups.iter_mut().find(|group| group.id == id) {
            group.indexes.push(index);
            group.lines.push(line);
        } else {
            groups.push(ActionGroup {
                id,
                blurb,
                indexes: vec![index],
                lines: vec![line],
            });
        }
    }
    groups
}

fn kind_of(command: &Command) -> (&'static str, &'static str) {
    match command {
        Command::MoveStack { .. } => ("move", "Move a stack onto a visible tile."),
        Command::ExitStack { .. } => ("exit", "Leave the current stack screen."),
        Command::HealUnit { .. } => ("heal", "Heal a unit."),
        Command::ResurrectUnit { .. } => ("resurrect", "Resurrect a unit."),
        Command::Build { .. } => ("build", "Build in a city."),
        Command::AttackStack { .. }
        | Command::AttackRuin { .. }
        | Command::AttackUnit { .. }
        | Command::AttackTile { .. } => {
            ("attack", "Attack a visible enemy, ruin, or battle target.")
        }
        Command::LearnLeaderUpgrade { .. }
        | Command::PostponeLeaderUpgrade { .. }
        | Command::OpenLeaderUpgrade { .. } => ("leader", "Choose a leader upgrade."),
        Command::ContinueHotseatTurn => ("hotseat", "Continue the hotseat turn."),
        Command::PickUpBag { .. } => ("bag", "Pick up a bag."),
        Command::VisitSite { .. } => ("visit", "Visit a site."),
        Command::ResearchSpell { .. } => ("research", "Research a spell."),
        Command::CastSpell { .. } => ("cast", "Cast a spell."),
        Command::HireUnit { .. } => ("hire", "Hire a unit into a city."),
        Command::HireMercenary { .. } => ("mercenary", "Hire a mercenary into a stack."),
        Command::HireLeader { .. } => ("hire-leader", "Hire a leader at a city entrance."),
        Command::PlaceUnit { .. } | Command::TransferUnit { .. } => {
            ("arrange", "Place or transfer a unit.")
        }
        Command::UpgradeCity { .. } => ("city", "Upgrade a city."),
        Command::PlantRod { .. } | Command::RemoveRod { .. } => ("rod", "Plant or remove a rod."),
        Command::Defend { .. } => ("defend", "Defend with the current unit."),
        Command::Wait { .. } => ("wait", "Wait with the current unit."),
        Command::Skip { .. } => ("skip", "Skip the current unit."),
        Command::Retreat { .. } => ("retreat", "Retreat the current unit."),
        Command::Confirm => ("confirm", "Confirm the dialog, reward, or battle result."),
        Command::EndTurn => ("end", "End the turn."),
        Command::QuickSave => ("quicksave", "Quicksave the game."),
        Command::QuickLoad => ("quickload", "Quickload the game."),
    }
}

fn kind_description(group: &ActionGroup) -> String {
    let count = group.indexes.len();
    let noun = if count == 1 {
        "legal action"
    } else {
        "legal actions"
    };
    format!("{} {count} {noun}.", group.blurb)
}

fn action_facts(commands: &[Command], indexes: &[u16]) -> Vec<String> {
    let mut facts = Vec::new();
    for index in indexes {
        let Some(command) = commands.get(usize::from(*index)) else {
            continue;
        };
        let Some(fact) = command_fact(command) else {
            continue;
        };
        if !facts.contains(&fact) {
            facts.push(fact);
        }
    }
    facts
}

fn command_fact(command: &Command) -> Option<String> {
    match command {
        Command::CastSpell {
            title,
            description,
            cost,
            ..
        }
        | Command::ResearchSpell {
            title,
            description,
            cost,
            ..
        } if !description.is_empty() => Some(format!("{title}: {description} Cost {cost}.")),
        _ => None,
    }
}

fn choose_command(
    model: &str,
    snapshot: &gallean_agent::protocol::ActRequest,
    details: &[gallean_agent::json::Inspected],
    history: &[gallean_agent::memory::TurnNote],
) -> Result<Option<(u16, String)>, Box<dyn std::error::Error>> {
    let groups = group_actions(snapshot);
    if groups.is_empty() {
        tracing::warn!("no legal actions to choose");
        return Ok(None);
    }
    let mut inputs = String::new();
    let chosen = if groups.len() == 1 {
        0
    } else {
        let options: Vec<(String, String)> = groups
            .iter()
            .map(|group| (group.id.to_owned(), kind_description(group)))
            .collect();
        let prompt = decision_kind_prompt(snapshot, history, &options);
        let state = screen_state(&prompt);
        let body = match choice_body(model, state, "kind", KIND_INSTRUCTIONS, &options) {
            Ok(body) => body,
            Err(error) => {
                tracing::warn!(%error, "decision model failed");
                return Ok(None);
            }
        };
        if !approve_on_console(&prompt)? {
            return Ok(None);
        }
        inputs = prompt;
        match ask_decision(&body, "kind") {
            Ok(reply) => match groups.iter().position(|group| group.id == reply.trim()) {
                Some(index) => index,
                None => {
                    tracing::warn!(%reply, "the model did not choose an action kind");
                    return Ok(None);
                }
            },
            Err(error) => {
                let error = redact(&error.to_string());
                tracing::warn!(%error, "decision model failed");
                return Ok(None);
            }
        }
    };
    let group = &groups[chosen];
    let actions: Vec<(u16, String)> = group
        .indexes
        .iter()
        .zip(group.lines.iter())
        .map(|(index, line)| (*index, line.clone()))
        .collect();
    let facts = action_facts(&snapshot.commands, &group.indexes);
    let prompt = decision_action_prompt(
        snapshot,
        details,
        history,
        group.id,
        group.blurb,
        &actions,
        &facts,
    );
    let options: Vec<(String, String)> = actions
        .iter()
        .map(|(index, line)| (index.to_string(), line.clone()))
        .collect();
    let body = match choice_body(
        model,
        screen_state(&prompt),
        "action",
        DECISION_INSTRUCTIONS,
        &options,
    ) {
        Ok(body) => body,
        Err(error) => {
            tracing::warn!(%error, "decision model failed");
            return Ok(None);
        }
    };
    if !approve_on_console(&prompt)? {
        return Ok(None);
    }
    if !inputs.is_empty() {
        inputs.push_str("\n\n");
    }
    inputs.push_str(&prompt);
    match ask_decision(&body, "action") {
        Ok(reply) => {
            let count = snapshot.commands.len();
            match parse_choice(&reply, count).filter(|index| group.indexes.contains(index)) {
                Some(index) => Ok(Some((index, inputs))),
                None => {
                    tracing::warn!(%reply, "the model did not choose an action number");
                    Ok(None)
                }
            }
        }
        Err(error) => {
            let error = redact(&error.to_string());
            tracing::warn!(%error, "decision model failed");
            Ok(None)
        }
    }
}

fn catalog_model(model: &str) -> &str {
    match model.trim() {
        "jaredpalmer/kev-9b" => "kev-9b",
        "jaredpalmer/kev-4b" => "kev-4b",
        "jaredpalmer/kev-0.8b" => "kev-0.8b",
        other => other,
    }
}

fn decision_body(model: &str, state: &str, actions: &[String]) -> Result<String, String> {
    let options: Vec<(String, String)> = actions
        .iter()
        .enumerate()
        .map(|(index, action)| (index.to_string(), action.clone()))
        .collect();
    choice_body(model, state, "action", DECISION_INSTRUCTIONS, &options)
}

fn choice_body(
    model: &str,
    state: &str,
    question: &str,
    instructions: &str,
    options: &[(String, String)],
) -> Result<String, String> {
    if options.is_empty() {
        return Err("no legal actions to choose".into());
    }
    if options.len() > MAX_CHOICES {
        return Err(format!(
            "too many legal actions for one decision ({}; the Decision API allows {MAX_CHOICES})",
            options.len()
        ));
    }
    if state.chars().count() > MAX_STATE_CHARS {
        return Err(format!(
            "the decision state is longer than {MAX_STATE_CHARS} characters"
        ));
    }
    let measured = python_question(instructions, options);
    if question.chars().count() + measured.chars().count() > MAX_QUESTION_CHARS {
        return Err(format!(
            "the decision question is longer than {MAX_QUESTION_CHARS} characters"
        ));
    }
    let mut body = String::new();
    body.push_str("{\"state\":");
    push_json_string(&mut body, state);
    body.push_str(",\"model\":");
    push_json_string(&mut body, catalog_model(model));
    body.push_str(",\"questions\":{");
    push_json_string(&mut body, question);
    body.push(':');
    write_question(&mut body, instructions, options);
    body.push('}');
    body.push('}');
    Ok(body)
}

/// Spaced the way Python `json.dumps` sizes a choice question (`ensure_ascii=False`).
fn python_question(instructions: &str, options: &[(String, String)]) -> String {
    let mut out = String::from("{\"type\": \"choice\", \"instructions\": ");
    push_json_string(&mut out, instructions);
    out.push_str(", \"criteria\": {");
    for (index, (key, description)) in options.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        push_json_string(&mut out, key);
        out.push_str(": ");
        push_json_string(&mut out, description);
    }
    out.push_str("}}");
    out
}

fn write_question(out: &mut String, instructions: &str, options: &[(String, String)]) {
    out.push_str("{\"type\":\"choice\",\"instructions\":");
    push_json_string(out, instructions);
    out.push_str(",\"criteria\":{");
    for (index, (key, description)) in options.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        push_json_string(out, key);
        out.push(':');
        push_json_string(out, description);
    }
    out.push_str("}}");
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{code:04x}", code = ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

fn ask_decision(body: &str, question: &str) -> Result<String, Box<dyn std::error::Error>> {
    let base = studio_base();
    let (host, port) = parse_studio_http(&base)?;
    let token = studio_token()?;
    if !token_is_safe(&token) {
        return Err("the Studio token cannot be sent as an HTTP header".into());
    }
    let response = post_decision(&base, &host, port, &token, body)?;
    decision_answer(&response, question).map_err(Into::into)
}

fn studio_base() -> String {
    std::env::var("UNSLOTH_STUDIO_URL")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8888".to_owned())
}

fn parse_studio_http(url: &str) -> Result<(String, u16), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or("the Decision API URL must be http:// on loopback")?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err("the Decision API URL has no host".into());
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, port) = rest
            .split_once(']')
            .ok_or("the Decision API URL has a bad IPv6 host")?;
        let port = match port {
            "" => 80,
            port => port
                .strip_prefix(':')
                .ok_or("the Decision API URL has a bad port")?
                .parse()
                .map_err(|_| "the Decision API URL has a bad port")?,
        };
        (host.to_owned(), port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.is_empty() {
            return Err("the Decision API URL has no host".into());
        }
        (
            host.to_owned(),
            port.parse()
                .map_err(|_| "the Decision API URL has a bad port")?,
        )
    } else {
        (authority.to_owned(), 80)
    };
    if !is_loopback_host(&host) {
        return Err("Decision API credentials are only sent to a loopback Studio".into());
    }
    Ok((host, port))
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn token_is_safe(token: &str) -> bool {
    !token.is_empty()
        && token.bytes().all(|byte| {
            byte.is_ascii() && !byte.is_ascii_whitespace() && byte != b'"' && byte != b'\\'
        })
}

fn studio_token() -> Result<String, Box<dyn std::error::Error>> {
    if let Ok(key) = std::env::var("UNSLOTH_API_KEY") {
        let key = key.trim();
        if key == PLACEHOLDER_KEY {
            return Err("UNSLOTH_API_KEY is the example placeholder. Unset it to use the local Studio login, or set a real key.".into());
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
        .map_err(|error| format!("could not run the Unsloth interpreter: {error}"))?;
    if !output.status.success() {
        let stderr = clip(&redact(&String::from_utf8_lossy(&output.stderr)));
        return Err(format!("could not get a Studio token: {stderr}").into());
    }
    let text = String::from_utf8(output.stdout).map_err(|_| "the Studio token was not utf-8")?;
    let token = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .next_back()
        .unwrap_or("")
        .to_owned();
    if token.is_empty() {
        return Err("Studio did not return a token".into());
    }
    Ok(token)
}

fn find_on_path(name: &str) -> Result<PathBuf, String> {
    let path = std::env::var_os("PATH").ok_or_else(|| "PATH is not set".to_owned())?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!("{name} is not on PATH"))
}

fn interpreter(script: &std::path::Path) -> Result<PathBuf, String> {
    let file = std::fs::File::open(script)
        .map_err(|error| format!("could not read {}: {error}", script.display()))?;
    let mut line = String::new();
    std::io::BufReader::new(file)
        .read_line(&mut line)
        .map_err(|error| format!("could not read {}: {error}", script.display()))?;
    let rest = line
        .trim()
        .strip_prefix("#!")
        .ok_or_else(|| format!("{} has no shebang", script.display()))?
        .trim();
    let mut parts = rest.split_whitespace();
    let program = parts
        .next()
        .ok_or_else(|| format!("{} has an empty shebang", script.display()))?;
    if program.ends_with("/env") {
        let name = parts
            .next()
            .ok_or_else(|| "the unsloth shebang names env without an interpreter".to_owned())?;
        return find_on_path(name);
    }
    Ok(PathBuf::from(program))
}

fn post_decision(
    base: &str,
    host: &str,
    port: u16,
    token: &str,
    body: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let host_header = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut request = format!(
        "POST /v1/systemone HTTP/1.1\r\nHost: {host_header}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    request.push_str(body);
    let mut stream = TcpStream::connect((host, port)).map_err(|error| {
        format!(
            "could not reach the Decision API at {}: {error}",
            redact(base)
        )
    })?;
    stream.set_read_timeout(Some(DECISION_READ_TIMEOUT))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    stream.write_all(request.as_bytes())?;
    drop(request);
    let (status, response) = read_http_response(&mut stream)?;
    if !(200..300).contains(&status) {
        return Err(format!("Decision API HTTP {status}: {}", api_message(&response)).into());
    }
    Ok(response)
}

fn read_http_response(stream: &mut TcpStream) -> Result<(u16, String), String> {
    let mut buf = Vec::new();
    let header_end = loop {
        if let Some(end) = find_subsequence(&buf, b"\r\n\r\n") {
            break end;
        }
        if read_some(stream, &mut buf)? == 0 {
            return Err("Decision API closed before the response headers".into());
        }
    };
    let headers = std::str::from_utf8(&buf[..header_end])
        .map_err(|_| "Decision API headers are not utf-8".to_owned())?;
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
            return Err("Decision API response is too large".into());
        }
        while body.len() < length {
            if read_some(stream, &mut body)? == 0 {
                return Err("Decision API closed before the response body".into());
            }
        }
        body.truncate(length);
    } else {
        while read_some(stream, &mut body)? > 0 {}
    }
    String::from_utf8(body)
        .map(|text| (status, text))
        .map_err(|_| "Decision API body is not utf-8".into())
}

fn read_some(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<usize, String> {
    let mut tmp = [0; 8192];
    match stream.read(&mut tmp) {
        Ok(0) => Ok(0),
        Ok(read) => {
            if buf.len().saturating_add(read) > MAX_HTTP_RESPONSE {
                return Err("Decision API response is too large".into());
            }
            buf.extend_from_slice(&tmp[..read]);
            Ok(read)
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::TimedOut
                || error.kind() == std::io::ErrorKind::WouldBlock =>
        {
            Err("Decision API timed out waiting for the model".into())
        }
        Err(error) => Err(format!("Decision API read failed: {error}")),
    }
}

fn decode_chunked(
    mut pending: Vec<u8>,
    mut fill: impl FnMut(&mut Vec<u8>) -> Result<usize, String>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end = loop {
            if let Some(index) = find_subsequence(&pending, b"\r\n") {
                break index;
            }
            if fill(&mut pending)? == 0 {
                return Err("Decision API closed during a chunk".into());
            }
        };
        let line = std::str::from_utf8(&pending[..line_end]).map_err(|_| "bad chunk header")?;
        let size_hex = line.split(';').next().unwrap_or("").trim();
        if size_hex.is_empty() {
            return Err("bad chunk size".into());
        }
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| "bad chunk size")?;
        pending.drain(..line_end + 2);
        if size == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(size) > MAX_HTTP_RESPONSE {
            return Err("Decision API response is too large".into());
        }
        while pending.len() < size + 2 {
            if fill(&mut pending)? == 0 {
                return Err("Decision API closed during a chunk".into());
            }
        }
        out.extend_from_slice(&pending[..size]);
        if &pending[size..size + 2] != b"\r\n" {
            return Err("bad chunk trailer".into());
        }
        pending.drain(..size + 2);
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn http_status(headers: &str) -> Result<u16, String> {
    let line = header_lines(headers).next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err("Decision API returned a non-HTTP response".into());
    }
    parts
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| "Decision API status was not a number".into())
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    header_lines(headers).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn header_lines(headers: &str) -> impl Iterator<Item = &str> {
    headers.lines().map(|line| line.trim_end_matches('\r'))
}

fn decision_reply(body: &str) -> Result<String, String> {
    decision_answer(body, "action")
}

fn decision_answer(body: &str, question: &str) -> Result<String, String> {
    let value = parse_json(body)?;
    let choice = value
        .get("answers")
        .and_then(|answers| answers.get(question))
        .and_then(|action| action.get("choice"))
        .ok_or(format!(
            "Decision API response has no answers.{question}.choice"
        ))?;
    match choice {
        Json::Null => Ok("null".to_owned()),
        Json::String(text) => Ok(text.trim().to_owned()),
        _ => Err("Decision API choice was not a string".into()),
    }
}

fn api_message(body: &str) -> String {
    if let Ok(value) = parse_json(body) {
        if let Some(message) = detail_message(&value) {
            return clip(&redact(&message));
        }
    }
    clip(&redact(body))
}

fn detail_message(value: &Json) -> Option<String> {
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

fn clip(text: &str) -> String {
    text.chars().take(1000).collect()
}

fn redact(text: &str) -> String {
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

fn jwt_len(text: &str) -> Option<usize> {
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

enum Json {
    Null,
    Bool,
    Number,
    String(String),
    Array,
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, name: &str) -> Option<&Json> {
        let Json::Object(fields) = self else {
            return None;
        };
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }
}

fn parse_json(text: &str) -> Result<Json, String> {
    let mut parser = Parser { text, at: 0 };
    let value = parser.value(0)?;
    parser.skip();
    if parser.at != parser.text.len() {
        return Err("trailing json".into());
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 32 {
            return Err("Decision API JSON is too deep".into());
        }
        self.skip();
        match self.peek() {
            Some('n') => self.literal("null", Json::Null),
            Some('t') => self.literal("true", Json::Bool),
            Some('f') => self.literal("false", Json::Bool),
            Some('"') => Ok(Json::String(self.string()?)),
            Some('[') => self.array(depth),
            Some('{') => self.object(depth),
            Some('-' | '0'..='9') => {
                self.number()?;
                Ok(Json::Number)
            }
            _ => Err("invalid json".into()),
        }
    }

    fn literal(&mut self, text: &str, value: Json) -> Result<Json, String> {
        if self.text[self.at..].starts_with(text) {
            self.at += text.len();
            Ok(value)
        } else {
            Err("invalid json".into())
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, String> {
        self.bump();
        self.skip();
        if self.peek() == Some(']') {
            self.bump();
            return Ok(Json::Array);
        }
        loop {
            let _ = self.value(depth + 1)?;
            self.skip();
            match self.peek() {
                Some(',') => self.bump(),
                Some(']') => {
                    self.bump();
                    return Ok(Json::Array);
                }
                _ => return Err("invalid json".into()),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, String> {
        self.bump();
        let mut fields = Vec::new();
        self.skip();
        if self.peek() == Some('}') {
            self.bump();
            return Ok(Json::Object(fields));
        }
        loop {
            self.skip();
            if self.peek() != Some('"') {
                return Err("invalid json".into());
            }
            let key = self.string()?;
            self.skip();
            if self.peek() != Some(':') {
                return Err("invalid json".into());
            }
            self.bump();
            fields.push((key, self.value(depth + 1)?));
            self.skip();
            match self.peek() {
                Some(',') => self.bump(),
                Some('}') => {
                    self.bump();
                    return Ok(Json::Object(fields));
                }
                _ => return Err("invalid json".into()),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.bump();
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            self.bump();
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let escaped = self.peek().ok_or("truncated json")?;
                    self.bump();
                    match escaped {
                        '"' | '\\' | '/' => out.push(escaped),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => out.push(self.unicode_escape()?),
                        _ => return Err("bad escape".into()),
                    }
                }
                other => out.push(other),
            }
        }
        Err("truncated json".into())
    }

    fn unicode_escape(&mut self) -> Result<char, String> {
        let high = self.hex_quad()?;
        let code = if (0xd800..=0xdbff).contains(&high) {
            if !self.text[self.at..].starts_with("\\u") {
                return Err("missing low surrogate".into());
            }
            self.at += 2;
            let low = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err("invalid low surrogate".into());
            }
            0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
        } else {
            high
        };
        char::from_u32(code).ok_or_else(|| "bad unicode escape".into())
    }

    fn hex_quad(&mut self) -> Result<u32, String> {
        let digits = self
            .text
            .get(self.at..self.at + 4)
            .ok_or("truncated unicode escape")?;
        let code = u32::from_str_radix(digits, 16).map_err(|_| "bad unicode escape")?;
        self.at += 4;
        Ok(code)
    }

    fn number(&mut self) -> Result<(), String> {
        if self.peek() == Some('-') {
            self.bump();
        }
        let start = self.at;
        while matches!(self.peek(), Some('0'..='9')) {
            self.bump();
        }
        if self.at == start {
            return Err("bad number".into());
        }
        if self.peek() == Some('.') {
            self.bump();
            let fraction = self.at;
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
            if self.at == fraction {
                return Err("bad number".into());
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            let exponent = self.at;
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
            if self.at == exponent {
                return Err("bad number".into());
            }
        }
        Ok(())
    }

    fn skip(&mut self) {
        while matches!(self.peek(), Some(' ' | '\n' | '\r' | '\t')) {
            self.bump();
        }
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn bump(&mut self) {
        if let Some(ch) = self.peek() {
            self.at += ch.len_utf8();
        }
    }
}

pub(crate) fn parse_choice(text: &str, count: usize) -> Option<u16> {
    if count == 0 {
        return None;
    }
    for line in text.lines().rev() {
        let line = line.trim().trim_end_matches('.');
        if let Ok(index) = line.parse::<usize>() {
            if index < count {
                return u16::try_from(index).ok();
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_last_bare_action_number() {
        assert_eq!(parse_choice("thinking\n2\n", 4), Some(2));
        assert_eq!(parse_choice("12.\n", 20), Some(12));
        assert_eq!(parse_choice("9\n", 4), None);
        assert_eq!(parse_choice("no choice\n", 3), None);
    }

    #[test]
    fn approval_accepts_yes_in_either_language() {
        assert!(approved("y"));
        assert!(approved("Yes"));
        assert!(approved(" да "));
        assert!(!approved("n"));
        assert!(!approved(""));
    }

    #[test]
    fn decision_body_is_an_ordered_choice_for_the_catalog_model() {
        let actions: Vec<String> = (0..11).map(|index| format!("move {index}")).collect();
        let body = decision_body("jaredpalmer/kev-9b", "gold 3", &actions).unwrap();
        let json = parse_json(&body).unwrap();
        assert_eq!(json.get("model").and_then(Json::as_str), Some("kev-9b"));
        assert!(!body.contains("jaredpalmer"), "{body}");
        assert_eq!(json.get("state").and_then(Json::as_str), Some("gold 3"));
        let criteria = json
            .get("questions")
            .and_then(|questions| questions.get("action"))
            .and_then(|action| action.get("criteria"))
            .unwrap();
        let Json::Object(fields) = criteria else {
            panic!("criteria must stay an object");
        };
        let keys: Vec<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
        let expected: Vec<String> = (0..11).map(|index| index.to_string()).collect();
        assert_eq!(
            keys,
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert_eq!(
            json.get("questions")
                .and_then(|questions| questions.get("action"))
                .and_then(|action| action.get("instructions"))
                .and_then(Json::as_str),
            Some(crate::tui::DECISION_INSTRUCTIONS)
        );
        assert!(body.contains("\"10\":\"move 10\""));
        let two = body.find("\"2\":\"move 2\"").unwrap();
        let ten = body.find("\"10\":\"move 10\"").unwrap();
        assert!(two < ten, "{body}");

        assert_eq!(
            parse_json(&decision_body("default", "gold", &["end turn".into()]).unwrap())
                .unwrap()
                .get("model")
                .and_then(Json::as_str),
            Some("default")
        );
        assert_eq!(
            parse_json(&decision_body("kev-9b", "gold", &["end turn".into()]).unwrap())
                .unwrap()
                .get("model")
                .and_then(Json::as_str),
            Some("kev-9b")
        );
        assert_eq!(
            parse_json(&decision_body("jaredpalmer/kev-4b", "gold", &["end turn".into()]).unwrap())
                .unwrap()
                .get("model")
                .and_then(Json::as_str),
            Some("kev-4b")
        );
        assert_eq!(
            parse_json(
                &decision_body("jaredpalmer/kev-0.8b", "gold", &["end turn".into()]).unwrap()
            )
            .unwrap()
            .get("model")
            .and_then(Json::as_str),
            Some("kev-0.8b")
        );
        assert_eq!(
            parse_json(&decision_body("custom/model", "герой", &["конец хода".into()]).unwrap())
                .unwrap()
                .get("state")
                .and_then(Json::as_str),
            Some("герой")
        );
    }

    #[test]
    fn decision_body_refuses_an_empty_or_oversized_choice() {
        assert!(decision_body("kev-9b", "screen", &[])
            .unwrap_err()
            .contains("no legal actions"));
        let too_many = vec!["end turn".to_owned(); 256];
        assert!(decision_body("kev-9b", "screen", &too_many)
            .unwrap_err()
            .contains("255"));
        assert!(decision_body("kev-9b", "screen", &vec!["end turn".to_owned(); 255]).is_ok());
        let state = "y".repeat(MAX_STATE_CHARS + 1);
        assert!(decision_body("kev-9b", &state, &["end turn".into()])
            .unwrap_err()
            .contains("200000"));
        let huge = "x".repeat(MAX_QUESTION_CHARS);
        assert!(decision_body("kev-9b", "screen", &[huge])
            .unwrap_err()
            .contains("20000"));
    }

    #[test]
    fn screen_state_drops_the_printed_action_list() {
        assert_eq!(screen_state("screen\n\nActions:\n0. end turn"), "screen");
        assert_eq!(
            screen_state("note\nActions:\nstill screen\n\nActions:\n0. end turn"),
            "note\nActions:\nstill screen"
        );
        assert_eq!(screen_state("screen\n\nKinds:\nmove. Move."), "screen");
    }

    #[test]
    fn kind_question_keeps_the_kind_ids_in_screen_order() {
        let options = vec![
            (
                "move".to_owned(),
                "Move a stack onto a visible tile. 2 legal actions.".to_owned(),
            ),
            ("end".to_owned(), "End the turn. 1 legal action.".to_owned()),
        ];
        let body = choice_body(
            "jaredpalmer/kev-9b",
            "gold",
            "kind",
            KIND_INSTRUCTIONS,
            &options,
        )
        .unwrap();
        let json = parse_json(&body).unwrap();
        let criteria = json
            .get("questions")
            .and_then(|questions| questions.get("kind"))
            .and_then(|question| question.get("criteria"))
            .unwrap();
        let Json::Object(fields) = criteria else {
            panic!("criteria must stay an object");
        };
        assert_eq!(
            fields
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            vec!["move", "end"]
        );
        let reply = decision_answer(
            r#"{"answers":{"kind":{"type":"choice","choice":"move","confidence":0.8,"probabilities":{"move":0.8,"end":0.2}}}}"#,
            "kind",
        )
        .unwrap();
        assert_eq!(reply, "move");
    }

    #[test]
    fn decision_reply_reads_the_choice_id() {
        let body = r#"{"answers":{"action":{"type":"choice","choice":"2","confidence":0.87,"probabilities":{"0":0.1,"1":0.03,"2":0.87}}},"usage":{"input_tokens":10,"output_tokens":0},"model":"kev-9b"}"#;
        assert_eq!(decision_reply(body).unwrap(), "2");
        assert_eq!(parse_choice(&decision_reply(body).unwrap(), 4), Some(2));
        let missing = r#"{"answers":{"action":{"type":"choice","choice":null,"confidence":0.2,"probabilities":{}}}}"#;
        assert_eq!(decision_reply(missing).unwrap(), "null");
        assert_eq!(parse_choice("null", 3), None);
        assert_eq!(parse_choice("9", 4), None);
        assert!(decision_reply(r#"{"answers":{}}"#).is_err());
    }

    #[test]
    fn api_errors_are_redacted() {
        let body = r#"{"detail":{"error_type":"api_usage_error","message":"Unknown model: jaredpalmer/kev-9b"}}"#;
        assert_eq!(api_message(body), "Unknown model: jaredpalmer/kev-9b");
        assert_eq!(
            redact("bad sk-unsloth-secret123 token"),
            "bad sk-unsloth-*** token"
        );
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJhIn0.signature";
        assert!(!redact(jwt).contains("eyJ"));
        assert_eq!(
            http_status("HTTP/1.1 422 Unprocessable Entity\r\nContent-Length: 2\r\n"),
            Ok(422)
        );
        let chunks = b"4\r\nwiki\r\n5\r\npedia\r\n0\r\n\r\n".to_vec();
        assert_eq!(decode_chunked(chunks, |_| Ok(0)).unwrap(), b"wikipedia");
    }

    #[test]
    fn studio_url_stays_on_loopback_http() {
        assert_eq!(
            parse_studio_http("http://127.0.0.1:8888").unwrap(),
            ("127.0.0.1".into(), 8888)
        );
        assert_eq!(
            parse_studio_http("http://localhost:8888/").unwrap(),
            ("localhost".into(), 8888)
        );
        assert_eq!(
            parse_studio_http("http://[::1]:8888").unwrap(),
            ("::1".into(), 8888)
        );
        assert!(parse_studio_http("http://192.168.1.1:8888").is_err());
        assert!(parse_studio_http("https://127.0.0.1:8888").is_err());
    }
}

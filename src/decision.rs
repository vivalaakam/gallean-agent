mod body;
mod json;
mod studio;

use std::io::{self, IsTerminal, Write};
use std::thread;
use std::time::{Duration, Instant};

use body::choice_body;
use gallean_agent::protocol::Command;
use studio::{ask_decision, redact};
use uuid::Uuid;

use crate::client::{AgentIdentity, GameSession};
use crate::tui::{
    decision_action_prompt, decision_kind_prompt, DECISION_INSTRUCTIONS, KIND_INSTRUCTIONS,
};

pub fn run(
    identity: AgentIdentity,
    model: &str,
    pairing_notice: impl Fn(&str),
) -> Result<(), studio::DecisionError> {
    let pairing_notice = &pairing_notice as &dyn Fn(&str);
    let mut session = GameSession::new(identity, pairing_notice);
    let memory = gallean_agent::memory::SessionMemory::open_default()?;
    let mut skipped = None;
    let mut hold: Option<(gallean_agent::protocol::ActRequest, Instant)> = None;
    loop {
        let result = session.request(gallean_agent::protobuf::observe(true, skipped));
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

        let play_id = ready.play_id;
        let history = match play_id.as_ref().map(Uuid::to_string).as_deref() {
            Some(id) => memory.recent(id, 40).unwrap_or_else(|error| {
                tracing::warn!(%error, "could not read the session memory");
                Vec::new()
            }),
            None => Vec::new(),
        };
        let details = session
            .request(gallean_agent::protobuf::inspect(
                gallean_agent::protobuf::InspectTarget::All,
            ))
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
        if let Err(error) = session.request(gallean_agent::protobuf::act(nonce, index)) {
            tracing::warn!(%error, "command rejected");
        } else {
            if let Some(id) = play_id {
                let action_line = format!(
                    "{index}. {}",
                    crate::tui::command_line(
                        snapshot.commands.get(usize::from(index)).unwrap(),
                        &snapshot
                    )
                );
                if let Err(error) =
                    memory.record(&id.to_string(), snapshot.turn, &inputs, &action_line)
                {
                    tracing::warn!(%error, "could not store the decision");
                }
            }
            hold = Some((snapshot, Instant::now() + Duration::from_secs(2)));
        }
    }
}

fn approve_on_console(prompt: &str) -> Result<bool, studio::DecisionError> {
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
        Command::SwapUnit { .. } | Command::TransferUnit { .. } => {
            ("arrange", "Place or transfer a unit.")
        }
        Command::TransferItem { .. } | Command::TransferInventory { .. } => {
            ("items", "Transfer items between a city and a stack.")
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
    details: &[gallean_agent::protocol::Inspected],
    history: &[gallean_agent::memory::TurnNote],
) -> Result<Option<(u16, String)>, studio::DecisionError> {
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
    use body::decision_body;
    use json::{parse_json, Json};
    use studio::{
        api_message, decision_answer, decision_reply, decode_chunked, http_status,
        parse_studio_http, redact,
    };
    const MAX_STATE_CHARS: usize = 200_000;
    const MAX_QUESTION_CHARS: usize = 20_000;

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
            .to_string()
            .contains("no legal actions"));
        let too_many = vec!["end turn".to_owned(); 256];
        assert!(decision_body("kev-9b", "screen", &too_many)
            .unwrap_err()
            .to_string()
            .contains("255"));
        assert!(decision_body("kev-9b", "screen", &vec!["end turn".to_owned(); 255]).is_ok());
        let state = "y".repeat(MAX_STATE_CHARS + 1);
        assert!(decision_body("kev-9b", &state, &["end turn".into()])
            .unwrap_err()
            .to_string()
            .contains("200000"));
        let huge = "x".repeat(MAX_QUESTION_CHARS);
        assert!(decision_body("kev-9b", "screen", &[huge])
            .unwrap_err()
            .to_string()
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
            http_status("HTTP/1.1 422 Unprocessable Entity\r\nContent-Length: 2\r\n").unwrap(),
            422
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

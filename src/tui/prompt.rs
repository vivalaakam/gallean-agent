use gallean_agent::protocol::{ActRequest, Phase};

#[cfg(test)]
use super::situation::{command_line, situation_text, SituationTab};
use super::situation::{situation_for, SituationView};

pub(crate) const DECISION_INSTRUCTIONS: &str = "Choose one legal action shown on the current game screen. A number on a card overrides a rule. The current screen overrides an earlier action.";

#[cfg(test)]
pub(crate) fn decision_prompt(
    request: &ActRequest,
    details: &[gallean_agent::protocol::Inspected],
    history: &[gallean_agent::memory::TurnNote],
) -> String {
    let situation = situation_text(Some(request), SituationTab::All);
    let mut actions = String::new();
    for (index, command) in request.commands.iter().enumerate() {
        if index > 0 {
            actions.push('\n');
        }
        actions.push_str(&format!("{index}. {}", command_line(command, request)));
    }
    let notes = gallean_agent::knowledge::notes_for(&format!("{situation}\n{actions}"));
    let details = details_text(&format!("{situation}\n{actions}"), details);
    let history = history_text(history);
    let mut lines = vec![DECISION_INSTRUCTIONS.to_owned(), String::new(), situation];
    if !history.is_empty() {
        lines.push(String::new());
        lines.push(history);
    }
    if !details.is_empty() {
        lines.push(String::new());
        lines.push(details);
    }
    if !notes.is_empty() {
        lines.push(String::new());
        lines.push(notes);
    }
    lines.push(String::new());
    lines.push("Actions:".to_owned());
    if !actions.is_empty() {
        lines.push(actions);
    }
    lines.join("\n")
}

pub(crate) const KIND_INSTRUCTIONS: &str =
    "Choose what to do on the current game screen. The next question picks the exact action.";

pub(super) fn focus_for(kind: &str, phase: Phase) -> SituationView {
    let mut view = SituationView {
        overview: true,
        cities: false,
        sites: false,
        stacks: false,
        battle: false,
    };
    match kind {
        "move" | "exit" | "bag" | "visit" | "rod" => {
            view.stacks = true;
            view.sites = true;
        }
        "attack" if phase == Phase::Battle => view.battle = true,
        "attack" => {
            view.stacks = true;
            view.sites = true;
        }
        "build" | "city" | "hire" | "hire-leader" | "leader" => view.cities = true,
        "arrange" | "heal" | "resurrect" | "mercenary" => {
            view.cities = true;
            view.stacks = true;
            view.sites = true;
        }
        "research" | "cast" => {
            view.cities = true;
            view.stacks = true;
            view.battle = phase == Phase::Battle;
        }
        "defend" | "wait" | "skip" | "retreat" => view.battle = true,
        _ => {}
    }
    view
}

pub(crate) fn decision_kind_prompt(
    request: &ActRequest,
    history: &[gallean_agent::memory::TurnNote],
    kinds: &[(String, String)],
) -> String {
    let mut lines = vec![
        KIND_INSTRUCTIONS.to_owned(),
        String::new(),
        situation_for(
            request,
            SituationView {
                overview: true,
                cities: false,
                sites: false,
                stacks: false,
                battle: false,
            },
        ),
    ];
    let history = history_text(history);
    if !history.is_empty() {
        lines.push(String::new());
        lines.push(history);
    }
    lines.push(String::new());
    lines.push("Kinds:".to_owned());
    for (id, description) in kinds {
        lines.push(format!("{id}. {description}"));
    }
    lines.join("\n")
}

pub(crate) fn decision_action_prompt(
    request: &ActRequest,
    details: &[gallean_agent::protocol::Inspected],
    history: &[gallean_agent::memory::TurnNote],
    kind: &str,
    blurb: &str,
    actions: &[(u16, String)],
    facts: &[String],
) -> String {
    let mut listed = String::new();
    for (offset, (index, line)) in actions.iter().enumerate() {
        if offset > 0 {
            listed.push('\n');
        }
        listed.push_str(&format!("{index}. {line}"));
    }
    let situation = situation_for(request, focus_for(kind, request.phase));
    let query = format!("{kind}\n{blurb}\n{situation}\n{listed}");
    let notes = gallean_agent::knowledge::notes_for(&query);
    let details = details_text(&query, details);
    let history = history_text(history);
    let mut lines = vec![
        DECISION_INSTRUCTIONS.to_owned(),
        String::new(),
        format!("This turn already chose {kind}: {blurb}"),
        String::new(),
        situation,
    ];
    if !history.is_empty() {
        lines.push(String::new());
        lines.push(history);
    }
    if !facts.is_empty() {
        lines.push(String::new());
        lines.push("Specifics for this choice. These come from the current screen.".to_owned());
        lines.extend(facts.iter().cloned());
    }
    if !details.is_empty() {
        lines.push(String::new());
        lines.push(details);
    }
    if !notes.is_empty() {
        lines.push(String::new());
        lines.push(notes);
    }
    lines.push(String::new());
    lines.push("Actions:".to_owned());
    if !listed.is_empty() {
        lines.push(listed);
    }
    lines.join("\n")
}

const DETAIL_BUDGET: usize = 8000;
const HISTORY_BUDGET: usize = 1200;

fn history_text(notes: &[gallean_agent::memory::TurnNote]) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let header = "Earlier actions in this game. The current screen overrides them.";
    let mut chosen = Vec::new();
    let mut size = header.len();
    for note in notes.iter().rev() {
        let line = format!("\nturn {}: {}", note.turn, note.action);
        if size + line.len() > HISTORY_BUDGET && !chosen.is_empty() {
            break;
        }
        size += line.len();
        chosen.push(note);
    }
    chosen.reverse();
    let mut body = header.to_owned();
    for note in chosen {
        body.push_str(&format!("\nturn {}: {}", note.turn, note.action));
    }
    body
}

fn details_text(screen: &str, cards: &[gallean_agent::protocol::Inspected]) -> String {
    if cards.is_empty() {
        return String::new();
    }
    let mut ranked: Vec<&gallean_agent::protocol::Inspected> = cards.iter().collect();
    ranked.sort_by_key(|card| {
        let mentioned = screen
            .split(|character: char| !character.is_ascii_alphanumeric())
            .any(|token| token == card.id);
        (card.kind != "item", !mentioned, card.id.as_str())
    });
    let mut body = String::from("Details from the game. These numbers override the rules.");
    let mut omitted = 0;
    for card in ranked {
        let block = format!("\n{} {}:\n{}", card.kind, card.id, card.text);
        if body.len() + block.len() > DETAIL_BUDGET {
            omitted += 1;
            continue;
        }
        body.push_str(&block);
    }
    if omitted > 0 {
        body.push_str(&format!(
            "\n{omitted} more cards were left out of this prompt."
        ));
    }
    body
}

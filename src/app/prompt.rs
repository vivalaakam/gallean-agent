use std::sync::OnceLock;

use gallean_agent::protocol::{ActRequest, Phase};

#[cfg(test)]
use super::situation::{command_line, SituationTab};
use super::situation::{situation_for, SituationView};

pub(crate) const DECISION_INSTRUCTIONS: &str = "Choose one legal action shown on the current game screen. A number on a card overrides a rule. The current screen overrides an earlier action.";

fn templates() -> &'static handlebars::Handlebars<'static> {
    static TEMPLATES: OnceLock<handlebars::Handlebars<'static>> = OnceLock::new();
    TEMPLATES.get_or_init(|| {
        let mut templates = handlebars::Handlebars::new();
        templates.set_strict_mode(true);
        templates.register_escape_fn(handlebars::no_escape);
        templates
            .register_template_string("kind", include_str!("kind.md.hbs"))
            .expect("kind prompt template");
        templates
            .register_template_string("action", include_str!("action.md.hbs"))
            .expect("action prompt template");
        templates
            .register_template_string("decision", include_str!("decision.md.hbs"))
            .expect("decision prompt template");
        templates
    })
}

fn render(name: &str, data: serde_json::Value) -> String {
    templates()
        .render(name, &data)
        .unwrap_or_else(|error| panic!("prompt template {name}: {error}"))
}

fn section(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!("\n\n{text}")
    }
}

/// Draws markdown headings for the console. The model still receives the source.
fn kinds_json(kinds: &[(String, String)]) -> Vec<serde_json::Value> {
    kinds
        .iter()
        .map(|(id, description)| {
            serde_json::json!({
                "id": id,
                "description": description,
            })
        })
        .collect()
}

fn actions_json(actions: &[(u16, String)]) -> Vec<serde_json::Value> {
    actions
        .iter()
        .map(|(index, line)| {
            serde_json::json!({
                "index": index.to_string(),
                "line": line,
            })
        })
        .collect()
}

fn listed(actions: &[(u16, String)]) -> String {
    actions
        .iter()
        .map(|(index, line)| format!("{index}. {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
pub(crate) fn decision_prompt(
    request: &ActRequest,
    details: &[gallean_agent::protocol::Inspected],
    history: &[gallean_agent::memory::TurnNote],
) -> String {
    let mut view = SituationTab::All.view();
    view.journal = true;
    let situation = situation_for(request, view);
    let actions: Vec<(u16, String)> = request
        .commands
        .iter()
        .enumerate()
        .map(|(index, command)| {
            (
                u16::try_from(index).unwrap_or(u16::MAX),
                command_line(command, request),
            )
        })
        .collect();
    let query = format!("{situation}\n{}", listed(&actions));
    render(
        "decision",
        serde_json::json!({
            "instructions": DECISION_INSTRUCTIONS,
            "situation": situation,
            "history": section(&history_text(history)),
            "details": section(&details_text(&query, details)),
            "notes": section(&gallean_agent::knowledge::notes_for(&query)),
            "actions": actions_json(&actions),
        }),
    )
}

pub(crate) const KIND_INSTRUCTIONS: &str =
    "Choose what to do on the current game screen. The next question picks the exact action.";

pub(super) fn focus_for(kind: &str, phase: Phase) -> SituationView {
    let mut view = SituationView {
        overview: true,
        journal: true,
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
    render(
        "kind",
        serde_json::json!({
            "instructions": KIND_INSTRUCTIONS,
            "situation": situation_for(
                request,
                SituationView {
                    overview: true,
                    journal: true,
                    cities: false,
                    sites: false,
                    stacks: false,
                    battle: false,
                },
            ),
            "history": section(&history_text(history)),
            "kinds": kinds_json(kinds),
        }),
    )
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
    let situation = situation_for(request, focus_for(kind, request.phase));
    let query = format!("{kind}\n{blurb}\n{situation}\n{}", listed(actions));
    render(
        "action",
        serde_json::json!({
            "instructions": DECISION_INSTRUCTIONS,
            "kind": kind,
            "blurb": blurb,
            "situation": situation,
            "history": section(&history_text(history)),
            "facts": section(&facts_text(facts)),
            "details": section(&details_text(&query, details)),
            "notes": section(&gallean_agent::knowledge::notes_for(&query)),
            "actions": actions_json(actions),
        }),
    )
}

fn facts_text(facts: &[String]) -> String {
    if facts.is_empty() {
        return String::new();
    }
    let mut body = String::from("Specifics for this choice. These come from the current screen.");
    for fact in facts {
        body.push('\n');
        body.push_str(fact);
    }
    body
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

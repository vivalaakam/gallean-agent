use std::collections::HashMap;

use gallean_agent::protocol::{
    formation_slot, ActRequest, BattleUnitView, CityView, Command, MapGoalView, MapObjectView,
    Phase, RuinView, StackView, TurnIncomeView, UnitView,
};

use super::detail::DetailRef;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SituationTab {
    All,
    Overview,
    Cities,
    Sites,
    Stacks,
    Battle,
}

impl SituationTab {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Overview => "Overview",
            Self::Cities => "Cities",
            Self::Sites => "Sites",
            Self::Stacks => "Stacks",
            Self::Battle => "Battle",
        }
    }

    pub(super) fn includes(self, section: Self) -> bool {
        self == Self::All || self == section
    }

    pub(super) fn view(self) -> SituationView {
        SituationView {
            overview: self.includes(Self::Overview),
            cities: self.includes(Self::Cities),
            sites: self.includes(Self::Sites),
            stacks: self.includes(Self::Stacks),
            battle: self.includes(Self::Battle),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SituationView {
    pub overview: bool,
    pub cities: bool,
    pub sites: bool,
    pub stacks: bool,
    pub battle: bool,
}

pub(crate) fn move_hints(request: &ActRequest, x: i32, y: i32) -> Vec<String> {
    let mut hints = Vec::new();
    for stack in &request.stacks {
        if !stack.own && stack.x == x && stack.y == y {
            hints.push(format!("attack enemy {}", stack.id));
        }
    }
    for object in &request.objects {
        match object.kind.as_str() {
            "capital" | "city" => {
                if object.entrance_x == x && object.entrance_y == y {
                    let side = if object.own { "city" } else { "enemy city" };
                    if object.name.is_empty() {
                        hints.push(format!("{side} {}", object.id));
                    } else {
                        hints.push(format!("{side} {}", object.name));
                    }
                }
            }
            "ruin" => {
                if object.entrance_x == x && object.entrance_y == y {
                    hints.push(format!("ruin {}", object.name_or_id()));
                }
            }
            "merchant" | "mage" | "mercenary" | "trainer" | "market" => {
                if object.entrance_x == x && object.entrance_y == y {
                    let label = match object.kind.as_str() {
                        "merchant" => "merchant",
                        "mage" => "mage",
                        "mercenary" => "mercenary camp",
                        "trainer" => "trainer",
                        _ => "market",
                    };
                    hints.push(format!("visit {label} {}", object.name_or_id()));
                }
            }
            "bag" if object.x == x && object.y == y => {
                let kind = if object.name == "Empty Bag" {
                    "empty chest"
                } else {
                    "chest"
                };
                hints.push(format!("{kind} {}", object.id));
            }
            _ => {}
        }
    }
    hints
}

pub(crate) trait MapObjectLabel {
    fn name_or_id(&self) -> &str;
}

impl MapObjectLabel for MapObjectView {
    fn name_or_id(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

pub(crate) fn command_line(command: &Command, request: &ActRequest) -> String {
    if let Command::MoveStack { x, y, .. } = command {
        let hints = move_hints(request, *x, *y);
        if !hints.is_empty() {
            return format!("{command} ({})", hints.join(", "));
        }
    }
    command.to_string()
}

pub(super) fn situation_text(request: Option<&ActRequest>, tab: SituationTab) -> String {
    let Some(request) = request else {
        return "Waiting for a playable world or battle turn.".to_owned();
    };
    situation_for(request, tab.view())
}

pub(super) fn situation_for(request: &ActRequest, view: SituationView) -> String {
    let mut lines = Vec::new();
    if view.overview {
        lines.push(resources(request));
        if let Some(reward) = &request.reward {
            lines.push("reward:".to_owned());
            for line in reward.lines() {
                lines.push(format!("  {line}"));
            }
        }
        if let Some(dialog) = &request.dialog {
            lines.push("dialog:".to_owned());
            let mut text_lines = dialog.text.lines();
            if let Some(first) = text_lines.next() {
                if dialog.speaker.is_empty() {
                    lines.push(format!("  {first}"));
                } else {
                    lines.push(format!("  {}: {first}", dialog.speaker));
                }
            }
            for line in text_lines {
                lines.push(format!("    {line}"));
            }
        }
        if let Some(income) = &request.income {
            lines.push("income:".to_owned());
            let parts = income_parts(income);
            if parts.is_empty() {
                lines.push(format!("  turn {}: none", income.turn));
            } else {
                lines.push(format!("  turn {}: {}", income.turn, parts.join(", ")));
            }
        }
        if request.phase == Phase::World {
            push_text_block(
                &mut lines,
                "objective",
                request.objective.as_deref().unwrap_or("none"),
            );
            if !request.journal.is_empty() {
                lines.push(format!("journal: {}", request.journal.title));
                for line in request.journal.briefing.lines() {
                    lines.push(format!("  {line}"));
                }
                for entry in &request.journal.entries {
                    let speaker = if entry.emote.is_empty() {
                        entry.speaker.clone()
                    } else if entry.speaker.is_empty() {
                        format!("({})", entry.emote)
                    } else {
                        format!("{} ({})", entry.speaker, entry.emote)
                    };
                    let mut text_lines = entry.text.lines();
                    if let Some(first) = text_lines.next() {
                        if speaker.is_empty() {
                            lines.push(format!("  turn {} {first}", entry.turn));
                        } else {
                            lines.push(format!("  turn {} {speaker}: {first}", entry.turn));
                        }
                    }
                    for line in text_lines {
                        lines.push(format!("    {line}"));
                    }
                }
            }
            if !request.goals.is_empty() {
                lines.push("goals:".to_owned());
                lines.extend(request.goals.iter().map(goal_line));
            }
        }
        if let Some(hotseat) = &request.hotseat_turn {
            lines.push(format!(
                "hotseat turn: player {} {} ({})",
                hotseat.player_id, hotseat.lord_name, hotseat.race_name
            ));
        }
        if let Some(upgrade) = &request.leader_upgrade {
            lines.push(format!(
                "leader upgrade: {} {} level {} pending {}",
                upgrade.stack, upgrade.leader, upgrade.level, upgrade.pending
            ));
            for option in &upgrade.options {
                let recommended = if option.recommended {
                    " recommended"
                } else {
                    ""
                };
                let availability = if option.available {
                    " available".to_owned()
                } else {
                    format!(" unavailable: {}", option.error)
                };
                lines.push(format!(
                    "  {} ({}){recommended}{availability}",
                    option.name, option.upgrade
                ));
                if !option.description.is_empty() {
                    lines.push(format!("    {}", option.description));
                }
            }
        }
    }
    match request.phase {
        Phase::World => {
            if view.cities {
                if let Some(buildings) = buildings_line(request) {
                    lines.push(buildings);
                }
                let mut cities: Vec<&CityView> = request.cities.iter().collect();
                cities.sort_by_key(|city| !city.own);
                for city in cities {
                    lines.push(city_line(city));
                }
            }
            if view.sites {
                for ruin in &request.ruins {
                    lines.push(ruin_line(ruin));
                }
                for object in &request.objects {
                    match object.kind.as_str() {
                        "merchant" | "mage" | "mercenary" | "trainer" | "market" => {
                            if object.name.is_empty() {
                                lines.push(format!(
                                    "site {} {} @ {},{}",
                                    object.kind, object.id, object.entrance_x, object.entrance_y
                                ));
                            } else {
                                lines.push(format!(
                                    "site {} {} {} @ {},{}",
                                    object.kind,
                                    object.id,
                                    object.name,
                                    object.entrance_x,
                                    object.entrance_y
                                ));
                            }
                        }
                        "bag" => {
                            if object.name == "Empty Bag" {
                                lines.push(format!(
                                    "bag {} empty @ {},{}",
                                    object.id, object.x, object.y
                                ));
                            } else {
                                lines
                                    .push(format!("bag {} @ {},{}", object.id, object.x, object.y));
                            }
                        }
                        _ => {}
                    }
                }
            }
            if view.stacks {
                for stack in &request.stacks {
                    lines.push(stack_line(stack));
                    lines.extend(stack.units.iter().map(unit_line));
                }
            }
        }
        Phase::Battle if view.battle => {
            if let Some(line) = current_unit_line(request) {
                lines.push(line);
            }
            lines.extend(
                request
                    .battle_units
                    .iter()
                    .filter(|unit| unit.own)
                    .map(battle_line),
            );
            lines.extend(
                request
                    .battle_units
                    .iter()
                    .filter(|unit| !unit.own)
                    .map(battle_line),
            );
        }
        Phase::Battle => {}
    }
    let all = view.overview && view.cities && view.sites && view.stacks && view.battle;
    if lines.is_empty() || (all && lines.len() == 1) {
        lines.push("nothing visible".to_owned());
    }
    lines.join("\n")
}

pub(super) fn push_text_block(lines: &mut Vec<String>, label: &str, text: &str) {
    let mut text_lines = text.lines();
    if let Some(first) = text_lines.next() {
        lines.push(format!("{label}: {first}"));
    } else {
        lines.push(format!("{label}:"));
    }
    for line in text_lines {
        lines.push(format!("  {line}"));
    }
}

pub(super) fn goal_line(goal: &MapGoalView) -> String {
    let place = format!("@ {},{} {}x{}", goal.x, goal.y, goal.width, goal.height);
    if goal.name.is_empty() && goal.id.is_empty() {
        format!("  {} {place}", goal.kind)
    } else if goal.name.is_empty() {
        format!("  {} {} {place}", goal.kind, goal.id)
    } else if goal.id.is_empty() {
        format!("  {} {} {place}", goal.kind, goal.name)
    } else {
        format!("  {} {} ({}) {place}", goal.kind, goal.name, goal.id)
    }
}

pub(super) fn buildings_line(request: &ActRequest) -> Option<String> {
    let acquired: Vec<&str> = request
        .buildings
        .iter()
        .filter(|building| building.acquired)
        .map(|building| building.name.as_str())
        .collect();
    (!acquired.is_empty()).then(|| format!("buildings: {}", acquired.join(", ")))
}

pub(super) fn city_line(city: &CityView) -> String {
    let side = if city.own { "you" } else { "enemy" };
    if city.name.is_empty() {
        format!(
            "city {} @ {},{} entrance {},{} {side}",
            city.id, city.x, city.y, city.entrance_x, city.entrance_y
        )
    } else {
        format!(
            "city {} {} @ {},{} entrance {},{} {side}",
            city.id, city.name, city.x, city.y, city.entrance_x, city.entrance_y
        )
    }
}

pub(super) fn ruin_line(ruin: &RuinView) -> String {
    if ruin.name.is_empty() {
        format!("ruin {} @ {},{} unexplored", ruin.id, ruin.x, ruin.y)
    } else {
        format!(
            "ruin {} {} @ {},{} unexplored",
            ruin.id, ruin.name, ruin.x, ruin.y
        )
    }
}

pub(super) fn unit_line(unit: &UnitView) -> String {
    let dead = if unit.hp <= 0 { " dead" } else { "" };
    let slot = match (unit.line, unit.flank) {
        (Some(line), Some(flank)) => {
            format!(" {}", formation_slot(i32::from(line), i32::from(flank)))
        }
        _ => String::new(),
    };
    format!(
        "  unit {} {}{slot} hp {}/{} lvl {}{dead}",
        unit.id, unit.definition, unit.hp, unit.max_hp, unit.level
    )
}

pub(super) fn income_parts(income: &TurnIncomeView) -> Vec<String> {
    let mut parts = Vec::new();
    for (amount, label) in [
        (income.gold, "gold"),
        (income.life_mana, "life mana"),
        (income.death_mana, "death mana"),
        (income.rune_mana, "rune mana"),
        (income.infernal_mana, "infernal mana"),
        (income.grove_mana, "grove mana"),
    ] {
        if amount > 0 {
            parts.push(format!("{amount} {label}"));
        }
    }
    parts
}

pub(super) fn resources(request: &ActRequest) -> String {
    format!(
        "gold {}  death {}  rune {}  life {}  infernal {}  grove {}",
        request.gold,
        request.death_mana,
        request.rune_mana,
        request.life_mana,
        request.infernal_mana,
        request.grove_mana
    )
}

pub(super) fn stack_line(stack: &StackView) -> String {
    let side = if stack.own { "you" } else { "enemy" };
    format!(
        "{side} {} @ {},{} move {}",
        stack.id, stack.x, stack.y, stack.movement
    )
}

pub(super) fn battle_line(unit: &BattleUnitView) -> String {
    let side = if unit.own { "you" } else { "enemy" };
    format!(
        "{side} #{} {} {} hp {}/{}  {}",
        unit.id,
        unit.side,
        battle_position(unit.line, unit.flank),
        unit.hp,
        unit.max_hp,
        unit.attack
    )
}

pub(super) fn battle_position(line: i32, flank: i32) -> String {
    formation_slot(line, flank)
}

pub(super) fn current_unit_line(request: &ActRequest) -> Option<String> {
    let unit = request.battle_unit?;
    Some(
        match request.battle_units.iter().find(|view| view.id == unit) {
            Some(view) => format!(
                "current unit {unit} at {}",
                battle_position(view.line, view.flank)
            ),
            None => format!("current unit {unit}"),
        },
    )
}

pub(super) fn wrapped_lines(
    text: &str,
    width: usize,
    index: &HashMap<String, DetailRef>,
) -> Vec<(String, Option<DetailRef>)> {
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let detail = index.get(line).cloned();
        for part in wrap_line(line, width.max(1)) {
            lines.push((part, detail.clone()));
        }
    }
    lines
}

fn wrap_line(line: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= width {
        return vec![line.to_owned()];
    }
    let mut parts = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        if chars.len() - start <= width {
            parts.push(chars[start..].iter().collect());
            break;
        }
        let end = start + width;
        match chars[start..end].iter().rposition(|ch| *ch == ' ') {
            Some(offset) if offset > 0 => {
                let break_at = start + offset;
                parts.push(chars[start..break_at].iter().collect());
                start = break_at + 1;
                while start < chars.len() && chars[start] == ' ' {
                    start += 1;
                }
            }
            _ => {
                parts.push(chars[start..end].iter().collect());
                start = end;
            }
        }
    }
    parts
}

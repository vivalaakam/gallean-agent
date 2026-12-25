use std::collections::HashMap;
use std::ops::Range;

use gallean_agent::protobuf::InspectTarget;
use gallean_agent::protocol::{formation_slot, ActRequest, Command, Phase, UnitGroup};
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;
use serde_json::json;
use std::sync::OnceLock;

use super::markdown;

use super::situation::{
    battle_line, city_line, command_line, current_unit_line, stack_line, unit_line,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DetailRef {
    WorldUnit(String),
    BattleUnit(i32),
    Stack(String),
    City(String),
    Item(String),
}

impl DetailRef {
    pub(super) fn inspect_target(&self) -> InspectTarget {
        match self {
            Self::WorldUnit(id) => InspectTarget::Unit(id.clone()),
            Self::BattleUnit(id) => InspectTarget::Unit(id.to_string()),
            Self::Stack(id) => InspectTarget::Stack(id.clone()),
            Self::City(id) => InspectTarget::City(id.clone()),
            Self::Item(id) => InspectTarget::Item(id.clone()),
        }
    }
}

#[derive(Clone)]
pub(super) struct DetailCard {
    pub title: String,
    pub lines: Vec<String>,
    pub markdown: bool,
}

pub(super) fn detail_card(request: &ActRequest, detail: &DetailRef) -> DetailCard {
    match detail {
        DetailRef::WorldUnit(id) => world_unit_card(request, id),
        DetailRef::BattleUnit(id) => battle_unit_card(request, *id),
        DetailRef::Stack(id) => stack_card(request, id),
        DetailRef::City(id) => city_card(request, id),
        DetailRef::Item(id) => item_card(request, id),
    }
}

fn world_unit_card(request: &ActRequest, id: &str) -> DetailCard {
    let located = request
        .stacks
        .iter()
        .find_map(|stack| {
            stack
                .units
                .iter()
                .find(|unit| unit.id == id)
                .map(|unit| (unit, format!("stack {}", stack.id)))
        })
        .or_else(|| {
            request
                .cities
                .iter()
                .filter(|city| city.own)
                .find_map(|city| {
                    city.units
                        .iter()
                        .find(|unit| unit.id == id)
                        .map(|unit| (unit, format!("city {}", city.id)))
                })
        });
    if let Some((unit, place)) = located {
        let mut lines = vec![
            format!("id: {}", unit.id),
            format!("level: {}", unit.level),
            format!("health: {}", health(unit.hp, unit.max_hp, unit.hp <= 0)),
        ];
        if let (Some(line), Some(flank)) = (unit.line, unit.flank) {
            lines.push(format!(
                "formation: {}",
                formation_slot(i32::from(line), i32::from(flank))
            ));
        }
        lines.push(format!("location: {place}"));
        return DetailCard {
            title: display_name(&unit.definition, &unit.id),
            lines,
            markdown: false,
        };
    }
    let title = command_title(request, id);
    let status = if title.is_some() {
        "not currently on the map"
    } else {
        "unknown unit"
    };
    DetailCard {
        title: title.unwrap_or_else(|| id.to_owned()),
        lines: vec![format!("id: {id}"), format!("status: {status}")],
        markdown: false,
    }
}

fn battle_unit_card(request: &ActRequest, id: i32) -> DetailCard {
    let Some(unit) = request.battle_units.iter().find(|unit| unit.id == id) else {
        return DetailCard {
            title: format!("#{id}"),
            lines: vec![format!("id: #{id}"), "status: unknown unit".to_owned()],
            markdown: false,
        };
    };
    let side = if unit.own {
        format!("{} (you)", unit.side)
    } else {
        format!("{} (enemy)", unit.side)
    };
    let mut lines = vec![
        format!("id: #{}", unit.id),
        format!("side: {side}"),
        format!("position: {}", formation_slot(unit.line, unit.flank)),
        format!("level: {}", unit.level),
        format!("health: {}", health(unit.hp, unit.max_hp, unit.hp <= 0)),
    ];
    if !unit.attack.is_empty() {
        lines.push(format!("attack: {}", unit.attack));
    }
    if request.battle_unit == Some(unit.id) {
        lines.push("acting: current unit".to_owned());
    }
    DetailCard {
        title: display_name(&unit.definition, &format!("#{}", unit.id)),
        lines,
        markdown: false,
    }
}

fn stack_card(request: &ActRequest, id: &str) -> DetailCard {
    let title = format!("stack {id}");
    let Some(stack) = request.stacks.iter().find(|stack| stack.id == id) else {
        return DetailCard {
            title,
            lines: vec![format!("id: {id}"), "status: unknown stack".to_owned()],
            markdown: false,
        };
    };
    let mut lines = vec![
        format!("id: {}", stack.id),
        format!("side: {}", if stack.own { "you" } else { "enemy" }),
        format!("position: {},{}", stack.x, stack.y),
        format!("movement: {}", stack.movement),
        "units:".to_owned(),
    ];
    if stack.units.is_empty() {
        lines.push("  none".to_owned());
    } else {
        lines.extend(stack.units.iter().map(unit_line));
    }
    DetailCard {
        title,
        lines,
        markdown: false,
    }
}

fn city_card(request: &ActRequest, id: &str) -> DetailCard {
    let Some(city) = request.cities.iter().find(|city| city.id == id) else {
        return DetailCard {
            title: format!("city {id}"),
            lines: vec![format!("id: {id}"), "status: unknown city".to_owned()],
            markdown: false,
        };
    };
    let title = if city.name.is_empty() {
        format!("city {id}")
    } else {
        city.name.clone()
    };
    let mut lines = vec![
        format!("id: {}", city.id),
        format!("side: {}", if city.own { "you" } else { "enemy" }),
        format!("position: {},{}", city.x, city.y),
        format!("entrance: {},{}", city.entrance_x, city.entrance_y),
        "garrison units:".to_owned(),
    ];
    if !city.own {
        lines.push("  hidden".to_owned());
    } else if city.units.is_empty() {
        lines.push("  none".to_owned());
    } else {
        lines.extend(city.units.iter().map(unit_line));
    }
    DetailCard {
        title,
        lines,
        markdown: false,
    }
}

fn item_card(request: &ActRequest, id: &str) -> DetailCard {
    let Some(title) = request.commands.iter().find_map(|command| match command {
        Command::TransferItem { item, title, .. } if item == id => Some(title.clone()),
        _ => None,
    }) else {
        return DetailCard {
            title: id.to_owned(),
            lines: vec![format!("id: {id}"), "status: unknown item".to_owned()],
            markdown: false,
        };
    };
    DetailCard {
        title,
        lines: vec![format!("id: {id}")],
        markdown: false,
    }
}

pub(super) fn item_markdown_card(fallback: DetailCard, text: &str) -> DetailCard {
    static HANDLEBARS: OnceLock<handlebars::Handlebars<'static>> = OnceLock::new();
    let handlebars = HANDLEBARS.get_or_init(|| {
        let mut handlebars = handlebars::Handlebars::new();
        handlebars.set_strict_mode(false);
        handlebars.register_escape_fn(handlebars::no_escape);
        handlebars
            .register_template_string("item", include_str!("item.md.hbs"))
            .expect("item template");
        handlebars
    });
    let (name, context) = item_context(text);
    let markdown = handlebars
        .render("item", &context)
        .unwrap_or_else(|_| text.to_owned());
    DetailCard {
        title: if name.is_empty() {
            fallback.title
        } else {
            name
        },
        lines: markdown.lines().map(str::to_owned).collect(),
        markdown: true,
    }
}

fn item_context(text: &str) -> (String, serde_json::Value) {
    let mut lines: Vec<String> = text.lines().map(|line| line.to_owned()).collect();
    let mut place = String::new();
    if let Some(last) = lines.last() {
        if let Some(rest) = last.strip_prefix("place ") {
            place = rest.to_owned();
            lines.pop();
        }
    }
    let header = lines.first().cloned().unwrap_or_default();
    let (name, category) = split_item_header(&header);
    let rest: Vec<&str> = lines
        .iter()
        .skip(1)
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    let description = rest.first().copied().unwrap_or("");
    let details: Vec<&str> = rest.iter().skip(1).copied().collect();
    (
        name.clone(),
        json!({
            "name": name,
            "category": category,
            "description": description,
            "details": details,
            "place": place,
        }),
    )
}

fn split_item_header(header: &str) -> (String, String) {
    if header.ends_with(')') {
        if let Some(index) = header.rfind(" (") {
            return (
                header[..index].to_owned(),
                header[index + 2..header.len() - 1].to_owned(),
            );
        }
    }
    (header.to_owned(), String::new())
}

fn health(hp: i32, max_hp: i32, dead: bool) -> String {
    if dead {
        format!("{hp} / {max_hp} (dead)")
    } else {
        format!("{hp} / {max_hp}")
    }
}

fn display_name(definition: &str, fallback: &str) -> String {
    if definition.is_empty() {
        fallback.to_owned()
    } else {
        definition.to_owned()
    }
}

fn command_title(request: &ActRequest, unit: &str) -> Option<String> {
    request.commands.iter().find_map(|command| match command {
        Command::HireUnit {
            unit: id, title, ..
        }
        | Command::SwapUnit {
            unit: id, title, ..
        }
        | Command::TransferUnit {
            unit: id, title, ..
        }
        | Command::HireMercenary {
            unit: id, title, ..
        } if id == unit => Some(title.clone()),
        _ => None,
    })
}

pub(super) fn detail_index(request: &ActRequest) -> HashMap<String, DetailRef> {
    let mut index = HashMap::new();
    match request.phase {
        Phase::World => {
            for stack in &request.stacks {
                index.insert(stack_line(stack), DetailRef::Stack(stack.id.clone()));
                for unit in &stack.units {
                    index.insert(unit_line(unit), DetailRef::WorldUnit(unit.id.clone()));
                }
            }
            for city in &request.cities {
                index.insert(city_line(city), DetailRef::City(city.id.clone()));
                if city.own {
                    for unit in &city.units {
                        index.insert(unit_line(unit), DetailRef::WorldUnit(unit.id.clone()));
                    }
                }
            }
        }
        Phase::Battle => {
            for unit in &request.battle_units {
                index.insert(battle_line(unit), DetailRef::BattleUnit(unit.id));
            }
            if let (Some(id), Some(line)) = (request.battle_unit, current_unit_line(request)) {
                index.insert(line, DetailRef::BattleUnit(id));
            }
        }
    }
    index
}

pub(super) fn command_detail_spans(
    command: &Command,
    request: &ActRequest,
) -> Vec<(Range<usize>, DetailRef)> {
    let text = command_line(command, request);
    let mut spans = Vec::new();
    match command {
        Command::HealUnit { unit, group } | Command::ResurrectUnit { unit, group } => {
            push_world_unit(&mut spans, &text, unit, 0);
            push_group(&mut spans, &text, group, 0);
        }
        Command::HireUnit { city, unit, .. } => {
            push_city_token(&mut spans, &text, city, 0);
            push_world_unit(&mut spans, &text, unit, 0);
        }
        Command::SwapUnit { unit, group, .. } => {
            push_world_unit(&mut spans, &text, unit, 0);
            push_group(&mut spans, &text, group, 0);
        }
        Command::TransferUnit {
            unit,
            source,
            target,
            ..
        } => {
            push_world_unit(&mut spans, &text, unit, 0);
            let after = push_group(&mut spans, &text, source, 0).unwrap_or(0);
            push_group(&mut spans, &text, target, after);
        }
        Command::TransferItem {
            item,
            source,
            target,
            ..
        } => {
            push_item_token(&mut spans, &text, item, 0);
            let after = push_group(&mut spans, &text, source, 0).unwrap_or(0);
            push_group(&mut spans, &text, target, after);
        }
        Command::TransferInventory { source, target } => {
            let after = push_group(&mut spans, &text, source, 0).unwrap_or(0);
            push_group(&mut spans, &text, target, after);
        }
        Command::HireMercenary { stack, unit, .. } => {
            push_stack_token(&mut spans, &text, stack, 0);
            push_world_unit(&mut spans, &text, unit, 0);
        }
        Command::HireLeader { city, .. } | Command::UpgradeCity { city, .. } => {
            push_city_token(&mut spans, &text, city, 0);
        }
        Command::MoveStack { stack, .. }
        | Command::ExitStack { stack }
        | Command::PickUpBag { stack, .. }
        | Command::VisitSite { stack, .. }
        | Command::PlantRod { stack, .. }
        | Command::RemoveRod { stack, .. }
        | Command::LearnLeaderUpgrade { stack, .. }
        | Command::PostponeLeaderUpgrade { stack }
        | Command::OpenLeaderUpgrade { stack } => {
            push_stack_token(&mut spans, &text, stack, 0);
        }
        Command::AttackStack { stack, target } => {
            let after = push_stack_token(&mut spans, &text, stack, 0).unwrap_or(0);
            push_stack_token(&mut spans, &text, target, after);
        }
        Command::AttackRuin { stack, .. } => {
            push_stack_token(&mut spans, &text, stack, 0);
        }
        Command::Defend { unit }
        | Command::Wait { unit }
        | Command::Skip { unit }
        | Command::Retreat { unit }
        | Command::AttackTile { attacker: unit, .. } => {
            push_battle_token(&mut spans, &text, *unit, 0);
        }
        Command::AttackUnit { attacker, target } => {
            if let Some(range) = find_token(&text, &attacker.to_string(), 0) {
                let after = range.end;
                spans.push((range, DetailRef::BattleUnit(*attacker)));
                push_battle_token(&mut spans, &text, *target, after);
            }
        }
        _ => {}
    }
    spans
}

fn push_world_unit(
    spans: &mut Vec<(Range<usize>, DetailRef)>,
    text: &str,
    unit: &str,
    from: usize,
) {
    if let Some(range) = find_token(text, unit, from) {
        spans.push((range, DetailRef::WorldUnit(unit.to_owned())));
    }
}

fn push_item_token(
    spans: &mut Vec<(Range<usize>, DetailRef)>,
    text: &str,
    item: &str,
    from: usize,
) {
    if let Some(range) = find_token(text, item, from) {
        spans.push((range, DetailRef::Item(item.to_owned())));
    }
}

fn push_stack_token(
    spans: &mut Vec<(Range<usize>, DetailRef)>,
    text: &str,
    stack: &str,
    from: usize,
) -> Option<usize> {
    let range = find_token(text, stack, from)?;
    let end = range.end;
    spans.push((range, DetailRef::Stack(stack.to_owned())));
    Some(end)
}

fn push_city_token(
    spans: &mut Vec<(Range<usize>, DetailRef)>,
    text: &str,
    city: &str,
    from: usize,
) {
    if let Some(range) = find_token(text, city, from) {
        spans.push((range, DetailRef::City(city.to_owned())));
    }
}

fn push_group(
    spans: &mut Vec<(Range<usize>, DetailRef)>,
    text: &str,
    group: &UnitGroup,
    from: usize,
) -> Option<usize> {
    match group {
        UnitGroup::Stack(stack) => push_stack_token(spans, text, stack, from),
        UnitGroup::City(city) => {
            let range = find_token(text, city, from)?;
            let end = range.end;
            spans.push((range, DetailRef::City(city.clone())));
            Some(end)
        }
    }
}

fn push_battle_token(spans: &mut Vec<(Range<usize>, DetailRef)>, text: &str, id: i32, from: usize) {
    if let Some(range) = find_token(text, &id.to_string(), from) {
        spans.push((range, DetailRef::BattleUnit(id)));
    }
}

fn find_token(text: &str, token: &str, from: usize) -> Option<Range<usize>> {
    if token.is_empty() || from > text.len() {
        return None;
    }
    let mut start = from;
    while let Some(offset) = text[start..].find(token) {
        let begin = start + offset;
        let end = begin + token.len();
        let before = text[..begin].chars().next_back();
        let after = text[end..].chars().next();
        if !before.is_some_and(is_ident) && !after.is_some_and(is_ident) {
            return Some(begin..end);
        }
        start = begin + token.chars().next().map_or(1, char::len_utf8);
        if start > text.len() {
            break;
        }
    }
    None
}

fn is_ident(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '-'
}

pub(super) fn draw_detail_modal(
    frame: &mut Frame,
    area: Rect,
    card: &DetailCard,
    scroll: &mut u16,
) -> Vec<(Rect, DetailRef)> {
    let width = area.width.saturating_sub(4).clamp(1, 72);
    if width <= 2 || area.height <= 2 {
        return Vec::new();
    }
    let lines: Vec<Line<'static>> = if card.markdown {
        markdown::render(&card.lines.join("\n"))
    } else {
        card.lines
            .iter()
            .map(|line| Line::from(line.clone()))
            .collect()
    };
    let height = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(area.height);
    if height <= 2 {
        return Vec::new();
    }
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let inner = Rect::new(
        rect.x.saturating_add(1),
        rect.y.saturating_add(1),
        rect.width.saturating_sub(2),
        rect.height.saturating_sub(2),
    );
    let paragraph = Paragraph::new(lines.clone()).wrap(Wrap { trim: false });
    let max_scroll = paragraph
        .line_count(inner.width)
        .saturating_sub(usize::from(inner.height));
    *scroll = (*scroll).min(u16::try_from(max_scroll).unwrap_or(u16::MAX));
    let scroll_offset = usize::from(*scroll);

    let mut hits = Vec::new();
    if !card.markdown {
        let visible_end = scroll_offset + usize::from(inner.height);
        let mut visual = 0usize;
        for line in &card.lines {
            let rows = Paragraph::new(Line::from(line.as_str()))
                .wrap(Wrap { trim: false })
                .line_count(inner.width)
                .max(1);
            if let Some(id) = item_line_id(line) {
                let start = visual.max(scroll_offset);
                let end = (visual + rows).min(visible_end);
                if start < end {
                    let y = inner.y + u16::try_from(start - scroll_offset).unwrap_or(0);
                    let rows = u16::try_from(end - start).unwrap_or(1);
                    hits.push((
                        Rect::new(inner.x, y, inner.width, rows),
                        DetailRef::Item(id),
                    ));
                }
            }
            visual += rows;
            if visual >= visible_end + 100 {
                break;
            }
        }
    }

    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::bordered()
                    .title(card.title.clone())
                    .title_bottom("esc close  ↑↓ scroll"),
            )
            .wrap(Wrap { trim: false })
            .scroll((*scroll, 0)),
        rect,
    );
    hits
}

fn item_line_id(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix("item ")?;
    let (id, _) = rest.split_once(':')?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

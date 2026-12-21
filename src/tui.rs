use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::client;
use crate::sixel;
use gallean_agent::protocol::{
    ActRequest, BattleUnitView, CityView, MapObjectView, Phase, RuinView, StackView, UnitView,
};
use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::Context;
use tracing_subscriber::prelude::*;
use tracing_subscriber::Layer;

struct Turn {
    request: ActRequest,
    reply: Sender<u16>,
}

struct App {
    queue: VecDeque<Turn>,
    current: Option<Turn>,
    selected: usize,
}

impl App {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            current: None,
            selected: 0,
        }
    }

    fn push(&mut self, turn: Turn) {
        self.queue.push_back(turn);
        self.promote();
    }

    fn move_selection(&mut self, delta: isize) {
        let Some(len) = self
            .current
            .as_ref()
            .map(|turn| turn.request.commands.len())
        else {
            return;
        };
        if len == 0 {
            return;
        }
        let last = len as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last) as usize;
    }

    fn confirm(&mut self) {
        let Some(turn) = self.current.take() else {
            return;
        };
        let index = u16::try_from(self.selected).unwrap_or(0);
        if let Some(command) = turn.request.commands.get(self.selected) {
            tracing::info!(index, action = %command, "chosen");
        }
        let _ = turn.reply.send(index);
        self.selected = 0;
        self.promote();
    }

    fn promote(&mut self) {
        if self.current.is_none() {
            self.current = self.queue.pop_front();
            self.selected = 0;
        }
    }
}

pub fn run(
    identity: client::AgentIdentity,
    autoplay: bool,
    show_map: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let lines = Arc::new(Mutex::new(VecDeque::<String>::new()));
    tracing_subscriber::registry()
        .with(LogLayer {
            lines: Arc::clone(&lines),
        })
        .init();

    let (tx, rx) = mpsc::channel();
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_stopped = Arc::clone(&stopped);
    let address = identity.address.to_string();
    let pairing_notice = Arc::new(Mutex::new(String::new()));
    let worker_notice = Arc::clone(&pairing_notice);
    let worker = thread::spawn(move || {
        let show_notice = |notice: &str| {
            *worker_notice.lock().unwrap_or_else(|e| e.into_inner()) = notice.to_owned();
        };
        let is_stopped = || worker_stopped.load(Ordering::Relaxed);
        let result = if autoplay {
            client::play(
                identity,
                |request| {
                    let (reply, selection) = mpsc::channel();
                    tx.send(Some(Turn { request, reply })).ok()?;
                    loop {
                        match selection.recv_timeout(Duration::from_millis(100)) {
                            Ok(index) => return Some(index),
                            Err(mpsc::RecvTimeoutError::Timeout) if !is_stopped() => {}
                            Err(_) => return None,
                        }
                    }
                },
                is_stopped,
                show_notice,
            )
        } else {
            client::play_shared(
                identity,
                |snapshot| {
                    let _ = tx.send(snapshot.map(|(request, reply)| Turn { request, reply }));
                },
                is_stopped,
                show_notice,
            )
        };
        if let Err(error) = result {
            tracing::error!(%error, "game connection stopped");
        }
    });
    tracing::info!(%address, "connecting to the game");
    let mut app = App::new();
    let mut show_map = show_map;
    let mut last_map_key: Option<u64> = None;
    let result = ratatui::run(|terminal| -> io::Result<()> {
        loop {
            while let Ok(turn) = rx.try_recv() {
                if autoplay {
                    if let Some(turn) = turn {
                        app.push(turn);
                    }
                } else {
                    app.selected = turn
                        .as_ref()
                        .and_then(|turn| gallean_agent::policy::choose(&turn.request).ok())
                        .map_or(0, usize::from);
                    app.current = turn;
                }
            }
            let log = lines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let notice = pairing_notice
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut map_area: Option<Rect> = None;
            terminal.draw(|frame| {
                map_area = draw(frame, &app, &address, &log, autoplay, &notice, show_map);
            })?;
            let current_request = app.current.as_ref().map(|turn| &turn.request);
            let map_key = map_area
                .and_then(|rect| map_render_key(current_request, rect).filter(|_| show_map));
            if let (Some(rect), Some(key)) = (map_area, map_key) {
                if last_map_key != Some(key) {
                    if let Some(request) = current_request {
                        emit_sixel(terminal.backend_mut(), rect, request)?;
                        last_map_key = Some(key);
                    }
                }
            } else if last_map_key.take().is_some() {
                let _ = terminal.clear();
            }
            drop(log);

            if !event::poll(Duration::from_millis(100))? {
                continue;
            }
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c')
                || key.code == KeyCode::Char('q')
            {
                break;
            }
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => app.move_selection(-1),
                KeyCode::Down | KeyCode::Char('j') => app.move_selection(1),
                KeyCode::Enter => app.confirm(),
                KeyCode::Char('m') => {
                    show_map = !show_map;
                    last_map_key = None;
                    let _ = terminal.clear();
                }
                _ => {}
            }
        }
        Ok(())
    });
    stopped.store(true, Ordering::Relaxed);
    drop(app);
    let _ = worker.join();
    result?;
    Ok(())
}

fn draw(
    frame: &mut Frame,
    app: &App,
    address: &str,
    log: &VecDeque<String>,
    autoplay: bool,
    notice: &str,
    show_map: bool,
) -> Option<Rect> {
    let [header, body, commands, messages] = Layout::vertical([
        Constraint::Length(if notice.is_empty() { 1 } else { 3 }),
        Constraint::Fill(1),
        Constraint::Min(5),
        Constraint::Length(6),
    ])
    .areas(frame.area());

    let (situation, map_pane) = if show_map && body.width >= 40 {
        let [left, right] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Percentage(45)]).areas(body);
        (left, Some(right))
    } else {
        (body, None)
    };
    let map_area = map_pane.map(|area| {
        frame.render_widget(Block::bordered().title("Map (m)"), area);
        Rect::new(
            area.x.saturating_add(1),
            area.y.saturating_add(1),
            area.width.saturating_sub(2),
            area.height.saturating_sub(2),
        )
    });

    let title = match app.current.as_ref() {
        Some(turn) => format!(
            "Gallean  {address}  player {}  turn {}  {}",
            turn.request.player_id, turn.request.turn, turn.request.phase
        ),
        None => format!("Gallean  {address}  waiting"),
    };
    frame.render_widget(
        Paragraph::new(vec![Line::from(title), Line::from(notice)]).wrap(Wrap { trim: true }),
        header,
    );
    frame.render_widget(
        Paragraph::new(situation_text(
            app.current.as_ref().map(|turn| &turn.request),
        ))
        .block(Block::bordered().title("Situation"))
        .wrap(Wrap { trim: false }),
        situation,
    );

    let mut list_state = ListState::default().with_selected(
        app.current
            .as_ref()
            .filter(|turn| !turn.request.commands.is_empty())
            .map(|_| app.selected),
    );
    let items: Vec<ListItem> = app
        .current
        .as_ref()
        .map(|turn| {
            turn.request
                .commands
                .iter()
                .enumerate()
                .map(|(index, command)| ListItem::new(format!("{index}  {command}")))
                .collect()
        })
        .unwrap_or_default();
    frame.render_stateful_widget(
        List::new(items)
            .block(Block::bordered().title(if autoplay {
                "Commands"
            } else {
                "Commands (suggestion preselected)"
            }))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("> "),
        commands,
        &mut list_state,
    );

    let height = messages.height.saturating_sub(2) as usize;
    let start = log.len().saturating_sub(height);
    let tail = log
        .iter()
        .skip(start)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    frame.render_widget(
        Paragraph::new(tail)
            .block(
                Block::bordered()
                    .title("Messages")
                    .title_bottom("j/k move   enter choose   m map   q quit"),
            )
            .wrap(Wrap { trim: false }),
        messages,
    );
    map_area
}

fn map_render_key(request: Option<&ActRequest>, rect: Rect) -> Option<u64> {
    let request = request?;
    if request.phase != Phase::World || rect.width < 2 || rect.height < 2 {
        return None;
    }
    let map = request.map.as_ref()?;
    if map.width <= 0 || map.height <= 0 {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    rect.x.hash(&mut hasher);
    rect.y.hash(&mut hasher);
    rect.width.hash(&mut hasher);
    rect.height.hash(&mut hasher);
    map.width.hash(&mut hasher);
    map.height.hash(&mut hasher);
    map.rows.hash(&mut hasher);
    for object in &request.objects {
        object.hash_for_map(&mut hasher);
    }
    for stack in &request.stacks {
        stack.x.hash(&mut hasher);
        stack.y.hash(&mut hasher);
        stack.own.hash(&mut hasher);
    }
    Some(hasher.finish())
}

trait MapHash {
    fn hash_for_map<H: Hasher>(&self, state: &mut H);
}

impl MapHash for MapObjectView {
    fn hash_for_map<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
        self.kind.hash(state);
        self.name.hash(state);
        self.own.hash(state);
        self.x.hash(state);
        self.y.hash(state);
        self.entrance_x.hash(state);
        self.entrance_y.hash(state);
    }
}

fn emit_sixel<W: Write>(backend: &mut W, rect: Rect, request: &ActRequest) -> io::Result<()> {
    let Some(image) = sixel::map_image(request) else {
        return Ok(());
    };
    let available_width = usize::from(rect.width.saturating_sub(1).max(1)) * 8;
    let available_height = usize::from(rect.height.saturating_sub(1).max(1)) * 16;
    let cell_px = (available_width / image.width.max(1))
        .min(available_height / image.height.max(1))
        .clamp(1, 16);
    let bytes = sixel::encode(&image, cell_px);
    execute!(backend, MoveTo(rect.x, rect.y))?;
    backend.write_all(&bytes)?;
    backend.flush()?;
    execute!(backend, MoveTo(0, 0))?;
    backend.flush()
}

fn situation_text(request: Option<&ActRequest>) -> String {
    let Some(request) = request else {
        return "Waiting for a playable world or battle turn.".to_owned();
    };
    let mut lines = vec![resources(request)];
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
    match request.phase {
        Phase::World => {
            if let Some(buildings) = buildings_line(request) {
                lines.push(buildings);
            }
            let mut cities: Vec<&CityView> = request.cities.iter().collect();
            cities.sort_by_key(|city| !city.own);
            for city in cities {
                lines.push(city_line(city));
                if city.own {
                    lines.extend(city.units.iter().map(unit_line));
                }
            }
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
                        lines.push(format!("bag {} @ {},{}", object.id, object.x, object.y));
                    }
                    _ => {}
                }
            }
            for stack in &request.stacks {
                lines.push(stack_line(stack));
                lines.extend(stack.units.iter().map(unit_line));
            }
        }
        Phase::Battle => {
            if let Some(unit) = request.battle_unit {
                if let Some(view) = request.battle_units.iter().find(|view| view.id == unit) {
                    lines.push(format!(
                        "current unit {unit} at {}",
                        battle_position(view.line, view.flank)
                    ));
                } else {
                    lines.push(format!("current unit {unit}"));
                }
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
    }
    if lines.len() == 1 {
        lines.push("nothing visible".to_owned());
    }
    lines.join("\n")
}

fn buildings_line(request: &ActRequest) -> Option<String> {
    let acquired: Vec<&str> = request
        .buildings
        .iter()
        .filter(|building| building.acquired)
        .map(|building| building.name.as_str())
        .collect();
    (!acquired.is_empty()).then(|| format!("buildings: {}", acquired.join(", ")))
}

fn city_line(city: &CityView) -> String {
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

fn ruin_line(ruin: &RuinView) -> String {
    if ruin.name.is_empty() {
        format!("ruin {} @ {},{} unexplored", ruin.id, ruin.x, ruin.y)
    } else {
        format!(
            "ruin {} {} @ {},{} unexplored",
            ruin.id, ruin.name, ruin.x, ruin.y
        )
    }
}

fn unit_line(unit: &UnitView) -> String {
    let dead = if unit.hp <= 0 { " dead" } else { "" };
    format!(
        "  unit {} {} hp {}/{} lvl {}{dead}",
        unit.id, unit.definition, unit.hp, unit.max_hp, unit.level
    )
}

fn resources(request: &ActRequest) -> String {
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

fn stack_line(stack: &StackView) -> String {
    let side = if stack.own { "you" } else { "enemy" };
    format!(
        "{side} {} @ {},{} move {}",
        stack.id, stack.x, stack.y, stack.movement
    )
}

fn battle_line(unit: &BattleUnitView) -> String {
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

fn battle_position(line: i32, flank: i32) -> String {
    let row = match line {
        0 => Some("front"),
        1 => Some("back"),
        _ => None,
    };
    let column = match flank {
        0 => Some("bottom"),
        1 => Some("center"),
        2 => Some("top"),
        _ => None,
    };
    match (row, column) {
        (Some(row), Some(column)) => format!("{row} {column}"),
        _ => format!("{line},{flank}"),
    }
}

struct LogLayer {
    lines: Arc<Mutex<VecDeque<String>>>,
}

struct Recorder(String);

impl Visit for Recorder {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.push(field.name(), value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.push(field.name(), &format!("{value:?}"));
    }
}

impl Recorder {
    fn push(&mut self, name: &str, value: &str) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        self.0.push_str(name);
        self.0.push('=');
        self.0.push_str(value);
    }
}

impl<S: tracing::Subscriber> Layer<S> for LogLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut recorder = Recorder(String::new());
        event.record(&mut recorder);
        let mut lines = self
            .lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lines.push_back(format!("{} {}", event.metadata().level(), recorder.0));
        while lines.len() > 200 {
            lines.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gallean_agent::protocol::*;

    fn request(commands: Vec<Command>) -> ActRequest {
        ActRequest {
            version: VERSION,
            phase: Phase::World,
            player_id: 1,
            turn: 2,
            gold: 3,
            death_mana: 0,
            rune_mana: 0,
            life_mana: 0,
            infernal_mana: 0,
            grove_mana: 0,
            battle_unit: None,
            stacks: vec![StackView {
                id: "s".into(),
                owner: 1,
                x: 4,
                y: 5,
                movement: 6,
                own: true,
                units: vec![],
            }],
            cities: vec![],
            buildings: vec![],
            ruins: vec![],
            map: None,
            objects: vec![],
            leader_upgrade: None,
            hotseat_turn: None,
            reward: None,
            dialog: None,
            battle_units: vec![],
            commands,
        }
    }

    fn turn(commands: Vec<Command>) -> (Turn, mpsc::Receiver<u16>) {
        let (reply, rx) = mpsc::channel();
        (
            Turn {
                request: request(commands),
                reply,
            },
            rx,
        )
    }

    #[test]
    fn enter_sends_the_selected_command_and_shows_the_next_turn() {
        let mut app = App::new();
        let (first, first_reply) = turn(vec![
            Command::EndTurn,
            Command::ExitStack { stack: "s".into() },
        ]);
        let (second, second_reply) = turn(vec![Command::EndTurn]);
        app.push(first);
        app.push(second);
        app.move_selection(1);
        app.confirm();

        assert_eq!(first_reply.recv().unwrap(), 1);
        assert_eq!(second_reply.try_recv().ok(), None);
        assert!(app.current.is_some());
        app.move_selection(5);
        app.confirm();
        assert_eq!(second_reply.recv().unwrap(), 0);
        assert!(app.current.is_none());
    }

    #[test]
    fn situation_lists_the_stacks_used_to_choose() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let text = situation_text(Some(&turn.request));
        assert!(text.contains("you s @ 4,5 move 6"), "{text}");
        assert!(text.contains("gold 3"), "{text}");
    }

    #[test]
    fn situation_lists_our_cities_garrisons_and_buildings() {
        let (turn, _reply) = turn(vec![
            Command::HealUnit {
                unit: "u1".into(),
                group: gallean_agent::protocol::UnitGroup::City("cap".into()),
            },
            Command::Build {
                building: "temple".into(),
                title: "Temple".into(),
                cost: "100 gold".into(),
            },
        ]);
        let mut request = turn.request;
        request.cities = vec![
            CityView {
                id: "cap".into(),
                name: "Capital".into(),
                owner: 1,
                x: 4,
                y: 4,
                entrance_x: 5,
                entrance_y: 5,
                own: true,
                units: vec![
                    UnitView {
                        id: "u1".into(),
                        definition: "soldier".into(),
                        hp: 30,
                        max_hp: 100,
                        level: 2,
                    },
                    UnitView {
                        id: "u2".into(),
                        definition: "guard".into(),
                        hp: 0,
                        max_hp: 100,
                        level: 1,
                    },
                ],
            },
            CityView {
                id: "far".into(),
                name: "Far Keep".into(),
                owner: 2,
                x: 8,
                y: 9,
                entrance_x: 11,
                entrance_y: 12,
                own: false,
                units: vec![UnitView {
                    id: "hidden".into(),
                    definition: "raider".into(),
                    hp: 10,
                    max_hp: 30,
                    level: 1,
                }],
            },
        ];
        request.buildings = vec![BuildingView {
            id: "temple".into(),
            name: "Temple".into(),
            cost: "100 gold".into(),
            acquired: true,
        }];
        request.ruins = vec![RuinView {
            id: "r1".into(),
            name: "Ruins".into(),
            x: 6,
            y: 6,
        }];
        request.stacks.push(StackView {
            id: "e".into(),
            owner: 2,
            x: 7,
            y: 8,
            movement: 0,
            own: false,
            units: vec![UnitView {
                id: "eo".into(),
                definition: "raider".into(),
                hp: 12,
                max_hp: 30,
                level: 1,
            }],
        });
        let text = situation_text(Some(&request));
        assert!(text.contains("buildings: Temple"), "{text}");
        assert!(
            text.contains("city cap Capital @ 4,4 entrance 5,5 you"),
            "{text}"
        );
        assert!(text.contains("  unit u1 soldier hp 30/100 lvl 2"), "{text}");
        assert!(
            text.contains("  unit u2 guard hp 0/100 lvl 1 dead"),
            "{text}"
        );
        assert!(
            text.contains("city far Far Keep @ 8,9 entrance 11,12 enemy"),
            "{text}"
        );
        assert!(!text.contains("hidden"), "{text}");
        assert!(text.contains("enemy e @ 7,8 move 0"), "{text}");
        assert!(text.contains("  unit eo raider hp 12/30 lvl 1"), "{text}");
        assert!(text.contains("ruin r1 Ruins @ 6,6 unexplored"), "{text}");
        assert_eq!(
            Command::AttackRuin {
                stack: "s".into(),
                target: "r1".into(),
            }
            .to_string(),
            "attack s -> ruin r1"
        );
        assert_eq!(
            Command::AttackStack {
                stack: "s".into(),
                target: "e".into(),
            }
            .to_string(),
            "attack s -> e"
        );
        assert_eq!(
            Command::HealUnit {
                unit: "u1".into(),
                group: gallean_agent::protocol::UnitGroup::City("cap".into()),
            }
            .to_string(),
            "heal u1 in city cap"
        );
        assert_eq!(
            Command::Build {
                building: "temple".into(),
                title: "Temple".into(),
                cost: "100 gold".into(),
            }
            .to_string(),
            "build Temple for 100 gold (temple)"
        );
    }

    #[test]
    fn situation_lists_leader_upgrade_and_hotseat_turn() {
        let (turn, _reply) = turn(vec![
            Command::ContinueHotseatTurn,
            Command::LearnLeaderUpgrade {
                stack: "s".into(),
                upgrade: "banner".into(),
                title: "Banner".into(),
            },
        ]);
        let mut request = turn.request;
        request.hotseat_turn = Some(HotseatTurnView {
            player_id: 2,
            lord_name: "Lord".into(),
            race_name: "Undead Hordes".into(),
        });
        request.leader_upgrade = Some(LeaderUpgradeView {
            stack: "s".into(),
            leader: "Hero".into(),
            level: 2,
            pending: 1,
            options: vec![LeaderUpgradeOptionView {
                upgrade: "banner".into(),
                name: "Banner".into(),
                description: "Raises leadership".into(),
                recommended: true,
                available: true,
                error: String::new(),
            }],
        });
        let text = situation_text(Some(&request));
        assert!(
            text.contains("hotseat turn: player 2 Lord (Undead Hordes)"),
            "{text}"
        );
        assert!(
            text.contains("leader upgrade: s Hero level 2 pending 1"),
            "{text}"
        );
        assert!(
            text.contains("  Banner (banner) recommended available"),
            "{text}"
        );
        assert!(text.contains("    Raises leadership"), "{text}");
        assert_eq!(
            Command::ContinueHotseatTurn.to_string(),
            "continue hotseat turn"
        );
        assert_eq!(
            Command::LearnLeaderUpgrade {
                stack: "s".into(),
                upgrade: "banner".into(),
                title: "Banner".into(),
            }
            .to_string(),
            "learn Banner (banner)"
        );
    }

    #[test]
    fn situation_lists_the_reward() {
        let (turn, _reply) = turn(vec![Command::Confirm]);
        let mut request = turn.request;
        request.reward = Some("You are victorious!\nYou found treasure.\nGold 40".into());
        let text = situation_text(Some(&request));
        assert!(text.contains("reward:"), "{text}");
        assert!(text.contains("  You are victorious!"), "{text}");
        assert!(text.contains("  Gold 40"), "{text}");
    }

    #[test]
    fn situation_lists_sites_and_bags() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let mut request = turn.request;
        request.objects = vec![
            MapObjectView {
                id: "m".into(),
                kind: "merchant".into(),
                name: "Merchant".into(),
                own: false,
                x: 1,
                y: 1,
                entrance_x: 2,
                entrance_y: 2,
            },
            MapObjectView {
                id: "b1".into(),
                kind: "bag".into(),
                name: "Bag".into(),
                own: false,
                x: 3,
                y: 4,
                entrance_x: 3,
                entrance_y: 4,
            },
        ];
        let text = situation_text(Some(&request));
        assert!(text.contains("site merchant m Merchant @ 2,2"), "{text}");
        assert!(text.contains("bag b1 @ 3,4"), "{text}");
    }

    #[test]
    fn situation_lists_the_dialog() {
        let (turn, _reply) = turn(vec![Command::Confirm]);
        let mut request = turn.request;
        request.dialog = Some(DialogView {
            speaker: "Squire".into(),
            text: "Greetings, milord.\nThe barrows stir.".into(),
        });
        let text = situation_text(Some(&request));
        assert!(text.contains("dialog:"), "{text}");
        assert!(text.contains("  Squire: Greetings, milord."), "{text}");
        assert!(text.contains("    The barrows stir."), "{text}");
        assert_eq!(gallean_agent::policy::choose(&request).unwrap(), 0);
    }

    #[test]
    fn situation_lists_both_sides_with_health_and_reach() {
        let request = ActRequest {
            version: VERSION,
            phase: Phase::Battle,
            player_id: 1,
            turn: 1,
            gold: 0,
            death_mana: 0,
            rune_mana: 0,
            life_mana: 0,
            infernal_mana: 0,
            grove_mana: 0,
            battle_unit: Some(1),
            stacks: vec![],
            cities: vec![],
            buildings: vec![],
            ruins: vec![],
            map: None,
            objects: vec![],
            leader_upgrade: None,
            hotseat_turn: None,
            reward: None,
            dialog: None,
            battle_units: vec![
                BattleUnitView {
                    id: 2,
                    side: Side::Defender,
                    own: false,
                    line: 1,
                    flank: 1,
                    hp: 10,
                    max_hp: 30,
                    level: 1,
                    definition: "raider".into(),
                    attack: "Damage: All units 6 (All)".into(),
                },
                BattleUnitView {
                    id: 1,
                    side: Side::Attacker,
                    own: true,
                    line: 0,
                    flank: 0,
                    hp: 40,
                    max_hp: 60,
                    level: 1,
                    definition: "fighter".into(),
                    attack: "Damage: One adjacent cell 1 (Melee)".into(),
                },
            ],
            commands: vec![Command::Defend { unit: 1 }],
        };
        let text = situation_text(Some(&request));
        assert!(text.contains("current unit 1 at front bottom"), "{text}");
        let ours =
            text.find("you #1 attacker front bottom hp 40/60  Damage: One adjacent cell 1 (Melee)");
        let enemy = text.find("enemy #2 defender back center hp 10/30  Damage: All units 6 (All)");
        assert!(ours.is_some() && enemy.is_some() && ours < enemy, "{text}");
    }
}

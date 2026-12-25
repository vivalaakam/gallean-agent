mod detail;
mod log;
mod markdown;
mod prompt;
mod situation;

use std::collections::{hash_map::DefaultHasher, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::client;
use crate::sixel;
use gallean_agent::protocol::{ActRequest, Command, Inspected, MapObjectView, Phase};
use log::LogLayer;
pub(crate) use prompt::{
    decision_action_prompt, decision_kind_prompt, DECISION_INSTRUCTIONS, KIND_INSTRUCTIONS,
};
use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Tabs, Wrap};
use ratatui::Frame;
use tracing_subscriber::prelude::*;

use detail::{command_detail_spans, detail_card, detail_index, DetailCard, DetailRef};
pub(crate) use situation::command_line;
use situation::{move_hints, situation_text, SituationTab};

struct Turn {
    request: ActRequest,
    reply: Sender<u16>,
}

struct PendingInspect {
    detail: DetailRef,
    reply: mpsc::Receiver<Vec<Inspected>>,
    fallback: DetailCard,
}

#[derive(Clone)]
enum Row {
    Command(usize),
    Move {
        stack: String,
        destinations: Vec<usize>,
    },
    Research,
    Cast,
    Spell {
        action: SpellAction,
        spell: String,
    },
    Target(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpellAction {
    Research,
    Cast,
}

enum Picker {
    Move { stack: String },
    Spells { action: SpellAction },
    Targets { action: SpellAction, spell: String },
}

struct SpellGroup {
    spell: String,
    title: String,
    description: String,
    cost: String,
    commands: Vec<usize>,
}

struct App {
    queue: VecDeque<Turn>,
    current: Option<Turn>,
    selected: usize,
    situation_tab: SituationTab,
    situation_scroll: u16,
    tab_hits: Vec<(Rect, SituationTab)>,
    situation_hits: Vec<(Rect, DetailRef)>,
    command_hits: Vec<(Rect, DetailRef)>,
    detail_modal: Option<DetailCard>,
    modal_detail: Option<DetailRef>,
    modal_scroll: u16,
    modal_hits: Vec<(Rect, DetailRef)>,
    pending_inspect: Option<PendingInspect>,
    inspect: Option<Sender<client::InspectRequest>>,
    suggested: Option<usize>,
    picker: Option<Picker>,
}

impl App {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            current: None,
            selected: 0,
            situation_tab: SituationTab::All,
            situation_scroll: 0,
            tab_hits: Vec::new(),
            situation_hits: Vec::new(),
            command_hits: Vec::new(),
            detail_modal: None,
            modal_detail: None,
            modal_scroll: 0,
            modal_hits: Vec::new(),
            pending_inspect: None,
            inspect: None,
            suggested: None,
            picker: None,
        }
    }

    fn push(&mut self, turn: Turn) {
        self.queue.push_back(turn);
        self.promote();
    }

    fn situation_tabs(&self) -> &'static [SituationTab] {
        use situation::SituationTab::*;
        match self.current.as_ref().map(|turn| turn.request.phase) {
            Some(Phase::World) => &[All, Overview, Cities, Sites, Stacks],
            Some(Phase::Battle) => &[All, Overview, Battle],
            None => &[All],
        }
    }

    fn situation_tab_index(&self) -> usize {
        self.situation_tabs()
            .iter()
            .position(|&tab| tab == self.situation_tab)
            .unwrap_or(0)
    }

    fn cycle_situation_tab(&mut self, direction: isize) {
        let tabs = self.situation_tabs();
        let next = (self.situation_tab_index() as isize + direction).rem_euclid(tabs.len() as isize)
            as usize;
        self.situation_tab = tabs[next];
        self.situation_scroll = 0;
    }

    fn click_situation_tab(&mut self, column: u16, row: u16) {
        let hit = self.tab_hits.iter().find(|(rect, _)| {
            row == rect.y && column >= rect.x && column < rect.x.saturating_add(rect.width)
        });
        let Some(&(_, tab)) = hit else {
            return;
        };
        if self.situation_tab != tab {
            self.situation_tab = tab;
            self.situation_scroll = 0;
        }
    }

    fn click(&mut self, column: u16, row: u16) {
        if self.detail_modal.is_some() {
            let hit = self
                .modal_hits
                .iter()
                .find(|(rect, _)| {
                    row >= rect.y
                        && row < rect.y.saturating_add(rect.height.max(1))
                        && column >= rect.x
                        && column < rect.x.saturating_add(rect.width)
                })
                .map(|(_, detail)| detail.clone());
            if let Some(detail) = hit {
                if let Some(turn) = self.current.as_ref() {
                    let fallback = detail_card(&turn.request, &detail);
                    self.open_detail(detail, fallback);
                }
            } else {
                self.close_modal();
            }
            return;
        }
        let hit = self
            .command_hits
            .iter()
            .chain(self.situation_hits.iter())
            .find(|(rect, _)| {
                row == rect.y && column >= rect.x && column < rect.x.saturating_add(rect.width)
            })
            .map(|(_, unit)| unit.clone());
        if let Some(unit) = hit {
            if let Some(turn) = self.current.as_ref() {
                let fallback = detail_card(&turn.request, &unit);
                self.open_detail(unit, fallback);
            }
            return;
        }
        self.click_situation_tab(column, row);
    }

    fn open_detail(&mut self, detail: DetailRef, fallback: DetailCard) {
        self.modal_detail = Some(detail.clone());
        self.detail_modal = Some(fallback.clone());
        self.modal_scroll = 0;
        self.modal_hits.clear();
        self.pending_inspect = None;
        if let Some(tx) = &self.inspect {
            let (reply, pending) = mpsc::channel();
            let request = client::InspectRequest {
                target: detail.inspect_target(),
                reply,
            };
            if tx.send(request).is_ok() {
                self.pending_inspect = Some(PendingInspect {
                    detail,
                    reply: pending,
                    fallback,
                });
            }
        }
    }

    fn poll_inspect(&mut self) {
        let Some(pending) = self.pending_inspect.as_ref() else {
            return;
        };
        match pending.reply.try_recv() {
            Ok(cards) => {
                let pending = self.pending_inspect.take().expect("pending inspect");
                if self.detail_modal.is_some()
                    && self.modal_detail.as_ref() == Some(&pending.detail)
                {
                    let kind = detail_kind(&pending.detail);
                    self.detail_modal = Some(inspected_card(pending.fallback, &cards, kind));
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending_inspect = None;
            }
        }
    }

    fn scroll_modal(&mut self, delta: isize) -> bool {
        if self.detail_modal.is_none() {
            return false;
        }
        self.modal_scroll = if delta < 0 {
            self.modal_scroll
                .saturating_sub(u16::try_from(delta.unsigned_abs()).unwrap_or(u16::MAX))
        } else {
            self.modal_scroll
                .saturating_add(u16::try_from(delta).unwrap_or(u16::MAX))
        };
        true
    }

    fn close_modal(&mut self) -> bool {
        self.pending_inspect = None;
        self.modal_detail = None;
        self.modal_scroll = 0;
        self.modal_hits.clear();
        self.detail_modal.take().is_some()
    }

    fn rows(&self) -> Vec<Row> {
        let Some(turn) = &self.current else {
            return Vec::new();
        };
        match &self.picker {
            Some(Picker::Move { stack }) => plain_moves(&turn.request, stack)
                .into_iter()
                .map(Row::Command)
                .collect(),
            Some(Picker::Spells { action }) => spell_groups(&turn.request, *action)
                .into_iter()
                .map(|group| Row::Spell {
                    action: *action,
                    spell: group.spell,
                })
                .collect(),
            Some(Picker::Targets { spell, .. }) => cast_targets(&turn.request, spell)
                .into_iter()
                .map(Row::Target)
                .collect(),
            None => main_rows(&turn.request),
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.rows().len();
        if len == 0 {
            return;
        }
        let last = len as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last) as usize;
    }

    fn confirm(&mut self) {
        let Some(row) = self.rows().get(self.selected).cloned() else {
            return;
        };
        match row {
            Row::Move {
                stack,
                destinations,
            } => {
                self.selected = destinations
                    .iter()
                    .position(|index| self.suggested == Some(*index))
                    .unwrap_or(0);
                self.picker = Some(Picker::Move { stack });
            }
            Row::Research => self.open_spells(SpellAction::Research),
            Row::Cast => self.open_spells(SpellAction::Cast),
            Row::Spell {
                action: SpellAction::Research,
                spell,
            } => {
                if let Some(index) = self.spell_command(SpellAction::Research, &spell) {
                    self.finish(index);
                }
            }
            Row::Spell {
                action: SpellAction::Cast,
                spell,
            } => {
                let targets = self
                    .current
                    .as_ref()
                    .map(|turn| cast_targets(&turn.request, &spell))
                    .unwrap_or_default();
                self.selected = targets
                    .iter()
                    .position(|index| self.suggested == Some(*index))
                    .unwrap_or(0);
                self.picker = Some(Picker::Targets {
                    action: SpellAction::Cast,
                    spell,
                });
            }
            Row::Command(index) | Row::Target(index) => self.finish(index),
        }
    }

    fn open_spells(&mut self, action: SpellAction) {
        let groups = self
            .current
            .as_ref()
            .map(|turn| spell_groups(&turn.request, action))
            .unwrap_or_default();
        self.selected = groups
            .iter()
            .position(|group| {
                group
                    .commands
                    .iter()
                    .any(|index| self.suggested == Some(*index))
            })
            .unwrap_or(0);
        self.picker = Some(Picker::Spells { action });
    }

    fn spell_command(&self, action: SpellAction, spell: &str) -> Option<usize> {
        let turn = self.current.as_ref()?;
        spell_groups(&turn.request, action)
            .into_iter()
            .find(|group| group.spell == spell)?
            .commands
            .into_iter()
            .next()
    }

    fn back(&mut self) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        match picker {
            Picker::Targets { action, spell } => {
                self.picker = Some(Picker::Spells { action });
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Spell { spell: id, .. } if id == &spell))
                    .unwrap_or(0);
            }
            Picker::Spells { action } => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| {
                        matches!(
                            (action, row),
                            (SpellAction::Research, Row::Research) | (SpellAction::Cast, Row::Cast)
                        )
                    })
                    .unwrap_or(0);
            }
            Picker::Move { stack } => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Move { stack: id, .. } if id == &stack))
                    .unwrap_or(0);
            }
        }
    }

    fn show(&mut self, turn: Option<Turn>, suggested: Option<usize>) {
        let changed = self.current.as_ref().map(|turn| turn_key(&turn.request))
            != turn.as_ref().map(|turn| turn_key(&turn.request));
        if changed {
            self.pending_inspect = None;
            self.modal_detail = None;
            self.modal_scroll = 0;
            self.detail_modal = None;
        }
        self.picker = None;
        self.suggested = suggested.filter(|_| turn.is_some());
        self.current = turn;
        self.situation_scroll = 0;
        self.selected = self.row_for(self.suggested);
    }

    fn row_for(&self, command: Option<usize>) -> usize {
        let Some(command) = command else {
            return 0;
        };
        self.rows()
            .iter()
            .position(|row| self.row_matches(row, command))
            .unwrap_or(0)
    }

    fn row_matches(&self, row: &Row, command: usize) -> bool {
        let Some(turn) = &self.current else {
            return false;
        };
        match row {
            Row::Command(index) | Row::Target(index) => *index == command,
            Row::Move { destinations, .. } => destinations.contains(&command),
            Row::Research => {
                matches!(
                    turn.request.commands.get(command),
                    Some(Command::ResearchSpell { .. })
                )
            }
            Row::Cast => {
                matches!(
                    turn.request.commands.get(command),
                    Some(Command::CastSpell { .. })
                )
            }
            Row::Spell { action, spell } => spell_groups(&turn.request, *action)
                .into_iter()
                .any(|group| group.spell == *spell && group.commands.contains(&command)),
        }
    }

    fn finish(&mut self, index: usize) {
        let Some(turn) = self.current.take() else {
            return;
        };
        let command_index = u16::try_from(index).unwrap_or(0);
        if let Some(command) = turn.request.commands.get(index) {
            tracing::info!(index = command_index, action = %command_line(command, &turn.request), "chosen");
        }
        let _ = turn.reply.send(command_index);
        self.picker = None;
        self.suggested = None;
        self.selected = 0;
        self.promote();
    }

    fn promote(&mut self) {
        if self.current.is_none() {
            self.current = self.queue.pop_front();
            self.situation_scroll = 0;
            self.selected = 0;
            self.picker = None;
            self.suggested = None;
            self.pending_inspect = None;
            self.modal_detail = None;
            self.modal_scroll = 0;
            self.detail_modal = None;
        }
    }
}

fn turn_key(request: &ActRequest) -> (i32, i32, Phase) {
    (request.player_id, request.turn, request.phase)
}

fn inspected_card(fallback: DetailCard, cards: &[Inspected], kind: &str) -> DetailCard {
    let Some(card) = cards
        .iter()
        .find(|card| card.kind == kind && !card.text.is_empty())
    else {
        return fallback;
    };
    if kind == "item" {
        return detail::item_markdown_card(fallback, &card.text);
    }
    DetailCard {
        title: fallback.title,
        lines: card.text.lines().map(str::to_owned).collect(),
        markdown: false,
    }
}

fn detail_kind(detail: &DetailRef) -> &'static str {
    match detail {
        DetailRef::WorldUnit(_) | DetailRef::BattleUnit(_) => "unit",
        DetailRef::Stack(_) => "stack",
        DetailRef::City(_) => "city",
        DetailRef::Item(_) => "item",
    }
}

fn main_rows(request: &ActRequest) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut grouped = Vec::<String>::new();
    let mut research = false;
    let mut cast = false;
    for (index, command) in request.commands.iter().enumerate() {
        match command {
            Command::MoveStack { stack, x, y } if move_hints(request, *x, *y).is_empty() => {
                if !grouped.iter().any(|id| id == stack) {
                    grouped.push(stack.clone());
                    rows.push(Row::Move {
                        stack: stack.clone(),
                        destinations: plain_moves(request, stack),
                    });
                }
            }
            Command::ResearchSpell { .. } => {
                if !research {
                    research = true;
                    rows.push(Row::Research);
                }
            }
            Command::CastSpell { .. } => {
                if !cast {
                    cast = true;
                    rows.push(Row::Cast);
                }
            }
            _ => rows.push(Row::Command(index)),
        }
    }
    rows
}

fn spell_groups(request: &ActRequest, action: SpellAction) -> Vec<SpellGroup> {
    let mut groups = Vec::<SpellGroup>::new();
    for (index, command) in request.commands.iter().enumerate() {
        let (spell, title, description, cost) = match (action, command) {
            (
                SpellAction::Research,
                Command::ResearchSpell {
                    spell,
                    title,
                    description,
                    cost,
                },
            ) => (spell, title, description, cost),
            (
                SpellAction::Cast,
                Command::CastSpell {
                    spell,
                    title,
                    description,
                    cost,
                    ..
                },
            ) => (spell, title, description, cost),
            _ => continue,
        };
        if let Some(group) = groups.iter_mut().find(|group| group.spell == *spell) {
            group.commands.push(index);
        } else {
            groups.push(SpellGroup {
                spell: spell.clone(),
                title: title.clone(),
                description: description.clone(),
                cost: cost.clone(),
                commands: vec![index],
            });
        }
    }
    groups
}

fn cast_targets(request: &ActRequest, spell: &str) -> Vec<usize> {
    request
        .commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| match command {
            Command::CastSpell { spell: id, .. } if id == spell => Some(index),
            _ => None,
        })
        .collect()
}

fn plain_moves(request: &ActRequest, stack: &str) -> Vec<usize> {
    request
        .commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| match command {
            Command::MoveStack { stack: id, x, y }
                if id == stack && move_hints(request, *x, *y).is_empty() =>
            {
                Some(index)
            }
            _ => None,
        })
        .collect()
}

pub fn run(identity: client::AgentIdentity, autoplay: bool, show_map: bool) -> io::Result<()> {
    let lines = Arc::new(Mutex::new(VecDeque::<String>::new()));
    tracing_subscriber::registry()
        .with(LogLayer {
            lines: Arc::clone(&lines),
        })
        .init();

    let (tx, rx) = mpsc::channel();
    let (inspect_tx, inspect_jobs) = mpsc::channel::<client::InspectRequest>();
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
                |request, service| {
                    let (reply, selection) = mpsc::channel();
                    tx.send(Some(Turn { request, reply })).ok()?;
                    loop {
                        service();
                        match selection.recv_timeout(Duration::from_millis(100)) {
                            Ok(index) => return Some(index),
                            Err(mpsc::RecvTimeoutError::Timeout) if !is_stopped() => {}
                            Err(_) => return None,
                        }
                    }
                },
                is_stopped,
                show_notice,
                &inspect_jobs,
            )
        } else {
            client::play_shared(
                identity,
                |snapshot| {
                    let _ = tx.send(snapshot.map(|(request, reply)| Turn { request, reply }));
                },
                is_stopped,
                show_notice,
                &inspect_jobs,
            )
        };
        if let Err(error) = result {
            tracing::error!(%error, "game connection stopped");
        }
    });
    tracing::info!(%address, "connecting to the game");
    let mut app = App::new();
    app.inspect = Some(inspect_tx);
    let mut show_map = show_map;
    let mut last_map_key: Option<u64> = None;
    let result = ratatui::run(|terminal| -> io::Result<()> {
        execute!(terminal.backend_mut(), EnableMouseCapture)?;
        let outcome = (|| -> io::Result<()> {
            loop {
                while let Ok(turn) = rx.try_recv() {
                    if autoplay {
                        if let Some(turn) = turn {
                            app.push(turn);
                        }
                    } else {
                        let suggested = turn
                            .as_ref()
                            .and_then(|turn| gallean_agent::policy::choose(&turn.request).ok())
                            .map(usize::from);
                        app.show(turn, suggested);
                    }
                }
                app.poll_inspect();
                let log = lines
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let notice = pairing_notice
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let mut map_area: Option<Rect> = None;
                terminal.draw(|frame| {
                    map_area = draw(frame, &mut app, &address, &log, autoplay, &notice, show_map);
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
                let key = match event::read()? {
                    Event::Key(key) => key,
                    Event::Mouse(mouse) => {
                        match mouse.kind {
                            MouseEventKind::Down(MouseButton::Left) => {
                                app.click(mouse.column, mouse.row);
                            }
                            MouseEventKind::ScrollUp => {
                                app.scroll_modal(-1);
                            }
                            MouseEventKind::ScrollDown => {
                                app.scroll_modal(1);
                            }
                            _ => {}
                        }
                        continue;
                    }
                    _ => continue,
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
                    KeyCode::BackTab => app.cycle_situation_tab(-1),
                    KeyCode::Tab => app.cycle_situation_tab(1),
                    KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        app.situation_scroll = app.situation_scroll.saturating_sub(1);
                    }
                    KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        app.situation_scroll = app.situation_scroll.saturating_add(1);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if !app.scroll_modal(-1) {
                            app.move_selection(-1);
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if !app.scroll_modal(1) {
                            app.move_selection(1);
                        }
                    }
                    KeyCode::Enter => app.confirm(),
                    KeyCode::Esc | KeyCode::Backspace => {
                        if !app.close_modal() {
                            app.back();
                        }
                    }
                    KeyCode::Char('m') => {
                        show_map = !show_map;
                        last_map_key = None;
                        let _ = terminal.clear();
                    }
                    _ => {}
                }
            }
            Ok(())
        })();
        let _ = execute!(terminal.backend_mut(), DisableMouseCapture);
        outcome
    });
    stopped.store(true, Ordering::Relaxed);
    drop(app);
    let _ = worker.join();
    result
}

fn draw(
    frame: &mut Frame,
    app: &mut App,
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
    draw_situation(frame, situation, app);

    let rows = app.rows();
    let detail = spell_detail(app);
    let (list_area, detail_area) = if detail.is_some() {
        let [list_area, detail_area] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(3)]).areas(commands);
        (list_area, Some(detail_area))
    } else {
        (commands, None)
    };
    let mut list_state =
        ListState::default().with_selected((!rows.is_empty()).then_some(app.selected));
    let items: Vec<ListItem> = app
        .current
        .as_ref()
        .map(|turn| {
            rows.iter()
                .map(|row| ListItem::new(row_label(row, &turn.request)))
                .collect()
        })
        .unwrap_or_default();
    let sheet_title = match &app.picker {
        Some(Picker::Move { stack }) => format!("Move {stack}"),
        Some(Picker::Spells {
            action: SpellAction::Research,
        }) => "Research spell".to_owned(),
        Some(Picker::Spells {
            action: SpellAction::Cast,
        }) => "Cast spell".to_owned(),
        Some(Picker::Targets { spell, .. }) => {
            let title = app.current.as_ref().and_then(|turn| {
                spell_groups(&turn.request, SpellAction::Cast)
                    .into_iter()
                    .find(|group| group.spell == *spell)
                    .map(|group| group.title)
            });
            match title {
                Some(title) => format!("Cast {title}"),
                None => "Cast spell".to_owned(),
            }
        }
        None if autoplay => "Commands".to_owned(),
        None => "Commands (suggestion preselected)".to_owned(),
    };
    frame.render_stateful_widget(
        List::new(items)
            .block(Block::bordered().title(sheet_title))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("> "),
        list_area,
        &mut list_state,
    );
    record_command_hits(app, &rows, list_area, list_state.offset());
    if let (Some(area), Some(detail)) = (detail_area, detail) {
        frame.render_widget(
            Paragraph::new(detail)
                .block(Block::bordered().title("Spell"))
                .wrap(Wrap { trim: false }),
            area,
        );
    }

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
                    .title_bottom(if app.picker.is_some() {
                        "j/k move   enter choose   esc back   m map   q quit"
                    } else {
                        "j/k move   enter choose   m map   q quit"
                    }),
            )
            .wrap(Wrap { trim: false }),
        messages,
    );
    if let Some(card) = app.detail_modal.as_ref() {
        app.modal_hits =
            detail::draw_detail_modal(frame, frame.area(), card, &mut app.modal_scroll);
    }
    map_area
}

fn record_command_hits(app: &mut App, rows: &[Row], list_area: Rect, offset: usize) {
    app.command_hits.clear();
    let Some(turn) = app.current.as_ref() else {
        return;
    };
    let inner = Rect::new(
        list_area.x.saturating_add(1),
        list_area.y.saturating_add(1),
        list_area.width.saturating_sub(2),
        list_area.height.saturating_sub(2),
    );
    let content_x = inner.x + if rows.is_empty() { 0 } else { 2 };
    for (index, row) in rows
        .iter()
        .enumerate()
        .skip(offset)
        .take(usize::from(inner.height))
    {
        let y = inner.y + u16::try_from(index - offset).unwrap_or(0);
        for (range, detail) in row_detail_spans(row, &turn.request) {
            let x = content_x.saturating_add(u16::try_from(range.start).unwrap_or(u16::MAX));
            let width = u16::try_from(range.end - range.start).unwrap_or(0);
            if width > 0 {
                app.command_hits.push((Rect::new(x, y, width, 1), detail));
            }
        }
    }
}

fn row_detail_spans(row: &Row, request: &ActRequest) -> Vec<(std::ops::Range<usize>, DetailRef)> {
    match row {
        Row::Command(index) => {
            let command = &request.commands[*index];
            let text = command_line(command, request);
            let prefix = format!("{index}  ").chars().count();
            command_detail_spans(command, request)
                .into_iter()
                .map(|(range, detail)| {
                    let start = prefix + text[..range.start].chars().count();
                    let end = prefix + text[..range.end].chars().count();
                    (start..end, detail)
                })
                .collect()
        }
        Row::Move { stack, .. } => {
            let start = "move ".chars().count();
            let end = start + stack.chars().count();
            vec![(start..end, DetailRef::Stack(stack.clone()))]
        }
        _ => Vec::new(),
    }
}

fn row_label(row: &Row, request: &ActRequest) -> String {
    match row {
        Row::Command(index) => {
            let command = &request.commands[*index];
            format!("{index}  {}", command_line(command, request))
        }
        Row::Target(index) => cast_target_label(&request.commands[*index]),
        Row::Move { stack, .. } => format!("move {stack}"),
        Row::Research => "research spell".to_owned(),
        Row::Cast => "cast spell".to_owned(),
        Row::Spell { action, spell } => match spell_groups(request, *action)
            .into_iter()
            .find(|group| group.spell == *spell)
        {
            Some(group) if group.cost.is_empty() => group.title,
            Some(group) => format!("{} - {}", group.title, group.cost),
            None => spell.clone(),
        },
    }
}

fn cast_target_label(command: &Command) -> String {
    match command {
        Command::CastSpell {
            x: Some(x),
            y: Some(y),
            affects,
            ..
        } if !affects.is_empty() => format!("{x},{y} ({affects})"),
        Command::CastSpell {
            x: Some(x),
            y: Some(y),
            ..
        } => format!("{x},{y}"),
        Command::CastSpell { .. } => "cast".to_owned(),
        other => other.to_string(),
    }
}

fn spell_detail(app: &App) -> Option<String> {
    let turn = app.current.as_ref()?;
    let rows = app.rows();
    let Row::Spell { action, spell } = rows.get(app.selected)? else {
        return None;
    };
    let description = spell_groups(&turn.request, *action)
        .into_iter()
        .find(|group| group.spell == *spell)?
        .description;
    (!description.is_empty()).then_some(description)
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

fn draw_situation(frame: &mut Frame, area: Rect, app: &mut App) {
    let tabs = app.situation_tabs();
    let selected = app.situation_tab_index();
    app.situation_tab = tabs[selected];
    let block = Block::bordered().title("Situation (Tab · Shift+↑/↓)");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let [tab_bar, viewport] = Layout::vertical([
        Constraint::Length(u16::from(tabs.len() > 1 && inner.height > 1)),
        Constraint::Fill(1),
    ])
    .areas(inner);
    app.tab_hits.clear();
    app.situation_hits.clear();
    if !tab_bar.is_empty() {
        let separator = " | ";
        let width = tabs.iter().map(|tab| tab.title().len()).sum::<usize>()
            + separator.len() * (tabs.len() - 1);
        let (visible, active) = if width <= usize::from(tab_bar.width) {
            let mut x = tab_bar.x;
            for tab in tabs.iter() {
                let title_width = u16::try_from(tab.title().len()).unwrap_or(u16::MAX);
                let right = tab_bar.x.saturating_add(tab_bar.width);
                let visible_width = title_width.min(right.saturating_sub(x));
                if visible_width > 0 {
                    app.tab_hits
                        .push((Rect::new(x, tab_bar.y, visible_width, 1), *tab));
                }
                x = x.saturating_add(title_width + separator.len() as u16);
            }
            (tabs, selected)
        } else {
            (&tabs[selected..=selected], 0)
        };
        frame.render_widget(
            Tabs::new(visible.iter().map(|tab| tab.title()))
                .select(active)
                .padding("", "")
                .divider(separator)
                .highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
            tab_bar,
        );
    }

    let request = app.current.as_ref().map(|turn| &turn.request);
    let index = request.map(detail_index).unwrap_or_default();
    let text = situation_text(request, app.situation_tab);
    let lines = situation::wrapped_lines(&text, usize::from(viewport.width), &index);
    if !viewport.is_empty() {
        let max_scroll = lines.len().saturating_sub(usize::from(viewport.height));
        app.situation_scroll = app
            .situation_scroll
            .min(u16::try_from(max_scroll).unwrap_or(u16::MAX));
    }
    let scroll = usize::from(app.situation_scroll);
    for (row, (_, unit)) in lines
        .iter()
        .enumerate()
        .skip(scroll)
        .take(usize::from(viewport.height))
    {
        if let Some(unit) = unit {
            let y = viewport.y + u16::try_from(row - scroll).unwrap_or(0);
            app.situation_hits
                .push((Rect::new(viewport.x, y, viewport.width, 1), unit.clone()));
        }
    }
    let paragraph = Paragraph::new(
        lines
            .iter()
            .skip(scroll)
            .map(|(line, _)| Line::from(line.as_str()))
            .collect::<Vec<_>>(),
    );
    frame.render_widget(paragraph, viewport);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::prompt::decision_prompt;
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
            income: None,
            objective: None,
            journal: JournalView::empty(),
            goals: vec![],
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
    fn situation_tabs_filter_the_snapshot() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let request = Some(&turn.request);
        let stacks = situation_text(request, SituationTab::Stacks);
        assert!(stacks.contains("you s @ 4,5 move 6"));
        assert!(!stacks.contains("gold 3"));
        let overview = situation_text(request, SituationTab::Overview);
        assert!(overview.contains("gold 3"));
        assert!(!overview.contains("you s @ 4,5 move 6"));

        let mut app = App::new();
        app.push(turn);
        app.situation_scroll = 5;
        app.cycle_situation_tab(-1);
        assert_eq!(app.situation_tab, SituationTab::Stacks);
        assert_eq!(app.situation_scroll, 0);
        app.cycle_situation_tab(1);
        assert_eq!(app.situation_tab, SituationTab::All);
    }

    #[test]
    fn clicking_a_situation_tab_selects_it() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let mut app = App::new();
        app.push(turn);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
        terminal
            .draw(|frame| {
                draw_situation(frame, frame.area(), &mut app);
            })
            .unwrap();
        assert_eq!(
            app.tab_hits.iter().map(|(_, tab)| *tab).collect::<Vec<_>>(),
            vec![
                SituationTab::All,
                SituationTab::Overview,
                SituationTab::Cities,
                SituationTab::Sites,
                SituationTab::Stacks
            ]
        );

        let cities = app
            .tab_hits
            .iter()
            .find(|(_, tab)| *tab == SituationTab::Cities)
            .map(|(rect, _)| *rect)
            .unwrap();
        app.situation_scroll = 4;
        app.click_situation_tab(cities.x + 2, cities.y);
        assert_eq!(app.situation_tab, SituationTab::Cities);
        assert_eq!(app.situation_scroll, 0);

        app.click_situation_tab(cities.x + cities.width + 1, cities.y);
        assert_eq!(app.situation_tab, SituationTab::Cities);

        let stacks = app
            .tab_hits
            .iter()
            .find(|(_, tab)| *tab == SituationTab::Stacks)
            .map(|(rect, _)| *rect)
            .unwrap();
        app.click_situation_tab(stacks.x, stacks.y + 1);
        assert_eq!(app.situation_tab, SituationTab::Cities);
    }

    #[test]
    fn decision_prompt_lists_actions_without_the_map_grid() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let mut request = turn.request;
        request.map = Some(gallean_agent::protocol::MapView {
            width: 1,
            height: 1,
            rows: vec!["HIDDEN_TERRAIN".into()],
        });
        request.objective = Some("Hold the pass".into());
        request.journal = JournalView {
            title: "The Pass".into(),
            briefing: "Winter is coming.".into(),
            entries: vec![JournalEntry {
                turn: 3,
                speaker: "Squire".into(),
                emote: String::new(),
                text: "The road is clear.".into(),
            }],
        };
        request.goals = vec![MapGoalView {
            kind: "stack".into(),
            id: "e".into(),
            name: String::new(),
            x: 8,
            y: 9,
            width: 1,
            height: 1,
        }];
        let prompt = decision_prompt(&request, &[], &[]);
        assert!(prompt.contains(DECISION_INSTRUCTIONS), "{prompt}");
        assert!(
            !prompt.contains("Reply with only the action number"),
            "{prompt}"
        );
        assert!(prompt.contains("0. end turn"), "{prompt}");
        assert!(prompt.contains("you s @ 4,5 move 6"), "{prompt}");
        assert!(prompt.contains("objective: Hold the pass"), "{prompt}");
        assert!(prompt.contains("journal: The Pass"), "{prompt}");
        assert!(prompt.contains("  Winter is coming."), "{prompt}");
        assert!(
            prompt.contains("  turn 3 Squire: The road is clear."),
            "{prompt}"
        );
        assert!(prompt.contains("goals:"), "{prompt}");
        assert!(prompt.contains("  stack e @ 8,9 1x1"), "{prompt}");
        assert!(!prompt.contains("HIDDEN_TERRAIN"), "{prompt}");
    }

    #[test]
    fn decision_prompts_choose_a_kind_then_the_exact_action() {
        let mut request = request(vec![
            Command::MoveStack {
                stack: "s".into(),
                x: 9,
                y: 8,
            },
            Command::Build {
                building: "temple".into(),
                title: "Temple".into(),
                cost: "100 gold".into(),
            },
            Command::EndTurn,
            Command::CastSpell {
                spell: "fire".into(),
                title: "Fireball".into(),
                description: "Burns one tile.".into(),
                cost: "10 mana".into(),
                x: Some(1),
                y: Some(2),
                affects: String::new(),
            },
            Command::CastSpell {
                spell: "fire".into(),
                title: "Fireball".into(),
                description: "Burns one tile.".into(),
                cost: "10 mana".into(),
                x: Some(3),
                y: Some(4),
                affects: String::new(),
            },
        ]);
        request.objective = Some("Hold the pass".into());
        let groups = crate::decision::group_actions(&request);
        assert_eq!(
            groups.iter().map(|group| group.id).collect::<Vec<_>>(),
            vec!["move", "build", "end", "cast"]
        );
        let kinds: Vec<(String, String)> = groups
            .iter()
            .map(|group| {
                (
                    group.id.to_owned(),
                    format!("{} 1 legal actions.", group.blurb),
                )
            })
            .collect();
        let kind_prompt = decision_kind_prompt(&request, &[], &kinds);
        assert!(kind_prompt.contains(KIND_INSTRUCTIONS), "{kind_prompt}");
        assert!(
            kind_prompt.contains("objective: Hold the pass"),
            "{kind_prompt}"
        );
        assert!(kind_prompt.contains("\nKinds:\nmove."), "{kind_prompt}");
        assert!(kind_prompt.contains("build."), "{kind_prompt}");
        assert!(!kind_prompt.contains("move s to 9,8"), "{kind_prompt}");
        assert!(!kind_prompt.contains("you s @ 4,5"), "{kind_prompt}");
        assert!(kind_prompt.find("move.").unwrap() < kind_prompt.find("cast.").unwrap());

        let cast = groups.iter().find(|group| group.id == "cast").unwrap();
        let actions: Vec<(u16, String)> = cast
            .indexes
            .iter()
            .zip(cast.lines.iter())
            .map(|(index, line)| (*index, line.clone()))
            .collect();
        let facts = vec!["Fireball: Burns one tile. Cost 10 mana.".to_owned()];
        let action_prompt = decision_action_prompt(
            &request,
            &[],
            &[gallean_agent::memory::TurnNote {
                turn: 2,
                action: "0. end turn".into(),
            }],
            cast.id,
            cast.blurb,
            &actions,
            &facts,
        );
        assert!(
            action_prompt.contains("This turn already chose cast: Cast a spell."),
            "{action_prompt}"
        );
        assert!(
            action_prompt.contains("you s @ 4,5 move 6"),
            "{action_prompt}"
        );
        assert!(
            action_prompt.contains("Fireball: Burns one tile. Cost 10 mana."),
            "{action_prompt}"
        );
        assert_eq!(
            action_prompt
                .matches("Fireball: Burns one tile. Cost 10 mana.")
                .count(),
            1,
            "{action_prompt}"
        );
        assert!(
            action_prompt.contains("3. cast Fireball (fire) at 1,2"),
            "{action_prompt}"
        );
        assert!(
            action_prompt.contains("4. cast Fireball (fire) at 3,4"),
            "{action_prompt}"
        );
        assert!(!action_prompt.contains("build Temple"), "{action_prompt}");
        assert!(!action_prompt.contains("\n2. end turn"), "{action_prompt}");
        let earlier = action_prompt.find("Earlier actions").unwrap();
        let actions_at = action_prompt.find("\nActions:").unwrap();
        assert!(earlier < actions_at, "{action_prompt}");
    }

    #[test]
    fn decision_prompt_puts_game_cards_ahead_of_the_actions() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let cards = vec![gallean_agent::protocol::Inspected {
            kind: "unit".into(),
            id: "hero".into(),
            text: "Squire level 1 hp 40/40\nArmor 5".into(),
        }];
        let prompt = decision_prompt(&turn.request, &cards, &[]);
        let history = decision_prompt(
            &turn.request,
            &[],
            &[gallean_agent::memory::TurnNote {
                turn: 2,
                action: "0. end turn".into(),
            }],
        );
        let earlier = history.find("Earlier actions").expect("history");
        let actions = history.find("\nActions:").expect("actions");
        assert!(earlier < actions, "{history}");
        assert!(history.contains("turn 2: 0. end turn"), "{history}");
        let details = prompt.find("Details from the game").expect("details");
        let actions = prompt.find("\nActions:").expect("actions");
        assert!(details < actions, "{prompt}");
        assert!(
            prompt.contains("unit hero:\nSquire level 1 hp 40/40\nArmor 5"),
            "{prompt}"
        );
    }

    #[test]
    fn situation_lists_the_stacks_used_to_choose() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let text = situation_text(Some(&turn.request), SituationTab::All);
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
                        line: Some(0),
                        flank: Some(1),
                    },
                    UnitView {
                        id: "u2".into(),
                        definition: "guard".into(),
                        hp: 0,
                        max_hp: 100,
                        level: 1,
                        line: None,
                        flank: None,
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
                    line: None,
                    flank: None,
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
                line: None,
                flank: None,
            }],
        });
        let text = situation_text(Some(&request), SituationTab::All);
        assert!(text.contains("buildings: Temple"), "{text}");
        assert!(
            text.contains("city cap Capital @ 4,4 entrance 5,5 you"),
            "{text}"
        );
        assert!(!text.contains("unit u1 soldier"), "{text}");
        assert!(!text.contains("unit u2 guard"), "{text}");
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
        let text = situation_text(Some(&request), SituationTab::All);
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
        let text = situation_text(Some(&request), SituationTab::All);
        assert!(text.contains("reward:"), "{text}");
        assert!(text.contains("  You are victorious!"), "{text}");
        assert!(text.contains("  Gold 40"), "{text}");
    }

    #[test]
    fn annotates_moves_with_target_activity() {
        let mut request = request(vec![
            Command::MoveStack {
                stack: "s".into(),
                x: 6,
                y: 6,
            },
            Command::MoveStack {
                stack: "s".into(),
                x: 7,
                y: 7,
            },
            Command::MoveStack {
                stack: "s".into(),
                x: 8,
                y: 8,
            },
            Command::MoveStack {
                stack: "s".into(),
                x: 9,
                y: 9,
            },
        ]);
        request.stacks.push(StackView {
            id: "e".into(),
            owner: 2,
            x: 6,
            y: 6,
            movement: 3,
            own: false,
            units: vec![],
        });
        request.objects = vec![
            MapObjectView {
                id: "cap".into(),
                kind: "capital".into(),
                name: "Capital".into(),
                own: true,
                x: 5,
                y: 5,
                entrance_x: 7,
                entrance_y: 7,
            },
            MapObjectView {
                id: "m".into(),
                kind: "merchant".into(),
                name: "Merchant".into(),
                own: false,
                x: 6,
                y: 6,
                entrance_x: 8,
                entrance_y: 8,
            },
            MapObjectView {
                id: "b1".into(),
                kind: "bag".into(),
                name: "Empty Bag".into(),
                own: false,
                x: 9,
                y: 9,
                entrance_x: 9,
                entrance_y: 9,
            },
        ];
        assert!(command_line(&request.commands[0], &request).contains("(attack enemy e)"));
        assert!(command_line(&request.commands[1], &request).contains("(city Capital)"));
        assert!(command_line(&request.commands[2], &request).contains("(visit merchant Merchant)"));
        assert!(command_line(&request.commands[3], &request).contains("(empty chest b1)"));
    }

    #[test]
    fn move_keeps_points_of_interest_and_picks_a_tile_second() {
        let mut request = request(vec![
            Command::EndTurn,
            Command::MoveStack {
                stack: "s".into(),
                x: 1,
                y: 1,
            },
            Command::MoveStack {
                stack: "s".into(),
                x: 6,
                y: 6,
            },
            Command::MoveStack {
                stack: "s".into(),
                x: 2,
                y: 2,
            },
        ]);
        request.stacks.push(StackView {
            id: "e".into(),
            owner: 2,
            x: 6,
            y: 6,
            movement: 3,
            own: false,
            units: vec![],
        });
        let rows = main_rows(&request);
        assert!(matches!(rows[0], Row::Command(0)));
        assert!(matches!(
            &rows[1],
            Row::Move { stack, destinations } if stack == "s" && destinations == &vec![1, 3]
        ));
        assert!(matches!(rows[2], Row::Command(2)));
        assert_eq!(row_label(&rows[1], &request), "move s");
        assert!(row_label(&rows[2], &request).contains("attack enemy e"));

        let (reply, rx) = mpsc::channel();
        let mut app = App::new();
        app.push(Turn { request, reply });
        app.move_selection(1);
        app.confirm();
        assert!(rx.try_recv().is_err());
        assert!(matches!(app.picker, Some(Picker::Move { ref stack }) if stack == "s"));
        app.move_selection(1);
        app.confirm();
        assert_eq!(rx.recv().unwrap(), 3);
    }

    #[test]
    fn move_point_of_interest_sends_immediately_and_esc_returns() {
        let mut request = request(vec![
            Command::MoveStack {
                stack: "s".into(),
                x: 1,
                y: 1,
            },
            Command::MoveStack {
                stack: "s".into(),
                x: 6,
                y: 6,
            },
        ]);
        request.stacks.push(StackView {
            id: "e".into(),
            owner: 2,
            x: 6,
            y: 6,
            movement: 0,
            own: false,
            units: vec![],
        });
        let (reply, rx) = mpsc::channel();
        let mut app = App::new();
        app.push(Turn { request, reply });
        app.confirm();
        assert!(rx.try_recv().is_err());
        app.back();
        assert!(app.picker.is_none());
        assert_eq!(app.selected, 0);
        app.move_selection(1);
        app.confirm();
        assert_eq!(rx.recv().unwrap(), 1);
    }

    fn spell_request() -> ActRequest {
        request(vec![
            Command::EndTurn,
            Command::ResearchSpell {
                spell: "learn".into(),
                title: "Restoration".into(),
                description: "Restores movement".into(),
                cost: "200 gold".into(),
            },
            Command::CastSpell {
                spell: "veil".into(),
                title: "Veil".into(),
                description: "Covers the land".into(),
                cost: "0 gold".into(),
                x: Some(0),
                y: Some(0),
                affects: "own stack s".into(),
            },
            Command::CastSpell {
                spell: "veil".into(),
                title: "Veil".into(),
                description: "Covers the land".into(),
                cost: "0 gold".into(),
                x: Some(2),
                y: Some(2),
                affects: "enemy stack e".into(),
            },
            Command::CastSpell {
                spell: "mist".into(),
                title: "Mist".into(),
                description: "The whole land".into(),
                cost: "0 gold".into(),
                x: None,
                y: None,
                affects: String::new(),
            },
        ])
    }

    #[test]
    fn spells_are_chosen_in_steps_and_targets_name_who_is_hit() {
        let request = spell_request();
        let rows = main_rows(&request);
        assert!(matches!(rows[0], Row::Command(0)));
        assert!(matches!(rows[1], Row::Research));
        assert!(matches!(rows[2], Row::Cast));
        assert_eq!(rows.len(), 3);
        assert_eq!(row_label(&rows[1], &request), "research spell");
        assert_eq!(row_label(&rows[2], &request), "cast spell");

        let (reply, research_reply) = mpsc::channel();
        let mut app = App::new();
        app.show(Some(Turn { request, reply }), Some(1));
        assert!(app.picker.is_none());
        assert_eq!(app.selected, 1);
        app.confirm();
        assert!(research_reply.try_recv().is_err());
        assert_eq!(spell_detail(&app).as_deref(), Some("Restores movement"));
        assert_eq!(
            row_label(
                &app.rows()[app.selected],
                &app.current.as_ref().unwrap().request
            ),
            "Restoration - 200 gold"
        );
        app.confirm();
        assert_eq!(research_reply.recv().unwrap(), 1);

        let request = spell_request();
        let (reply, cast_reply) = mpsc::channel();
        let mut app = App::new();
        app.show(
            Some(Turn {
                request: request.clone(),
                reply,
            }),
            Some(3),
        );
        assert_eq!(app.selected, 2);
        app.confirm();
        assert!(cast_reply.try_recv().is_err());
        assert_eq!(spell_detail(&app).as_deref(), Some("Covers the land"));
        app.confirm();
        assert_eq!(
            row_label(
                &app.rows()[app.selected],
                &app.current.as_ref().unwrap().request
            ),
            "2,2 (enemy stack e)"
        );
        app.back();
        assert_eq!(spell_detail(&app).as_deref(), Some("Covers the land"));
        assert!(cast_reply.try_recv().is_err());
        app.back();
        assert!(app.picker.is_none());
        assert_eq!(app.selected, 2);
        app.confirm();
        app.confirm();
        app.confirm();
        assert_eq!(cast_reply.recv().unwrap(), 3);

        let (reply, global_reply) = mpsc::channel();
        let mut app = App::new();
        app.show(Some(Turn { request, reply }), None);
        app.selected = 2;
        app.confirm();
        app.move_selection(1);
        assert_eq!(spell_detail(&app).as_deref(), Some("The whole land"));
        app.confirm();
        assert_eq!(
            row_label(&app.rows()[0], &app.current.as_ref().unwrap().request),
            "cast"
        );
        app.confirm();
        assert_eq!(global_reply.recv().unwrap(), 4);
    }

    #[test]
    fn situation_lists_turn_income() {
        let (turn, _reply) = turn(vec![Command::Confirm]);
        let mut request = turn.request;
        request.income = Some(TurnIncomeView {
            turn: 7,
            gold: 120,
            death_mana: 3,
            rune_mana: 0,
            life_mana: 5,
            infernal_mana: 0,
            grove_mana: 1,
        });
        let text = situation_text(Some(&request), SituationTab::All);
        assert!(
            text.contains("income:\n  turn 7: 120 gold, 5 life mana, 3 death mana, 1 grove mana"),
            "{text}"
        );
        assert_eq!(gallean_agent::policy::choose(&request).unwrap(), 0);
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
        let text = situation_text(Some(&request), SituationTab::All);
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
        let text = situation_text(Some(&request), SituationTab::All);
        assert!(text.contains("dialog:"), "{text}");
        assert!(text.contains("  Squire: Greetings, milord."), "{text}");
        assert!(text.contains("    The barrows stir."), "{text}");
        assert_eq!(gallean_agent::policy::choose(&request).unwrap(), 0);
    }

    #[test]
    fn clicking_a_city_and_stack_opens_their_detail_modal() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let mut request = turn.request;
        request.cities = vec![CityView {
            id: "cap".into(),
            name: "Capital".into(),
            owner: 1,
            x: 4,
            y: 4,
            entrance_x: 5,
            entrance_y: 5,
            own: true,
            units: vec![UnitView {
                id: "u1".into(),
                definition: "soldier".into(),
                hp: 30,
                max_hp: 100,
                level: 2,
                line: Some(0),
                flank: Some(1),
            }],
        }];
        let (reply, _unused) = mpsc::channel();
        let mut app = App::new();
        let (inspect_tx, inspect_rx) = mpsc::channel();
        app.inspect = Some(inspect_tx);
        app.push(Turn { request, reply });
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
        let log = VecDeque::new();
        terminal
            .draw(|frame| {
                draw(frame, &mut app, "addr", &log, false, "", false);
            })
            .unwrap();

        let city = app
            .situation_hits
            .iter()
            .find(|(_, detail)| *detail == DetailRef::City("cap".into()))
            .map(|(rect, _)| *rect)
            .expect("city hit");
        app.click(city.x + 2, city.y);
        let request = inspect_rx.try_recv().expect("city inspect");
        assert_eq!(
            request.target,
            gallean_agent::protobuf::InspectTarget::City("cap".into())
        );
        assert_eq!(app.detail_modal.as_ref().unwrap().title, "Capital");
        assert!(app
            .detail_modal
            .as_ref()
            .unwrap()
            .lines
            .contains(&"  unit u1 soldier front center hp 30/100 lvl 2".to_owned()));
        request
            .reply
            .send(vec![Inspected {
                kind: "city".into(),
                id: "cap".into(),
                text: "Capital\ncity level 1\ngarrison units:\n  unit u1 soldier front center hp 30/100 lvl 2\ncity inventory:\n  item i1: Potion (Healing potion)".into(),
            }])
            .unwrap();
        app.poll_inspect();
        let lines = &app.detail_modal.as_ref().unwrap().lines;
        assert!(lines.contains(&"city level 1".to_owned()));
        assert!(lines.contains(&"  item i1: Potion (Healing potion)".to_owned()));
        assert!(app.close_modal());

        let stack = app
            .situation_hits
            .iter()
            .find(|(_, detail)| *detail == DetailRef::Stack("s".into()))
            .map(|(rect, _)| *rect)
            .expect("stack hit");
        app.click(stack.x + 2, stack.y);
        let request = inspect_rx.try_recv().expect("stack inspect");
        assert_eq!(
            request.target,
            gallean_agent::protobuf::InspectTarget::Stack("s".into())
        );
        let card = app.detail_modal.as_ref().unwrap();
        assert_eq!(card.title, "stack s");
        assert!(card.lines.contains(&"id: s".to_owned()));
        assert!(card.lines.contains(&"movement: 6".to_owned()));
        request
            .reply
            .send(vec![Inspected {
                kind: "stack".into(),
                id: "s".into(),
                text: "stack s\nHero's party\ninventory:\n  item i2: Sword (Weapon)".into(),
            }])
            .unwrap();
        app.poll_inspect();
        assert!(app
            .detail_modal
            .as_ref()
            .unwrap()
            .lines
            .contains(&"  item i2: Sword (Weapon)".to_owned()));
    }

    #[test]
    fn clicking_an_item_in_inventory_opens_markdown_item_modal() {
        let (turn, _reply) = turn(vec![Command::TransferItem {
            item: "potion".into(),
            title: "Healing Potion".into(),
            source: gallean_agent::protocol::UnitGroup::City("cap".into()),
            target: gallean_agent::protocol::UnitGroup::Stack("s".into()),
        }]);
        let mut request = turn.request;
        request.cities = vec![CityView {
            id: "cap".into(),
            name: "Capital".into(),
            owner: 1,
            x: 4,
            y: 4,
            entrance_x: 5,
            entrance_y: 5,
            own: true,
            units: vec![],
        }];
        let (reply, _unused) = mpsc::channel();
        let mut app = App::new();
        let (inspect_tx, inspect_rx) = mpsc::channel();
        app.inspect = Some(inspect_tx);
        app.push(Turn { request, reply });
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
        let log = VecDeque::new();
        let mut redraw = |app: &mut App| {
            terminal
                .draw(|frame| {
                    draw(frame, app, "addr", &log, false, "", false);
                })
                .unwrap();
        };
        redraw(&mut app);
        let city = app
            .situation_hits
            .iter()
            .find(|(_, detail)| *detail == DetailRef::City("cap".into()))
            .map(|(rect, _)| *rect)
            .expect("city hit");
        app.click(city.x + 2, city.y);
        let city_inspect = inspect_rx.try_recv().expect("city inspect");
        city_inspect
            .reply
            .send(vec![Inspected {
                kind: "city".into(),
                id: "cap".into(),
                text: "Capital\ncity level 1\ncity inventory:\n  item potion: Healing Potion (Healing potion)"
                    .into(),
            }])
            .unwrap();
        app.poll_inspect();
        redraw(&mut app);
        let item = app
            .modal_hits
            .iter()
            .find(|(_, detail)| *detail == DetailRef::Item("potion".into()))
            .map(|(rect, _)| *rect)
            .expect("item hit in modal");
        app.click(item.x + 2, item.y);
        let item_inspect = inspect_rx.try_recv().expect("item inspect");
        assert_eq!(
            item_inspect.target,
            gallean_agent::protobuf::InspectTarget::Item("potion".into())
        );
        assert_eq!(app.detail_modal.as_ref().unwrap().title, "Healing Potion");
        item_inspect
            .reply
            .send(vec![Inspected {
                kind: "item".into(),
                id: "potion".into(),
                text: "Healing Potion (Healing potion)\nRestores 30 hit points.\nArmor +5\nplace inventory"
                    .into(),
            }])
            .unwrap();
        app.poll_inspect();
        let card = app.detail_modal.as_ref().unwrap();
        assert!(card.markdown);
        let markdown = card.lines.join("\n");
        assert!(markdown.contains("# Healing Potion"), "{markdown}");
        assert!(markdown.contains("*Healing potion*"), "{markdown}");
        assert!(markdown.contains("Restores 30 hit points."), "{markdown}");
        assert!(markdown.contains("- Armor +5"), "{markdown}");
        assert!(markdown.contains("place: inventory"), "{markdown}");
    }

    #[test]
    fn clicking_a_unit_identifier_opens_its_detail_modal() {
        let (turn, _reply) = turn(vec![Command::HealUnit {
            unit: "u1".into(),
            group: gallean_agent::protocol::UnitGroup::City("cap".into()),
        }]);
        let mut request = turn.request;
        request.stacks[0].units = vec![UnitView {
            id: "u1".into(),
            definition: "soldier".into(),
            hp: 30,
            max_hp: 100,
            level: 2,
            line: Some(0),
            flank: Some(1),
        }];
        let (reply, _unused) = mpsc::channel();
        let mut app = App::new();
        app.push(Turn { request, reply });
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
        let log = VecDeque::new();
        terminal
            .draw(|frame| {
                draw(frame, &mut app, "addr", &log, false, "", false);
            })
            .unwrap();

        let situation = app
            .situation_hits
            .iter()
            .find(|(_, unit)| *unit == DetailRef::WorldUnit("u1".into()))
            .map(|(rect, _)| *rect)
            .expect("situation unit hit");
        app.click(situation.x + 2, situation.y);
        let card = app.detail_modal.as_ref().expect("unit modal");
        assert_eq!(card.title, "soldier");
        assert!(card.lines.contains(&"id: u1".to_owned()));
        assert!(card.lines.contains(&"health: 30 / 100".to_owned()));
        assert!(card.lines.contains(&"formation: front center".to_owned()));
        assert!(card.lines.contains(&"location: stack s".to_owned()));
        app.click(0, 0);
        assert!(app.detail_modal.is_none());

        let command = app
            .command_hits
            .iter()
            .find(|(_, unit)| *unit == DetailRef::WorldUnit("u1".into()))
            .map(|(rect, _)| *rect)
            .expect("command unit hit");
        app.click(command.x, command.y);
        assert!(app.detail_modal.is_some());
        assert!(app.close_modal());
        assert!(app.detail_modal.is_none());
    }

    #[test]
    fn detail_modal_uses_the_game_inspection_card() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let mut request = turn.request;
        request.stacks[0].units = vec![UnitView {
            id: "u1".into(),
            definition: "soldier".into(),
            hp: 30,
            max_hp: 100,
            level: 2,
            line: Some(0),
            flank: Some(1),
        }];
        let (reply, _unused) = mpsc::channel();
        let mut app = App::new();
        let (inspect_tx, inspect_rx) = mpsc::channel();
        app.inspect = Some(inspect_tx);
        app.push(Turn { request, reply });
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
        let log = VecDeque::new();
        terminal
            .draw(|frame| {
                draw(frame, &mut app, "addr", &log, false, "", false);
            })
            .unwrap();
        let situation = app
            .situation_hits
            .iter()
            .find(|(_, unit)| *unit == DetailRef::WorldUnit("u1".into()))
            .map(|(rect, _)| *rect)
            .expect("situation unit hit");
        app.click(situation.x + 2, situation.y);
        let request = inspect_rx.try_recv().expect("inspect request");
        assert_eq!(
            request.target,
            gallean_agent::protobuf::InspectTarget::Unit("u1".into())
        );
        assert_eq!(
            app.detail_modal.as_ref().unwrap().lines,
            vec![
                "id: u1".to_owned(),
                "level: 2".to_owned(),
                "health: 30 / 100".to_owned(),
                "formation: front center".to_owned(),
                "location: stack s".to_owned(),
            ]
        );
        request
            .reply
            .send(vec![Inspected {
                kind: "unit".into(),
                id: "u1".into(),
                text: "soldier level 2 hp 30/100\nBrave fighter.\narmor 0 (+50)\naccuracy 80%"
                    .into(),
            }])
            .unwrap();
        app.poll_inspect();
        let card = app.detail_modal.as_ref().unwrap();
        assert_eq!(card.title, "soldier");
        assert!(card.lines.contains(&"Brave fighter.".to_owned()));
        assert!(card.lines.contains(&"armor 0 (+50)".to_owned()));
        assert!(card.lines.contains(&"accuracy 80%".to_owned()));
        app.click(0, 0);
        assert!(app.detail_modal.is_none());
    }

    #[test]
    fn battle_command_targets_open_their_own_detail_modal() {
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
            income: None,
            objective: None,
            journal: JournalView::empty(),
            goals: vec![],
            battle_units: vec![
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
            ],
            commands: vec![Command::AttackUnit {
                attacker: 1,
                target: 2,
            }],
        };
        let (reply, _unused) = mpsc::channel();
        let mut app = App::new();
        app.push(Turn { request, reply });
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
        let log = VecDeque::new();
        terminal
            .draw(|frame| {
                draw(frame, &mut app, "addr", &log, false, "", false);
            })
            .unwrap();

        let label = {
            let turn = app.current.as_ref().unwrap();
            row_label(&app.rows()[0], &turn.request)
        };
        assert!(label.contains("attack 1 -> 2"), "{label}");
        let attacker = app
            .command_hits
            .iter()
            .find(|(_, unit)| *unit == DetailRef::BattleUnit(1))
            .map(|(rect, _)| *rect)
            .expect("attacker hit");
        let command_row = app
            .command_hits
            .iter()
            .find(|(_, unit)| *unit == DetailRef::BattleUnit(2))
            .map(|(rect, _)| *rect)
            .expect("target hit");
        assert!(attacker.x < command_row.x);
        app.click(command_row.x, command_row.y);
        let card = app.detail_modal.as_ref().expect("unit modal");
        assert_eq!(card.title, "raider");
        assert!(card.lines.contains(&"side: defender (enemy)".to_owned()));
        assert!(card
            .lines
            .contains(&"attack: Damage: All units 6 (All)".to_owned()));
        assert!(app.close_modal());

        let situation = app
            .situation_hits
            .iter()
            .find(|(_, unit)| *unit == DetailRef::BattleUnit(1))
            .map(|(rect, _)| *rect)
            .expect("situation battle hit");
        app.click(situation.x + 2, situation.y);
        assert_eq!(app.detail_modal.as_ref().unwrap().title, "fighter");
        assert!(app.close_modal());

        let _situation = app
            .situation_hits
            .iter()
            .find(|(_, unit)| *unit == DetailRef::BattleUnit(2))
            .map(|(rect, _)| *rect)
            .expect("situation enemy hit");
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
            income: None,
            objective: None,
            journal: JournalView::empty(),
            goals: vec![],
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
        let text = situation_text(Some(&request), SituationTab::All);
        assert!(text.contains("current unit 1 at front bottom"), "{text}");
        let ours =
            text.find("you #1 attacker front bottom hp 40/60  Damage: One adjacent cell 1 (Melee)");
        let enemy = text.find("enemy #2 defender back center hp 10/30  Damage: All units 6 (All)");
        assert!(ours.is_some() && enemy.is_some() && ours < enemy, "{text}");
    }
}

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::client;
use gallean_agent::protocol::{ActRequest, BattleUnitView, Phase, StackView};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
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
            terminal.draw(|frame| draw(frame, &app, &address, &log, autoplay, &notice))?;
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
) {
    let [header, situation, commands, messages] = Layout::vertical([
        Constraint::Length(if notice.is_empty() { 1 } else { 3 }),
        Constraint::Fill(1),
        Constraint::Min(5),
        Constraint::Length(6),
    ])
    .areas(frame.area());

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
                    .title_bottom("j/k move   enter choose   q quit"),
            )
            .wrap(Wrap { trim: false }),
        messages,
    );
}

fn situation_text(request: Option<&ActRequest>) -> String {
    let Some(request) = request else {
        return "Waiting for a playable world or battle turn.".to_owned();
    };
    let mut lines = vec![resources(request)];
    match request.phase {
        Phase::World => lines.extend(request.stacks.iter().map(stack_line)),
        Phase::Battle => {
            if let Some(unit) = request.battle_unit {
                lines.push(format!("current unit {unit}"));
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
        "{side} #{} {} hp {}/{}  {}",
        unit.id, unit.side, unit.hp, unit.max_hp, unit.attack
    )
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
            battle_units: vec![
                BattleUnitView {
                    id: 2,
                    side: Side::Defender,
                    own: false,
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
        let ours = text.find("you #1 attacker hp 40/60  Damage: One adjacent cell 1 (Melee)");
        let enemy = text.find("enemy #2 defender hp 10/30  Damage: All units 6 (All)");
        assert!(ours.is_some() && enemy.is_some() && ours < enemy, "{text}");
    }
}

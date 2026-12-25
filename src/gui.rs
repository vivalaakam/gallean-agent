//! Desktop window for the command list and the decision prompt.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use gallean_agent::protocol::{ActRequest, Inspected, LogSource, Phase};
use gpui_kit::component::accordion::Accordion;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::stepper::{Stepper, StepperItem};
use gpui_kit::component::text::markdown;
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tracing_subscriber::prelude::*;

use crate::app::log::LogLayer;
use crate::app::App;
use crate::client::{self, InspectRequest};
use crate::decision::{
    action_question_for, ask_chat, ask_model, match_action, match_kind, next_question, ChatMessage,
    NextQuestion, MAX_CHAT_MESSAGE_CHARS, MAX_CHAT_TURNS,
};
use gallean_agent::game_log::GameLog;

struct Incoming {
    request: ActRequest,
    reply: Sender<u16>,
    play_id: Option<uuid::Uuid>,
}

enum AfterOk {
    Kind { group_ids: Vec<String> },
    Action { indexes: Vec<u16>, prior: String },
}

enum Panel {
    Commands,
    Waiting(String),
    Prompt {
        title: &'static str,
        markdown: String,
        body: String,
        question: &'static str,
        after: AfterOk,
        token: Option<(i32, i32, Phase)>,
    },
    Answer {
        reply: String,
        command: Option<String>,
        index: Option<u16>,
        inputs: String,
        token: Option<(i32, i32, Phase)>,
    },
}

struct ModelReply {
    result: Result<String, String>,
    after: AfterOk,
    prompt: String,
    token: Option<(i32, i32, Phase)>,
}

struct Prepared {
    question: NextQuestion,
    details: Vec<Inspected>,
    history: Vec<gallean_agent::memory::TurnNote>,
    token: Option<(i32, i32, Phase)>,
}

enum Screen {
    Game,
    Chat,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogFilter {
    All,
    World,
    Battle,
}

impl LogFilter {
    fn title(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::World => "World",
            Self::Battle => "Battle",
        }
    }

    fn includes(self, source: LogSource) -> bool {
        match self {
            Self::All => true,
            Self::World => source == LogSource::World,
            Self::Battle => source == LogSource::Battle,
        }
    }
}

struct ChatLine {
    role: &'static str,
    text: String,
}

struct Desk {
    app: App,
    address: String,
    model: String,
    autoplay: bool,
    play_id: Option<uuid::Uuid>,
    turns: Receiver<Option<Incoming>>,
    notice: Arc<Mutex<String>>,
    lines: Arc<Mutex<VecDeque<String>>>,
    inspect: Sender<InspectRequest>,
    panel: Panel,
    screen: Screen,
    prepared: Option<Receiver<Result<Prepared, String>>>,
    model_reply: Option<Receiver<ModelReply>>,
    details: Vec<Inspected>,
    history: Vec<gallean_agent::memory::TurnNote>,
    note: String,
    log_open: bool,
    logs: Arc<GameLog>,
    logs_open: bool,
    logs_filter: LogFilter,
    chat: Vec<ChatLine>,
    chat_pending: Option<Receiver<Result<String, String>>>,
    chat_input: Option<Entity<InputState>>,
    chat_submit: bool,
    open_sections: Option<Vec<usize>>,
}

impl Desk {
    fn new(
        turns: Receiver<Option<Incoming>>,
        notice: Arc<Mutex<String>>,
        lines: Arc<Mutex<VecDeque<String>>>,
        inspect: Sender<InspectRequest>,
        logs: Arc<GameLog>,
        address: String,
        model: String,
        autoplay: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut app = App::new();
        app.set_inspect(inspect.clone());
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            if this
                .update(cx, |desk, cx| {
                    desk.poll();
                    cx.notify();
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
        Self {
            app,
            address,
            model,
            autoplay,
            play_id: None,
            turns,
            notice,
            lines,
            inspect,
            panel: Panel::Commands,
            screen: Screen::Game,
            prepared: None,
            model_reply: None,
            details: Vec::new(),
            history: Vec::new(),
            note: String::new(),
            log_open: false,
            logs,
            logs_open: false,
            logs_filter: LogFilter::All,
            chat: Vec::new(),
            chat_pending: None,
            chat_input: None,
            chat_submit: false,
            open_sections: None,
        }
    }

    fn poll(&mut self) {
        let mut changed = false;
        while let Ok(turn) = self.turns.try_recv() {
            changed = true;
            if self.autoplay {
                if let Some(turn) = turn {
                    self.play_id = turn.play_id;
                    self.app.push_request(turn.request, turn.reply);
                }
            } else if let Some(turn) = turn {
                let suggested = gallean_agent::policy::choose(&turn.request)
                    .ok()
                    .map(usize::from);
                self.play_id = turn.play_id;
                self.app
                    .show_request(Some((turn.request, turn.reply)), suggested);
            } else {
                self.play_id = None;
                self.app.show_request(None, None);
            }
        }
        if changed && !self.autoplay {
            self.panel = Panel::Commands;
            self.note.clear();
        }
        self.app.poll_detail();
        if let Some(rx) = &self.prepared {
            if let Ok(result) = rx.try_recv() {
                self.prepared = None;
                self.show_prepared(result);
            }
        }
        if let Some(rx) = &self.model_reply {
            if let Ok(reply) = rx.try_recv() {
                self.model_reply = None;
                self.show_reply(reply);
            }
        }
        if let Some(rx) = &self.chat_pending {
            if let Ok(result) = rx.try_recv() {
                self.chat_pending = None;
                self.chat.push(match result {
                    Ok(text) => ChatLine {
                        role: "assistant",
                        text,
                    },
                    Err(error) => ChatLine {
                        role: "error",
                        text: error,
                    },
                });
            }
        }
    }

    fn show_prepared(&mut self, result: Result<Prepared, String>) {
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error) => {
                self.note = error;
                self.panel = Panel::Commands;
                return;
            }
        };
        self.details = prepared.details;
        self.history = prepared.history;
        let token = prepared.token;
        match prepared.question {
            NextQuestion::None => {
                self.note = "No legal actions to choose.".to_owned();
                self.panel = Panel::Commands;
            }
            NextQuestion::Kind {
                question,
                group_ids,
            } => {
                self.panel = Panel::Prompt {
                    title: "Which kind of action?",
                    markdown: question.prompt,
                    body: question.body,
                    question: question.question,
                    after: AfterOk::Kind { group_ids },
                    token,
                };
            }
            NextQuestion::Action(choice) => {
                self.panel = Panel::Prompt {
                    title: "Which action?",
                    markdown: choice.question.prompt,
                    body: choice.question.body,
                    question: choice.question.question,
                    after: AfterOk::Action {
                        indexes: choice.indexes,
                        prior: String::new(),
                    },
                    token,
                };
            }
        }
    }

    fn show_reply(&mut self, reply: ModelReply) {
        let text = match reply.result {
            Ok(text) => text,
            Err(error) => {
                self.note = error;
                self.panel = Panel::Commands;
                return;
            }
        };
        let Some(snapshot) = self.app.snapshot() else {
            self.note = "The turn ended before the model answered.".to_owned();
            self.panel = Panel::Commands;
            return;
        };
        match reply.after {
            AfterOk::Kind { group_ids } => {
                let Some(index) = match_kind(&text, &group_ids) else {
                    self.note = format!("The model did not choose a kind: {text}");
                    self.panel = Panel::Commands;
                    return;
                };
                match action_question_for(
                    &self.model,
                    &snapshot,
                    &self.details,
                    &self.history,
                    &group_ids[index],
                ) {
                    Ok(Some(choice)) => {
                        self.panel = Panel::Prompt {
                            title: "Which action?",
                            markdown: choice.question.prompt,
                            body: choice.question.body,
                            question: choice.question.question,
                            after: AfterOk::Action {
                                indexes: choice.indexes,
                                prior: reply.prompt,
                            },
                            token: reply.token,
                        };
                    }
                    Ok(None) => {
                        self.note = format!("The model chose an unknown kind: {text}");
                        self.panel = Panel::Commands;
                    }
                    Err(error) => {
                        self.note = error.to_string();
                        self.panel = Panel::Commands;
                    }
                }
            }
            AfterOk::Action { indexes, prior } => {
                let index = match_action(&text, snapshot.commands.len(), &indexes);
                let command = index.and_then(|index| {
                    snapshot.commands.get(usize::from(index)).map(|command| {
                        format!("{index}. {}", crate::app::command_line(command, &snapshot))
                    })
                });
                let mut inputs = prior;
                if !inputs.is_empty() {
                    inputs.push_str("\n\n");
                }
                inputs.push_str(&reply.prompt);
                self.panel = Panel::Answer {
                    reply: text,
                    command,
                    index,
                    inputs,
                    token: reply.token,
                };
            }
        }
    }

    fn ask(&mut self) {
        if self.busy() {
            return;
        }
        self.screen = Screen::Game;
        let Some(snapshot) = self.app.snapshot() else {
            self.note = "Waiting for a playable turn.".to_owned();
            return;
        };
        let model = self.model.clone();
        let play_id = self.play_id.map(|id| id.to_string());
        let token = self.app.turn_token();
        let (reply_tx, reply_rx) = mpsc::channel();
        let inspect = self.inspect.clone();
        self.panel = Panel::Waiting("Reading the game screen…".to_owned());
        self.note.clear();
        self.prepared = Some(reply_rx);
        thread::spawn(move || {
            let (cards_tx, cards_rx) = mpsc::channel();
            let _ = inspect.send(InspectRequest {
                target: gallean_agent::protobuf::InspectTarget::All,
                reply: cards_tx,
            });
            let details = cards_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_default();
            let history = play_id
                .as_deref()
                .and_then(|id| {
                    gallean_agent::memory::SessionMemory::open_default()
                        .ok()
                        .and_then(|memory| memory.recent(id, 40).ok())
                })
                .unwrap_or_default();
            let question = next_question(&model, &snapshot, &details, &history)
                .map_err(|error| error.to_string());
            let _ = reply_tx.send(question.map(|question| Prepared {
                question,
                details,
                history,
                token,
            }));
        });
    }

    fn accept_prompt(&mut self) {
        let Panel::Prompt {
            body,
            question,
            after,
            token,
            markdown,
            ..
        } = std::mem::replace(&mut self.panel, Panel::Commands)
        else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.panel = Panel::Waiting("Asking the model…".to_owned());
        self.model_reply = Some(rx);
        thread::spawn(move || {
            let result = ask_model(&body, question)
                .map_err(|error| crate::decision::redact_secret(&error.to_string()));
            let _ = tx.send(ModelReply {
                result,
                after,
                prompt: markdown,
                token,
            });
        });
    }

    fn send_answer(&mut self) {
        let Panel::Answer {
            index,
            inputs,
            token,
            command,
            ..
        } = std::mem::replace(&mut self.panel, Panel::Commands)
        else {
            return;
        };
        let Some(index) = index else {
            self.note = "The model did not choose a legal action.".to_owned();
            return;
        };
        if self.app.turn_token() != token {
            self.note = "The turn changed, so this answer was not sent.".to_owned();
            return;
        }
        let turn = self.app.snapshot().map(|request| request.turn);
        if self.app.send_index(usize::from(index)) {
            self.note = command.unwrap_or_else(|| format!("Sent action {index}."));
            if let (Some(id), Some(turn), Some(action)) = (
                self.play_id.map(|id| id.to_string()),
                turn,
                Some(self.note.clone()),
            ) {
                if let Ok(memory) = gallean_agent::memory::SessionMemory::open_default() {
                    if let Err(error) = memory.record(&id, turn, &inputs, &action) {
                        tracing::warn!(%error, "could not store the decision");
                    }
                }
            }
        } else {
            self.note = "That action is no longer on the screen.".to_owned();
        }
    }

    fn busy(&self) -> bool {
        self.prepared.is_some() || self.model_reply.is_some() || self.chat_pending.is_some()
    }

    fn ensure_chat_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat_input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Message Unsloth"));
        cx.subscribe(&input, |desk, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                desk.chat_submit = true;
                cx.notify();
            }
        })
        .detach();
        self.chat_input = Some(input);
    }

    fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(input) = self.chat_input.clone() else {
            return;
        };
        let text = input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        if text.chars().count() > MAX_CHAT_MESSAGE_CHARS {
            self.chat.push(ChatLine {
                role: "error",
                text: format!("That message is longer than {MAX_CHAT_MESSAGE_CHARS} characters."),
            });
            return;
        }
        input.update(cx, |state, cx| state.set_value("", window, cx));
        self.chat.push(ChatLine { role: "user", text });
        let messages = self
            .chat
            .iter()
            .rev()
            .filter(|line| line.role == "user" || line.role == "assistant")
            .take(MAX_CHAT_TURNS)
            .map(|line| ChatMessage {
                role: line.role.to_owned(),
                content: line.text.clone(),
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>();
        let (tx, rx) = mpsc::channel();
        self.chat_pending = Some(rx);
        thread::spawn(move || {
            let result = ask_chat(&messages)
                .map_err(|error| crate::decision::redact_secret(&error.to_string()));
            let _ = tx.send(result);
        });
    }
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_chat_input(window, cx);
        if self.chat_submit {
            self.chat_submit = false;
            self.send_chat(window, cx);
        }
        let view = cx.entity().clone();
        let heading = self.app.heading(&self.address);
        let notice = self
            .notice
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let log = self
            .lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .rev()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        let can_ask = self.app.snapshot().is_some() && !self.busy();
        let chatting = matches!(self.screen, Screen::Chat);
        let mut column = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .child(div().child(heading))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(self.app.can_go_back(), |row| {
                                let view = view.clone();
                                row.child(Button::new("back").label("Back").on_click(
                                    move |_, _, cx| {
                                        view.update(cx, |desk, cx| {
                                            desk.app.go_back();
                                            cx.notify();
                                        });
                                    },
                                ))
                            })
                            .child({
                                let view = view.clone();
                                let mut button = Button::new("ask-chat").label("Ask chat");
                                if chatting {
                                    button = button.primary();
                                }
                                button.on_click(move |_, window, cx| {
                                    view.update(cx, |desk, cx| {
                                        desk.screen = Screen::Chat;
                                        if let Some(input) = desk.chat_input.clone() {
                                            input.update(cx, |state, cx| state.focus(window, cx));
                                        }
                                        cx.notify();
                                    });
                                })
                            })
                            .child({
                                let view = view.clone();
                                Button::new("ask")
                                    .primary()
                                    .disabled(!can_ask)
                                    .label("Ask decision")
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |desk, cx| {
                                            desk.ask();
                                            cx.notify();
                                        });
                                    })
                            })
                            .child({
                                let view = view.clone();
                                Button::new("show-logs").label("Show logs").on_click(
                                    move |_, _, cx| {
                                        view.update(cx, |desk, cx| {
                                            desk.logs_open = true;
                                            cx.notify();
                                        });
                                    },
                                )
                            }),
                    ),
            );
        if !notice.is_empty() {
            column = column.child(div().px_3().child(notice));
        }
        if !self.note.is_empty() {
            column = column.child(div().px_3().child(self.note.clone()));
        }
        column = column.child(self.body(cx).flex_1().min_h_0());
        let log_open = self.log_open;
        let toggle = {
            let view = view.clone();
            Button::new("toggle-trace")
                .ghost()
                .compact()
                .label(if log_open { "Hide trace" } else { "Show trace" })
                .on_click(move |_, _, cx| {
                    view.update(cx, |desk, cx| {
                        desk.log_open = !desk.log_open;
                        cx.notify();
                    });
                })
        };
        let mut trace = div()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(cx.theme().border)
            .px_3()
            .py_1()
            .child(div().child(toggle));
        if log_open {
            trace = trace.child(
                div()
                    .h(px(120.))
                    .id("messages")
                    .overflow_y_scroll()
                    .child(log),
            );
        }
        column = column.child(trace);
        if let Some(detail) = self.app.detail_text() {
            let close = view.clone();
            let mut body = div().id("stack-card").flex_1().overflow_y_scroll();
            body = if detail.markdown {
                body.child(markdown(&detail.body))
            } else {
                body.child(detail.body.clone())
            };
            column = column.child(
                div()
                    .id("detail-overlay")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::hsla(0., 0., 0., 0.5))
                    .occlude()
                    .child(
                        div()
                            .id("detail-card")
                            .occlude()
                            .w(px(680.))
                            .h(px(520.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_4()
                            .bg(cx.theme().background)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(div().child(detail.title))
                            .child(body)
                            .child(Button::new("close-stack").label("Close").on_click(
                                move |_, _, cx| {
                                    close.update(cx, |desk, cx| {
                                        desk.app.close_detail();
                                        cx.notify();
                                    });
                                },
                            )),
                    ),
            );
        }
        if let Some(flow) = self.app.flow() {
            let title = flow.title;
            let step = flow.step;
            let step_titles = flow.steps;
            let labels = flow.labels;
            let summary = flow.summary;
            let choose_view = view.clone();
            let stepper_view = view.clone();
            let confirm_view = view.clone();
            let back_view = view.clone();
            let cancel_view = view.clone();
            let mut list = div().flex().flex_col().gap_2();
            if labels.is_empty() {
                list = list.child("No options available.");
            }
            for (index, label) in labels.into_iter().enumerate() {
                let view = choose_view.clone();
                list = list.child(Button::new(("flow-choice", index)).label(label).on_click(
                    move |_, _, cx| {
                        view.update(cx, |desk, cx| {
                            desk.app.activate(index);
                            cx.notify();
                        });
                    },
                ));
            }
            let options = div()
                .id("flow-options")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(list);
            let content = if let Some(summary) = summary.clone() {
                div()
                    .id("flow-summary")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(summary)
            } else {
                options
            };
            let steps = step_titles
                .iter()
                .map(|title| StepperItem::new().child(*title))
                .collect::<Vec<_>>();
            let stepper = Stepper::new("flow-stepper")
                .selected_index(step)
                .items(steps)
                .on_click(move |step, _, cx| {
                    let step = *step;
                    stepper_view.update(cx, |desk, cx| {
                        desk.app.flow_step_to(step);
                        cx.notify();
                    });
                });
            let mut footer = div().flex().gap_2();
            if summary.is_some() {
                footer = footer.child(
                    Button::new("flow-confirm")
                        .primary()
                        .label("Confirm")
                        .on_click(move |_, _, cx| {
                            confirm_view.update(cx, |desk, cx| {
                                desk.app.confirm_flow();
                                cx.notify();
                            });
                        }),
                );
            }
            footer = footer
                .child(
                    Button::new("flow-back")
                        .label("Back")
                        .on_click(move |_, _, cx| {
                            back_view.update(cx, |desk, cx| {
                                desk.app.go_back();
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new("flow-cancel")
                        .label("Cancel")
                        .on_click(move |_, _, cx| {
                            cancel_view.update(cx, |desk, cx| {
                                desk.app.cancel_flow();
                                cx.notify();
                            });
                        }),
                );
            column = column.child(
                div()
                    .id("flow-overlay")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::hsla(0., 0., 0., 0.5))
                    .occlude()
                    .child(
                        div()
                            .id("flow-modal")
                            .occlude()
                            .w(px(640.))
                            .max_h(relative(0.85))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .bg(cx.theme().background)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(div().child(title))
                            .child(stepper)
                            .child(content)
                            .child(footer),
                    ),
            );
        }
        if self.logs_open {
            let entries = self
                .logs
                .entries()
                .into_iter()
                .filter(|entry| self.logs_filter.includes(entry.source))
                .collect::<Vec<_>>();
            let text = if entries.is_empty() {
                "No logs yet.".to_owned()
            } else {
                entries
                    .iter()
                    .map(|entry| format!("[{}] {}", entry.source.as_str(), entry.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut filters = div().flex().gap_2();
            for filter in [LogFilter::All, LogFilter::World, LogFilter::Battle] {
                let filter_view = view.clone();
                let mut button = Button::new(filter.title()).label(filter.title());
                if self.logs_filter == filter {
                    button = button.primary();
                }
                filters = filters.child(button.on_click(move |_, _, cx| {
                    filter_view.update(cx, |desk, cx| {
                        desk.logs_filter = filter;
                        cx.notify();
                    });
                }));
            }
            let close = view.clone();
            column = column.child(
                div()
                    .id("logs-overlay")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::hsla(0., 0., 0., 0.5))
                    .occlude()
                    .child(
                        div()
                            .id("logs-modal")
                            .occlude()
                            .w(px(720.))
                            .h(px(560.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_4()
                            .bg(cx.theme().background)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(div().child("Logs"))
                                    .child(filters),
                            )
                            .child(
                                div()
                                    .id("logs-body")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(text),
                            )
                            .child(Button::new("close-logs").label("Close").on_click(
                                move |_, _, cx| {
                                    close.update(cx, |desk, cx| {
                                        desk.logs_open = false;
                                        cx.notify();
                                    });
                                },
                            )),
                    ),
            );
        }
        column
    }
}

impl Desk {
    fn body(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let rest = if matches!(self.screen, Screen::Chat) {
            self.chat_pane(cx)
        } else {
            self.game_body(cx)
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .child(rest.flex_1().min_h_0())
    }

    fn chat_pane(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let pending = self.chat_pending.is_some();
        let input = self.chat_input.clone();
        let draft = input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let can_send = !self.busy() && !draft.is_empty();
        let view = cx.entity().clone();
        let mut log = div().flex().flex_col().gap_3();
        if self.chat.is_empty() && !pending {
            log = log.child(
                "Chat with the model loaded in Unsloth Studio. Messages stay in this window and are not played as commands.",
            );
        }
        for (index, line) in self.chat.iter().enumerate() {
            let label = match line.role {
                "user" => "You",
                "assistant" => "Unsloth",
                _ => "Error",
            };
            let mut block = div().flex().flex_col().gap_1().child(label);
            block = if line.role == "assistant" {
                block.child(markdown(&line.text))
            } else {
                block.child(line.text.clone())
            };
            log = log.child(div().id(("chat-line", index)).child(block));
        }
        if pending {
            log = log.child("Waiting for Unsloth…");
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .child(
                div()
                    .id("chat")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_3()
                    .child(log),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .px_3()
                    .py_2()
                    .children(input.map(|input| Input::new(&input).flex_1().disabled(pending)))
                    .child(
                        Button::new("send-chat")
                            .primary()
                            .disabled(!can_send)
                            .label("Send")
                            .on_click(move |_, window, cx| {
                                view.update(cx, |desk, cx| {
                                    desk.send_chat(window, cx);
                                    cx.notify();
                                });
                            }),
                    ),
            )
    }

    fn game_body(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        match &self.panel {
            Panel::Waiting(text) => div().p_4().child(text.clone()),
            Panel::Prompt {
                title,
                markdown: source,
                ..
            } => {
                let title = *title;
                let source = source.clone();
                let view = cx.entity().clone();
                let cancel = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p_4()
                    .gap_3()
                    .child(title)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(markdown(source).scrollable(true)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(Button::new("send-prompt").primary().label("Send").on_click(
                                move |_, _, cx| {
                                    view.update(cx, |desk, cx| {
                                        desk.accept_prompt();
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(Button::new("cancel-prompt").label("Cancel").on_click(
                                move |_, _, cx| {
                                    cancel.update(cx, |desk, cx| {
                                        desk.panel = Panel::Commands;
                                        cx.notify();
                                    });
                                },
                            )),
                    )
            }
            Panel::Answer {
                reply,
                command,
                index,
                ..
            } => {
                let reply = reply.clone();
                let command = command.clone();
                let can_send = index.is_some();
                let view = cx.entity().clone();
                let close = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p_4()
                    .gap_3()
                    .child("Predicted answer")
                    .child(div().id("answer").flex_1().overflow_y_scroll().child(reply))
                    .children(command.map(|line| div().child(format!("Command: {line}"))))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(can_send, |row| {
                                let view = view.clone();
                                row.child(
                                    Button::new("send-command")
                                        .primary()
                                        .label("Send command")
                                        .on_click(move |_, _, cx| {
                                            view.update(cx, |desk, cx| {
                                                desk.send_answer();
                                                cx.notify();
                                            });
                                        }),
                                )
                            })
                            .child(Button::new("close-answer").label("Close").on_click(
                                move |_, _, cx| {
                                    close.update(cx, |desk, cx| {
                                        desk.panel = Panel::Commands;
                                        cx.notify();
                                    });
                                },
                            )),
                    )
            }
            Panel::Commands => self.commands(cx),
        }
    }

    fn commands(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let sections = self.app.sections();
        let waiting = sections.is_empty();
        let title = self.app.sheet_title(self.autoplay);
        let labels = self.app.command_labels();
        let selected = self.app.selected_row();
        let spell = self.app.spell_note();
        let view = cx.entity().clone();
        let open_sections = self.open_sections.clone();
        let mut accordion = Accordion::new("situation-accordion")
            .multiple(true)
            .h_auto()
            .w_full();
        let mut line_id = 0usize;
        for (section_index, section) in sections.into_iter().enumerate() {
            let mut content = div().flex().flex_col().gap_1();
            for line in section.lines {
                if let Some(detail) = line.detail {
                    let view = view.clone();
                    let button = Button::new(("situation", line_id))
                        .ghost()
                        .compact()
                        .label(line.text)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |desk, cx| {
                                desk.app.open_detail_ref(detail.clone());
                                cx.notify();
                            });
                        });
                    content = content.child(button);
                    line_id += 1;
                } else if !line.text.is_empty() {
                    content = content.child(div().child(line.text));
                }
            }
            let open = open_sections
                .as_ref()
                .is_none_or(|open| open.contains(&section_index));
            accordion =
                accordion.item(move |item| item.title(section.title).open(open).child(content));
        }
        let toggle_view = view.clone();
        accordion = accordion.on_toggle_click(move |open, _, cx| {
            toggle_view.update(cx, |desk, cx| {
                desk.open_sections = Some(open.to_vec());
                cx.notify();
            });
        });
        let sidebar = if waiting {
            div()
                .px_3()
                .py_2()
                .child("Waiting for a playable world or battle turn.")
        } else {
            div().px_3().py_2().child(accordion)
        };
        let mut list = div().flex().flex_col().gap_1();
        for (index, label) in labels.into_iter().enumerate() {
            let view = view.clone();
            let mut button = Button::new(("command", index)).label(label);
            if index == selected {
                button = button.primary();
            }
            list = list.child(button.on_click(move |_, _, cx| {
                view.update(cx, |desk, cx| {
                    desk.app.activate(index);
                    cx.notify();
                });
            }));
        }
        div()
            .flex()
            .size_full()
            .min_h_0()
            .child(
                div()
                    .w(px(460.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .id("situation")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(sidebar),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(div().px_3().py_2().child(title))
                    .child(
                        div()
                            .id("commands")
                            .flex_1()
                            .overflow_y_scroll()
                            .px_3()
                            .child(list),
                    )
                    .children(spell.map(|text| div().px_3().py_2().child(text))),
            )
    }
}

pub fn run(
    identity: client::AgentIdentity,
    autoplay: bool,
    model: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let lines = Arc::new(Mutex::new(VecDeque::<String>::new()));
    tracing_subscriber::registry()
        .with(LogLayer {
            lines: Arc::clone(&lines),
        })
        .init();

    let (tx, rx) = mpsc::channel();
    let (inspect_tx, inspect_jobs) = mpsc::channel::<InspectRequest>();
    let logs = Arc::new(GameLog::open());
    let worker_logs = Arc::clone(&logs);
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_stopped = Arc::clone(&stopped);
    let address = identity.address.to_string();
    let pairing_notice = Arc::new(Mutex::new(String::new()));
    let worker_notice = Arc::clone(&pairing_notice);
    let worker = thread::spawn(move || {
        let show_notice = |notice: &str| {
            *worker_notice
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = notice.to_owned();
        };
        let is_stopped = || worker_stopped.load(Ordering::Relaxed);
        let result = if autoplay {
            client::play(
                identity,
                worker_logs,
                |request, service| {
                    let (reply, selection) = mpsc::channel();
                    tx.send(Some(Incoming {
                        request,
                        reply,
                        play_id: None,
                    }))
                    .ok()?;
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
                worker_logs,
                |snapshot| {
                    let _ = tx.send(snapshot.map(|(request, reply, play_id)| Incoming {
                        request,
                        reply,
                        play_id,
                    }));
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

    let model = model.to_owned();
    let window_address = address.clone();
    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(1100.), px(760.)), cx));
        open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some("Gallean".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            cx,
            move |_, cx| {
                let turns = rx;
                let notice = Arc::clone(&pairing_notice);
                let lines = Arc::clone(&lines);
                let inspect = inspect_tx.clone();
                let logs = Arc::clone(&logs);
                let address = window_address.clone();
                let model = model.clone();
                cx.new(move |cx| {
                    Desk::new(
                        turns, notice, lines, inspect, logs, address, model, autoplay, cx,
                    )
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    stopped.store(true, Ordering::Relaxed);
    let _ = worker.join();
    Ok(())
}

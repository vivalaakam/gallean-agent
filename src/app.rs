mod detail;
pub(crate) mod log;
mod prompt;
mod situation;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::sync::mpsc::{self, Sender};

use crate::client;
use gallean_agent::protocol::{
    formation_slot, ActRequest, Command, Inspected, MapView, Phase, UnitGroup,
};
pub(crate) use prompt::{
    decision_action_prompt, decision_kind_prompt, DECISION_INSTRUCTIONS, KIND_INSTRUCTIONS,
};

use detail::{detail_card, detail_index, DetailCard, DetailRef};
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
    Build,
    Attack,
    Attacker {
        id: String,
        commands: Vec<usize>,
    },
    SwapInternal,
    SwapExternal,
    Hire,
    Heal,
    Resurrect,
    Group(UnitGroup),
    Unit {
        unit: String,
        title: String,
    },
    Slot {
        index: usize,
        group: Option<UnitGroup>,
        line: u8,
        flank: u8,
    },
    HirePlace {
        place: String,
    },
    HireChoice {
        choice: String,
    },
    AttackTarget {
        index: usize,
    },
    ActionChoice {
        index: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpellAction {
    Research,
    Cast,
}

#[derive(Clone)]
enum Picker {
    Move {
        stack: String,
    },
    Spells {
        action: SpellAction,
    },
    Targets {
        action: SpellAction,
        spell: String,
    },
    Buildings,
    BuildConfirm {
        index: usize,
        summary: String,
    },
    Heals,
    HealConfirm {
        index: usize,
        summary: String,
    },
    Resurrects,
    ResurrectConfirm {
        index: usize,
        summary: String,
    },
    Attackers,
    AttackTargets {
        attacker: String,
    },
    AttackConfirm {
        attacker: String,
        index: usize,
        summary: String,
    },
    SwapInternalGroups,
    SwapInternalUnits {
        group: UnitGroup,
    },
    SwapInternalSlots {
        group: UnitGroup,
        unit: String,
    },
    SwapInternalConfirm {
        group: UnitGroup,
        unit: String,
        index: usize,
        summary: String,
    },
    SwapExternalGroups,
    SwapExternalUnits {
        source: UnitGroup,
    },
    SwapExternalSlots {
        source: UnitGroup,
        unit: String,
    },
    SwapExternalConfirm {
        source: UnitGroup,
        unit: String,
        index: usize,
        summary: String,
    },
    HirePlaces,
    HireChoices {
        place: String,
    },
    HireConfirm {
        place: String,
        choice: String,
        index: usize,
        summary: String,
    },
}

struct SpellGroup {
    spell: String,
    title: String,
    description: String,
    cost: String,
    commands: Vec<usize>,
}

pub(crate) struct SituationLine {
    pub text: String,
    pub detail: Option<DetailRef>,
}

pub(crate) struct SituationSection {
    pub title: &'static str,
    pub lines: Vec<SituationLine>,
}

pub(crate) struct DetailText {
    pub title: String,
    pub body: String,
    pub markdown: bool,
}

pub(crate) struct Flow {
    pub title: &'static str,
    pub steps: &'static [&'static str],
    pub step: usize,
    pub labels: Vec<String>,
    pub summary: Option<String>,
}

const INTERNAL_SWAP_STEPS: &[&str] = &["Group", "Unit", "Position", "Confirm"];
const EXTERNAL_SWAP_STEPS: &[&str] = &["Source", "Unit", "Position", "Confirm"];
const HIRE_STEPS: &[&str] = &["Where", "Who", "Confirm"];
const ATTACK_STEPS: &[&str] = &["Attacker", "Target", "Confirm"];
const BUILD_STEPS: &[&str] = &["Building", "Confirm"];
const UNIT_ACTION_STEPS: &[&str] = &["Unit", "Confirm"];

pub(crate) struct App {
    queue: VecDeque<Turn>,
    current: Option<Turn>,
    selected: usize,
    detail_modal: Option<DetailCard>,
    modal_detail: Option<DetailRef>,
    pending_inspect: Option<PendingInspect>,
    inspect: Option<Sender<client::InspectRequest>>,
    suggested: Option<usize>,
    picker: Option<Picker>,
}

impl App {
    pub(crate) fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            current: None,
            selected: 0,
            detail_modal: None,
            modal_detail: None,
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

    fn situation_sections(&self) -> &'static [SituationTab] {
        use situation::SituationTab::*;
        match self.current.as_ref().map(|turn| turn.request.phase) {
            Some(Phase::World) => &[Overview, Journal, Cities, Sites, Stacks],
            Some(Phase::Battle) => &[Overview, Battle],
            None => &[],
        }
    }

    fn open_detail(&mut self, detail: DetailRef, fallback: DetailCard) {
        self.modal_detail = Some(detail.clone());
        self.detail_modal = Some(fallback.clone());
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

    fn close_modal(&mut self) -> bool {
        self.pending_inspect = None;
        self.modal_detail = None;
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
            Some(Picker::Buildings) => build_commands(&turn.request)
                .into_iter()
                .map(|index| Row::ActionChoice { index })
                .collect(),
            Some(
                Picker::BuildConfirm { .. }
                | Picker::HealConfirm { .. }
                | Picker::ResurrectConfirm { .. },
            ) => Vec::new(),
            Some(Picker::Heals) => unit_action_commands(&turn.request, |command| {
                matches!(command, Command::HealUnit { .. })
            })
            .into_iter()
            .map(|index| Row::ActionChoice { index })
            .collect(),
            Some(Picker::Resurrects) => unit_action_commands(&turn.request, |command| {
                matches!(command, Command::ResurrectUnit { .. })
            })
            .into_iter()
            .map(|index| Row::ActionChoice { index })
            .collect(),
            Some(Picker::Attackers) => attack_groups(&turn.request)
                .into_iter()
                .map(|group| Row::Attacker {
                    id: group.id,
                    commands: group.commands,
                })
                .collect(),
            Some(Picker::AttackTargets { attacker }) => attack_groups(&turn.request)
                .into_iter()
                .find(|group| group.id == *attacker)
                .map(|group| group.commands)
                .unwrap_or_default()
                .into_iter()
                .map(|index| Row::AttackTarget { index })
                .collect(),
            Some(Picker::AttackConfirm { .. }) => Vec::new(),
            Some(Picker::SwapInternalGroups) => swap_internal_groups(&turn.request)
                .into_iter()
                .map(Row::Group)
                .collect(),
            Some(Picker::SwapInternalUnits { group }) => swap_internal_units(&turn.request, group)
                .into_iter()
                .map(|(unit, title)| Row::Unit { unit, title })
                .collect(),
            Some(Picker::SwapInternalSlots { group, unit }) => {
                swap_internal_slots(&turn.request, group, unit)
                    .into_iter()
                    .map(|(index, line, flank)| Row::Slot {
                        index,
                        group: None,
                        line,
                        flank,
                    })
                    .collect()
            }
            Some(Picker::SwapExternalGroups) => swap_external_groups(&turn.request)
                .into_iter()
                .map(Row::Group)
                .collect(),
            Some(Picker::SwapExternalUnits { source }) => {
                swap_external_units(&turn.request, source)
                    .into_iter()
                    .map(|(unit, title)| Row::Unit { unit, title })
                    .collect()
            }
            Some(Picker::SwapExternalSlots { source, unit }) => {
                swap_external_slots(&turn.request, source, unit)
                    .into_iter()
                    .map(|(index, target, line, flank)| Row::Slot {
                        index,
                        group: Some(target),
                        line,
                        flank,
                    })
                    .collect()
            }
            Some(
                Picker::SwapInternalConfirm { .. }
                | Picker::SwapExternalConfirm { .. }
                | Picker::HireConfirm { .. },
            ) => Vec::new(),
            Some(Picker::HirePlaces) => hire_places(&turn.request)
                .into_iter()
                .map(|place| Row::HirePlace { place })
                .collect(),
            Some(Picker::HireChoices { place }) => hire_choices(&turn.request, place)
                .into_iter()
                .map(|choice| Row::HireChoice { choice })
                .collect(),
            None => main_rows(&turn.request),
        }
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
            Row::Build => self.open_group(Picker::Buildings),
            Row::Heal => self.open_group(Picker::Heals),
            Row::Resurrect => self.open_group(Picker::Resurrects),
            Row::Attack => self.open_group(Picker::Attackers),
            Row::Attacker { id, .. } => {
                self.open_group(Picker::AttackTargets { attacker: id });
            }
            Row::AttackTarget { index } => {
                if let Some(Picker::AttackTargets { attacker }) = self.picker.clone() {
                    let summary = self.command_summary(index);
                    self.selected = 0;
                    self.picker = Some(Picker::AttackConfirm {
                        attacker,
                        index,
                        summary,
                    });
                }
            }
            Row::ActionChoice { index } => match self.picker.clone() {
                Some(Picker::Buildings) => {
                    let summary = self.command_summary(index);
                    self.selected = 0;
                    self.picker = Some(Picker::BuildConfirm { index, summary });
                }
                Some(Picker::Heals) => {
                    let summary = self.command_summary(index);
                    self.selected = 0;
                    self.picker = Some(Picker::HealConfirm { index, summary });
                }
                Some(Picker::Resurrects) => {
                    let summary = self.command_summary(index);
                    self.selected = 0;
                    self.picker = Some(Picker::ResurrectConfirm { index, summary });
                }
                _ => self.finish(index),
            },
            Row::SwapInternal => self.open_group(Picker::SwapInternalGroups),
            Row::SwapExternal => self.open_group(Picker::SwapExternalGroups),
            Row::Hire => self.open_group(Picker::HirePlaces),
            Row::Group(group) => match self.picker.clone() {
                Some(Picker::SwapInternalGroups) => {
                    self.selected = 0;
                    self.picker = Some(Picker::SwapInternalUnits { group });
                }
                Some(Picker::SwapExternalGroups) => {
                    self.selected = 0;
                    self.picker = Some(Picker::SwapExternalUnits { source: group });
                }
                _ => {}
            },
            Row::Unit { unit, .. } => match self.picker.clone() {
                Some(Picker::SwapInternalUnits { group }) => {
                    self.selected = 0;
                    self.picker = Some(Picker::SwapInternalSlots { group, unit });
                }
                Some(Picker::SwapExternalUnits { source }) => {
                    self.selected = 0;
                    self.picker = Some(Picker::SwapExternalSlots { source, unit });
                }
                _ => {}
            },
            Row::Slot { index, .. } => match self.picker.clone() {
                Some(Picker::SwapInternalSlots { group, unit }) => {
                    let summary = self.command_summary(index);
                    self.selected = 0;
                    self.picker = Some(Picker::SwapInternalConfirm {
                        group,
                        unit,
                        index,
                        summary,
                    });
                }
                Some(Picker::SwapExternalSlots { source, unit }) => {
                    let summary = self.command_summary(index);
                    self.selected = 0;
                    self.picker = Some(Picker::SwapExternalConfirm {
                        source,
                        unit,
                        index,
                        summary,
                    });
                }
                _ => self.finish(index),
            },
            Row::HirePlace { place } => {
                if matches!(self.picker, Some(Picker::HirePlaces)) {
                    self.selected = 0;
                    self.picker = Some(Picker::HireChoices { place });
                }
            }
            Row::HireChoice { choice } => {
                if let Some(Picker::HireChoices { place }) = self.picker.clone() {
                    let index = self
                        .current
                        .as_ref()
                        .and_then(|turn| hire_command(&turn.request, &place, &choice));
                    if let Some(index) = index {
                        let summary = self.command_summary(index);
                        self.selected = 0;
                        self.picker = Some(Picker::HireConfirm {
                            place,
                            choice,
                            index,
                            summary,
                        });
                    }
                }
            }
            Row::Command(index) | Row::Target(index) => self.finish(index),
        }
    }

    fn command_summary(&self, index: usize) -> String {
        let Some(turn) = self.current.as_ref() else {
            return String::new();
        };
        turn.request
            .commands
            .get(index)
            .map(|command| command_line(command, &turn.request))
            .unwrap_or_default()
    }

    fn open_group(&mut self, picker: Picker) {
        self.picker = Some(picker);
        let rows = self.rows();
        self.selected = rows
            .iter()
            .position(|row| {
                self.suggested
                    .is_some_and(|index| self.row_matches(row, index))
            })
            .unwrap_or(0);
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
            Picker::Buildings => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Build))
                    .unwrap_or(0);
            }
            Picker::BuildConfirm { index, .. } => {
                self.picker = Some(Picker::Buildings);
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::ActionChoice { index: i } if *i == index))
                    .unwrap_or(0);
            }
            Picker::Heals => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Heal))
                    .unwrap_or(0);
            }
            Picker::HealConfirm { index, .. } => {
                self.picker = Some(Picker::Heals);
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::ActionChoice { index: i } if *i == index))
                    .unwrap_or(0);
            }
            Picker::Resurrects => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Resurrect))
                    .unwrap_or(0);
            }
            Picker::ResurrectConfirm { index, .. } => {
                self.picker = Some(Picker::Resurrects);
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::ActionChoice { index: i } if *i == index))
                    .unwrap_or(0);
            }
            Picker::Attackers => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Attack))
                    .unwrap_or(0);
            }
            Picker::AttackTargets { attacker } => {
                self.picker = Some(Picker::Attackers);
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Attacker { id, .. } if id == &attacker))
                    .unwrap_or(0);
            }
            Picker::AttackConfirm {
                attacker, index, ..
            } => {
                self.picker = Some(Picker::AttackTargets { attacker });
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::AttackTarget { index: i } if *i == index))
                    .unwrap_or(0);
            }
            Picker::SwapInternalGroups => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::SwapInternal))
                    .unwrap_or(0);
            }
            Picker::SwapInternalUnits { group } => {
                self.picker = Some(Picker::SwapInternalGroups);
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Group(id) if id == &group))
                    .unwrap_or(0);
            }
            Picker::SwapInternalSlots { group, unit } => {
                self.picker = Some(Picker::SwapInternalUnits { group });
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Unit { unit: id, .. } if id == &unit))
                    .unwrap_or(0);
            }
            Picker::SwapExternalGroups => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::SwapExternal))
                    .unwrap_or(0);
            }
            Picker::SwapExternalUnits { source } => {
                self.picker = Some(Picker::SwapExternalGroups);
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Group(id) if id == &source))
                    .unwrap_or(0);
            }
            Picker::SwapExternalSlots { source, unit } => {
                self.picker = Some(Picker::SwapExternalUnits { source });
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Unit { unit: id, .. } if id == &unit))
                    .unwrap_or(0);
            }
            Picker::SwapInternalConfirm {
                group, unit, index, ..
            } => {
                self.picker = Some(Picker::SwapInternalSlots { group, unit });
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Slot { index: i, .. } if *i == index))
                    .unwrap_or(0);
            }
            Picker::SwapExternalConfirm {
                source,
                unit,
                index,
                ..
            } => {
                self.picker = Some(Picker::SwapExternalSlots { source, unit });
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Slot { index: i, .. } if *i == index))
                    .unwrap_or(0);
            }
            Picker::HirePlaces => {
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::Hire))
                    .unwrap_or(0);
            }
            Picker::HireChoices { place } => {
                self.picker = Some(Picker::HirePlaces);
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::HirePlace { place: p } if p == &place))
                    .unwrap_or(0);
            }
            Picker::HireConfirm { place, choice, .. } => {
                self.picker = Some(Picker::HireChoices { place });
                self.selected = self
                    .rows()
                    .iter()
                    .position(|row| matches!(row, Row::HireChoice { choice: c } if c == &choice))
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
            self.detail_modal = None;
        }
        self.picker = None;
        self.suggested = suggested.filter(|_| turn.is_some());
        self.current = turn;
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
            Row::Build => matches!(
                turn.request.commands.get(command),
                Some(Command::Build { .. })
            ),
            Row::Attack => attack_attacker(turn.request.commands.get(command)).is_some(),
            Row::Attacker { commands, .. } => commands.contains(&command),
            Row::SwapInternal => {
                matches!(
                    turn.request.commands.get(command),
                    Some(Command::SwapUnit { .. })
                )
            }
            Row::SwapExternal => {
                matches!(
                    turn.request.commands.get(command),
                    Some(Command::TransferUnit { .. })
                )
            }
            Row::Hire => matches!(
                turn.request.commands.get(command),
                Some(
                    Command::HireUnit { .. }
                        | Command::HireMercenary { .. }
                        | Command::HireLeader { .. }
                )
            ),
            Row::HirePlace { place } => {
                matches!(self.picker, Some(Picker::HirePlaces))
                    && turn
                        .request
                        .commands
                        .get(command)
                        .and_then(hire_place)
                        .as_deref()
                        == Some(place.as_str())
            }
            Row::HireChoice { choice } => {
                if let Some(Picker::HireChoices { place }) = &self.picker {
                    turn.request
                        .commands
                        .get(command)
                        .and_then(hire_place)
                        .as_deref()
                        == Some(place.as_str())
                        && turn
                            .request
                            .commands
                            .get(command)
                            .and_then(hire_choice)
                            .as_deref()
                            == Some(choice.as_str())
                } else {
                    false
                }
            }
            Row::Group(group) => match (self.picker.as_ref(), turn.request.commands.get(command)) {
                (Some(Picker::SwapInternalGroups), Some(Command::SwapUnit { group: id, .. })) => {
                    id == group
                }
                (Some(Picker::SwapExternalGroups), Some(Command::TransferUnit { source, .. })) => {
                    source == group
                }
                _ => false,
            },
            Row::Unit { unit, .. } => {
                match (self.picker.as_ref(), turn.request.commands.get(command)) {
                    (
                        Some(Picker::SwapInternalUnits { group }),
                        Some(Command::SwapUnit {
                            unit: id, group: g, ..
                        }),
                    ) => id == unit && g == group,
                    (
                        Some(Picker::SwapExternalUnits { source }),
                        Some(Command::TransferUnit {
                            unit: id,
                            source: s,
                            ..
                        }),
                    ) => id == unit && s == source,
                    _ => false,
                }
            }
            Row::Slot { index, .. } => *index == command,
            Row::AttackTarget { index } => *index == command,
            Row::ActionChoice { index } => *index == command,
            Row::Heal => matches!(
                turn.request.commands.get(command),
                Some(Command::HealUnit { .. })
            ),
            Row::Resurrect => matches!(
                turn.request.commands.get(command),
                Some(Command::ResurrectUnit { .. })
            ),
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

    pub(crate) fn show_request(
        &mut self,
        request: Option<(ActRequest, Sender<u16>)>,
        suggested: Option<usize>,
    ) {
        self.show(
            request.map(|(request, reply)| Turn { request, reply }),
            suggested,
        );
    }

    pub(crate) fn push_request(&mut self, request: ActRequest, reply: Sender<u16>) {
        self.push(Turn { request, reply });
    }

    pub(crate) fn set_inspect(&mut self, inspect: Sender<client::InspectRequest>) {
        self.inspect = Some(inspect);
    }

    pub(crate) fn poll_detail(&mut self) {
        self.poll_inspect();
    }

    pub(crate) fn sections(&self) -> Vec<SituationSection> {
        let Some(turn) = self.current.as_ref() else {
            return Vec::new();
        };
        let index = detail_index(&turn.request);
        self.situation_sections()
            .iter()
            .map(|&tab| SituationSection {
                title: tab.title(),
                lines: situation_text(Some(&turn.request), tab)
                    .lines()
                    .map(|line| SituationLine {
                        text: line.to_owned(),
                        detail: index.get(line).cloned(),
                    })
                    .collect(),
            })
            .collect()
    }

    pub(crate) fn open_detail_ref(&mut self, detail: DetailRef) {
        let Some(turn) = self.current.as_ref() else {
            return;
        };
        let fallback = detail_card(&turn.request, &detail);
        self.open_detail(detail, fallback);
    }

    pub(crate) fn close_detail(&mut self) {
        self.close_modal();
    }

    pub(crate) fn detail_text(&self) -> Option<DetailText> {
        self.detail_modal.as_ref().map(|card| DetailText {
            title: card.title.clone(),
            body: card.lines.join("\n"),
            markdown: card.markdown,
        })
    }

    pub(crate) fn row_labels(&self) -> Vec<String> {
        let Some(turn) = &self.current else {
            return Vec::new();
        };
        self.rows()
            .iter()
            .map(|row| row_label(row, &turn.request))
            .collect()
    }

    pub(crate) fn command_labels(&self) -> Vec<String> {
        if self.flow().is_some() {
            let Some(turn) = &self.current else {
                return Vec::new();
            };
            return main_rows(&turn.request)
                .iter()
                .map(|row| row_label(row, &turn.request))
                .collect();
        }
        self.row_labels()
    }

    pub(crate) fn flow(&self) -> Option<Flow> {
        let (title, steps, step, summary) = match self.picker.as_ref()? {
            Picker::SwapInternalGroups => ("Swap internal", INTERNAL_SWAP_STEPS, 0, None),
            Picker::SwapInternalUnits { .. } => ("Swap internal", INTERNAL_SWAP_STEPS, 1, None),
            Picker::SwapInternalSlots { .. } => ("Swap internal", INTERNAL_SWAP_STEPS, 2, None),
            Picker::SwapInternalConfirm { summary, .. } => (
                "Swap internal",
                INTERNAL_SWAP_STEPS,
                3,
                Some(summary.clone()),
            ),
            Picker::SwapExternalGroups => ("Swap external", EXTERNAL_SWAP_STEPS, 0, None),
            Picker::SwapExternalUnits { .. } => ("Swap external", EXTERNAL_SWAP_STEPS, 1, None),
            Picker::SwapExternalSlots { .. } => ("Swap external", EXTERNAL_SWAP_STEPS, 2, None),
            Picker::SwapExternalConfirm { summary, .. } => (
                "Swap external",
                EXTERNAL_SWAP_STEPS,
                3,
                Some(summary.clone()),
            ),
            Picker::HirePlaces => ("Hire", HIRE_STEPS, 0, None),
            Picker::HireChoices { .. } => ("Hire", HIRE_STEPS, 1, None),
            Picker::HireConfirm { summary, .. } => ("Hire", HIRE_STEPS, 2, Some(summary.clone())),
            Picker::Buildings => ("Build", BUILD_STEPS, 0, None),
            Picker::BuildConfirm { summary, .. } => {
                ("Build", BUILD_STEPS, 1, Some(summary.clone()))
            }
            Picker::Heals => ("Heal", UNIT_ACTION_STEPS, 0, None),
            Picker::HealConfirm { summary, .. } => {
                ("Heal", UNIT_ACTION_STEPS, 1, Some(summary.clone()))
            }
            Picker::Resurrects => ("Resurrect", UNIT_ACTION_STEPS, 0, None),
            Picker::ResurrectConfirm { summary, .. } => {
                ("Resurrect", UNIT_ACTION_STEPS, 1, Some(summary.clone()))
            }
            Picker::Attackers => ("Attack", ATTACK_STEPS, 0, None),
            Picker::AttackTargets { .. } => ("Attack", ATTACK_STEPS, 1, None),
            Picker::AttackConfirm { summary, .. } => {
                ("Attack", ATTACK_STEPS, 2, Some(summary.clone()))
            }
            _ => return None,
        };
        let labels = if summary.is_some() {
            Vec::new()
        } else {
            self.row_labels()
        };
        Some(Flow {
            title,
            steps,
            step,
            labels,
            summary,
        })
    }

    pub(crate) fn flow_step_to(&mut self, step: usize) {
        while self.flow().is_some_and(|flow| flow.step > step) {
            self.back();
        }
    }

    pub(crate) fn cancel_flow(&mut self) {
        while self.flow().is_some() {
            self.back();
        }
    }

    pub(crate) fn confirm_flow(&mut self) {
        let index = match self.picker.as_ref() {
            Some(Picker::SwapInternalConfirm { index, .. })
            | Some(Picker::SwapExternalConfirm { index, .. })
            | Some(Picker::HireConfirm { index, .. })
            | Some(Picker::AttackConfirm { index, .. })
            | Some(Picker::BuildConfirm { index, .. })
            | Some(Picker::HealConfirm { index, .. })
            | Some(Picker::ResurrectConfirm { index, .. }) => Some(*index),
            _ => None,
        };
        if let Some(index) = index {
            self.finish(index);
        }
    }

    pub(crate) fn selected_row(&self) -> usize {
        self.selected
    }

    pub(crate) fn sheet_title(&self, autoplay: bool) -> String {
        match &self.picker {
            Some(Picker::Move { stack }) => format!("Move {stack}"),
            Some(Picker::Spells {
                action: SpellAction::Research,
            }) => "Research spell".to_owned(),
            Some(Picker::Spells {
                action: SpellAction::Cast,
            }) => "Cast spell".to_owned(),
            Some(Picker::Targets { spell, .. }) => {
                let title = self.current.as_ref().and_then(|turn| {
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
            Some(Picker::Buildings) => "Build: choose building".to_owned(),
            Some(Picker::BuildConfirm { .. }) => "Build: confirm".to_owned(),
            Some(Picker::Heals) => "Heal: choose unit".to_owned(),
            Some(Picker::HealConfirm { .. }) => "Heal: confirm".to_owned(),
            Some(Picker::Resurrects) => "Resurrect: choose unit".to_owned(),
            Some(Picker::ResurrectConfirm { .. }) => "Resurrect: confirm".to_owned(),
            Some(Picker::Attackers) => "Attack: choose attacker".to_owned(),
            Some(Picker::AttackTargets { .. }) => "Attack: choose target".to_owned(),
            Some(Picker::AttackConfirm { .. }) => "Attack: confirm".to_owned(),
            Some(Picker::SwapInternalGroups) => "Swap internal: choose group".to_owned(),
            Some(Picker::SwapInternalUnits { .. }) => "Swap internal: choose unit".to_owned(),
            Some(Picker::SwapInternalSlots { .. }) => "Swap internal: choose position".to_owned(),
            Some(Picker::SwapInternalConfirm { .. }) => "Swap internal: confirm".to_owned(),
            Some(Picker::SwapExternalGroups) => "Swap external: choose source group".to_owned(),
            Some(Picker::SwapExternalUnits { .. }) => "Swap external: choose unit".to_owned(),
            Some(Picker::SwapExternalSlots { .. }) => "Swap external: choose position".to_owned(),
            Some(Picker::SwapExternalConfirm { .. }) => "Swap external: confirm".to_owned(),
            Some(Picker::HirePlaces) => "Hire: choose where".to_owned(),
            Some(Picker::HireChoices { .. }) => "Hire: choose who".to_owned(),
            Some(Picker::HireConfirm { .. }) => "Hire: confirm".to_owned(),
            None if autoplay => "Commands".to_owned(),
            None => "Commands".to_owned(),
        }
    }

    pub(crate) fn spell_note(&self) -> Option<String> {
        spell_detail(self)
    }

    pub(crate) fn heading(&self, address: &str) -> String {
        match self.current.as_ref() {
            Some(turn) => format!(
                "Gallean  {address}  player {}  turn {}  {}",
                turn.request.player_id, turn.request.turn, turn.request.phase
            ),
            None => format!("Gallean  {address}  waiting"),
        }
    }

    pub(crate) fn snapshot(&self) -> Option<ActRequest> {
        self.current.as_ref().map(|turn| turn.request.clone())
    }

    pub(crate) fn turn_token(&self) -> Option<(i32, i32, Phase)> {
        self.current.as_ref().map(|turn| turn_key(&turn.request))
    }

    pub(crate) fn activate(&mut self, index: usize) {
        if index < self.rows().len() {
            self.selected = index;
            self.confirm();
        }
    }

    pub(crate) fn go_back(&mut self) {
        self.back();
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.picker.is_some()
    }

    pub(crate) fn send_index(&mut self, index: usize) -> bool {
        if self
            .current
            .as_ref()
            .is_some_and(|turn| index < turn.request.commands.len())
        {
            self.finish(index);
            true
        } else {
            false
        }
    }

    fn promote(&mut self) {
        if self.current.is_none() {
            self.current = self.queue.pop_front();
            self.selected = 0;
            self.picker = None;
            self.suggested = None;
            self.pending_inspect = None;
            self.modal_detail = None;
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
    }
}

fn main_rows(request: &ActRequest) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut grouped = Vec::<String>::new();
    let mut research = false;
    let mut cast = false;
    let mut build = false;
    let mut attack = false;
    let mut swap_internal = false;
    let mut swap_external = false;
    let mut hire = false;
    let mut heal = false;
    let mut resurrect = false;
    for (index, command) in request.commands.iter().enumerate() {
        match command {
            Command::SwapUnit { .. } => {
                if !swap_internal {
                    swap_internal = true;
                    rows.push(Row::SwapInternal);
                }
            }
            Command::TransferUnit { .. } => {
                if !swap_external {
                    swap_external = true;
                    rows.push(Row::SwapExternal);
                }
            }
            Command::HireUnit { .. }
            | Command::HireMercenary { .. }
            | Command::HireLeader { .. } => {
                if !hire {
                    hire = true;
                    rows.push(Row::Hire);
                }
            }
            Command::HealUnit { .. } => {
                if !heal {
                    heal = true;
                    rows.push(Row::Heal);
                }
            }
            Command::ResurrectUnit { .. } => {
                if !resurrect {
                    resurrect = true;
                    rows.push(Row::Resurrect);
                }
            }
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
            Command::Build { .. } => {
                if !build {
                    build = true;
                    rows.push(Row::Build);
                }
            }
            command if attack_attacker(Some(command)).is_some() => {
                if !attack {
                    attack = true;
                    rows.push(Row::Attack);
                }
            }
            _ => rows.push(Row::Command(index)),
        }
    }
    rows
}

struct AttackGroup {
    id: String,
    commands: Vec<usize>,
}

fn attack_target_label(command: &Command, request: &ActRequest) -> String {
    match command {
        Command::AttackStack { stack, target } => {
            let target_position = request
                .stacks
                .iter()
                .find(|view| &view.id == target)
                .map(|view| (view.x, view.y));
            let label = match target_position {
                Some((x, y)) => format!("enemy {target} @ {x},{y}"),
                None => format!("enemy {target}"),
            };
            with_attack_cost(label, stack, target_position, request)
        }
        Command::AttackRuin { stack, target } => {
            let ruin = request.ruins.iter().find(|view| &view.id == target);
            let target_position = ruin.map(|view| (view.x, view.y));
            let label = match ruin {
                Some(view) if !view.name.is_empty() => {
                    format!("ruin {} ({target}) @ {},{}", view.name, view.x, view.y)
                }
                Some(view) => format!("ruin {target} @ {},{}", view.x, view.y),
                None => format!("ruin {target}"),
            };
            with_attack_cost(label, stack, target_position, request)
        }
        Command::AttackUnit { target, .. } => {
            match request.battle_units.iter().find(|unit| unit.id == *target) {
                Some(unit) if !unit.definition.is_empty() => {
                    format!("unit #{target} {}", unit.definition)
                }
                _ => format!("unit #{target}"),
            }
        }
        Command::AttackTile {
            side, line, flank, ..
        } => format!(
            "tile {side} {}",
            formation_slot(i32::from(*line), i32::from(*flank))
        ),
        _ => command_line(command, request),
    }
}

fn with_attack_cost(
    label: String,
    attacker: &str,
    target: Option<(i32, i32)>,
    request: &ActRequest,
) -> String {
    let Some(target) = target else {
        return label;
    };
    match attack_path_cost(request, attacker, target) {
        Some(cost) => format!("{label} [{cost} MP]"),
        None => label,
    }
}

fn attack_path_cost(request: &ActRequest, attacker: &str, target: (i32, i32)) -> Option<i32> {
    let stack = request
        .stacks
        .iter()
        .find(|view| view.id == attacker && view.own)?;
    let map = request.map.as_ref()?;
    shortest_path_cost(map, (stack.x, stack.y), target)
}

fn shortest_path_cost(map: &MapView, start: (i32, i32), goal: (i32, i32)) -> Option<i32> {
    if start == goal {
        return Some(0);
    }
    if map.width <= 0 || map.height <= 0 {
        return None;
    }
    let width = map.width as usize;
    let height = map.height as usize;
    let index = |x: i32, y: i32| (y as usize) * width + (x as usize);
    let mut distance = vec![i32::MAX; width * height];
    distance[index(start.0, start.1)] = 0;
    let mut queue = BinaryHeap::new();
    queue.push(Reverse((0i32, start.0, start.1)));
    while let Some(Reverse((cost, x, y))) = queue.pop() {
        if cost > distance[index(x, y)] {
            continue;
        }
        if (x, y) == goal {
            return Some(cost);
        }
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = x + dx;
                let ny = y + dy;
                if nx < 0 || ny < 0 || nx >= map.width || ny >= map.height {
                    continue;
                }
                let Some(step) = map.cell(nx, ny).and_then(map_tile_cost) else {
                    continue;
                };
                let next = cost.saturating_add(step);
                if next < distance[index(nx, ny)] {
                    distance[index(nx, ny)] = next;
                    queue.push(Reverse((next, nx, ny)));
                }
            }
        }
    }
    None
}

fn map_tile_cost(code: u8) -> Option<i32> {
    match code {
        0 => None,
        1 | 2 => Some(2),
        code if code < 32 => {
            let owner = code >> 2;
            if owner == 0 {
                return None;
            }
            if owner == 7 {
                return Some(6);
            }
            match code & 3 {
                0 => Some(2),
                1 => Some(4),
                2 => None,
                _ => Some(1),
            }
        }
        _ => Some(2),
    }
}

fn attack_attacker(command: Option<&Command>) -> Option<String> {
    match command? {
        Command::AttackStack { stack, .. } | Command::AttackRuin { stack, .. } => {
            Some(stack.clone())
        }
        Command::AttackUnit { attacker, .. } | Command::AttackTile { attacker, .. } => {
            Some(format!("#{attacker}"))
        }
        _ => None,
    }
}

fn attack_groups(request: &ActRequest) -> Vec<AttackGroup> {
    let mut groups = Vec::<AttackGroup>::new();
    for (index, command) in request.commands.iter().enumerate() {
        let Some(id) = attack_attacker(Some(command)) else {
            continue;
        };
        if let Some(group) = groups.iter_mut().find(|group| group.id == id) {
            group.commands.push(index);
        } else {
            groups.push(AttackGroup {
                id,
                commands: vec![index],
            });
        }
    }
    groups
}

fn build_commands(request: &ActRequest) -> Vec<usize> {
    unit_action_commands(request, |command| matches!(command, Command::Build { .. }))
}

fn unit_action_commands(request: &ActRequest, predicate: impl Fn(&Command) -> bool) -> Vec<usize> {
    request
        .commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| predicate(command).then_some(index))
        .collect()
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

fn hire_place(command: &Command) -> Option<String> {
    match command {
        Command::HireUnit {
            city, line, flank, ..
        } => Some(format!(
            "city {city} at {}",
            formation_slot(i32::from(*line), i32::from(*flank))
        )),
        Command::HireMercenary {
            stack,
            site,
            site_title,
            line,
            flank,
            ..
        } => {
            let slot = formation_slot(i32::from(*line), i32::from(*flank));
            let site_label = if site_title.is_empty() {
                site.clone()
            } else {
                site_title.clone()
            };
            Some(format!("stack {stack} at {slot} ({site_label})"))
        }
        Command::HireLeader { city, .. } => Some(format!("city {city} entrance")),
        _ => None,
    }
}

fn hire_choice(command: &Command) -> Option<String> {
    match command {
        Command::HireUnit {
            unit, title, cost, ..
        } => {
            let name = if title.is_empty() {
                unit.clone()
            } else {
                format!("{title} ({unit})")
            };
            Some(if cost.is_empty() {
                name
            } else {
                format!("{name} for {cost}")
            })
        }
        Command::HireMercenary {
            unit,
            title,
            level,
            cost,
            ..
        } => {
            let name = if title.is_empty() {
                unit.clone()
            } else {
                format!("{title} ({unit})")
            };
            Some(if cost.is_empty() {
                format!("{name} level {level}")
            } else {
                format!("{name} level {level} for {cost}")
            })
        }
        Command::HireLeader {
            leader,
            title,
            cost,
            ..
        } => {
            let name = if title.is_empty() {
                leader.clone()
            } else {
                format!("{title} ({leader})")
            };
            Some(if cost.is_empty() {
                name
            } else {
                format!("{name} for {cost}")
            })
        }
        _ => None,
    }
}

fn hire_places(request: &ActRequest) -> Vec<String> {
    let mut places = Vec::new();
    for command in &request.commands {
        if let Some(place) = hire_place(command) {
            if !places.contains(&place) {
                places.push(place);
            }
        }
    }
    places
}

fn hire_choices(request: &ActRequest, place: &str) -> Vec<String> {
    let mut choices = Vec::new();
    for command in &request.commands {
        if hire_place(command).as_deref() == Some(place) {
            if let Some(choice) = hire_choice(command) {
                if !choices.contains(&choice) {
                    choices.push(choice);
                }
            }
        }
    }
    choices
}

fn hire_command(request: &ActRequest, place: &str, choice: &str) -> Option<usize> {
    request
        .commands
        .iter()
        .enumerate()
        .find_map(|(index, command)| {
            (hire_place(command).as_deref() == Some(place)
                && hire_choice(command).as_deref() == Some(choice))
            .then_some(index)
        })
}

fn swap_internal_groups(request: &ActRequest) -> Vec<UnitGroup> {
    let mut groups = Vec::new();
    for command in &request.commands {
        if let Command::SwapUnit { group, .. } = command {
            if !groups.contains(group) {
                groups.push(group.clone());
            }
        }
    }
    groups
}

fn swap_internal_units(request: &ActRequest, group: &UnitGroup) -> Vec<(String, String)> {
    let mut units = Vec::new();
    for command in &request.commands {
        if let Command::SwapUnit {
            unit,
            title,
            group: command_group,
            ..
        } = command
        {
            if command_group == group && !units.iter().any(|(id, _)| id == unit) {
                units.push((unit.clone(), title.clone()));
            }
        }
    }
    units
}

fn swap_internal_slots(
    request: &ActRequest,
    group: &UnitGroup,
    unit: &str,
) -> Vec<(usize, u8, u8)> {
    request
        .commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| match command {
            Command::SwapUnit {
                unit: id,
                group: command_group,
                line,
                flank,
                ..
            } if id == unit && command_group == group => Some((index, *line, *flank)),
            _ => None,
        })
        .collect()
}

fn swap_external_groups(request: &ActRequest) -> Vec<UnitGroup> {
    let mut groups = Vec::new();
    for command in &request.commands {
        if let Command::TransferUnit { source, .. } = command {
            if !groups.contains(source) {
                groups.push(source.clone());
            }
        }
    }
    groups
}

fn swap_external_units(request: &ActRequest, source: &UnitGroup) -> Vec<(String, String)> {
    let mut units = Vec::new();
    for command in &request.commands {
        if let Command::TransferUnit {
            unit,
            title,
            source: command_source,
            ..
        } = command
        {
            if command_source == source && !units.iter().any(|(id, _)| id == unit) {
                units.push((unit.clone(), title.clone()));
            }
        }
    }
    units
}

fn swap_external_slots(
    request: &ActRequest,
    source: &UnitGroup,
    unit: &str,
) -> Vec<(usize, UnitGroup, u8, u8)> {
    request
        .commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| match command {
            Command::TransferUnit {
                unit: id,
                source: command_source,
                target,
                line,
                flank,
                ..
            } if id == unit && command_source == source => {
                Some((index, target.clone(), *line, *flank))
            }
            _ => None,
        })
        .collect()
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
        Row::Build => "build".to_owned(),
        Row::Attack => "attack".to_owned(),
        Row::Attacker { id, .. } => format!("attack {id}"),
        Row::AttackTarget { index } => attack_target_label(&request.commands[*index], request),
        Row::SwapInternal => "swap-internal".to_owned(),
        Row::SwapExternal => "swap-external".to_owned(),
        Row::Hire => "hire".to_owned(),
        Row::HirePlace { place } => place.clone(),
        Row::HireChoice { choice } => choice.clone(),
        Row::Heal => "heal".to_owned(),
        Row::Resurrect => "resurrect".to_owned(),
        Row::ActionChoice { index } => command_line(&request.commands[*index], request),
        Row::Group(group) => group.to_string(),
        Row::Unit { unit, title } => {
            if title.is_empty() {
                unit.clone()
            } else {
                format!("{title} ({unit})")
            }
        }
        Row::Slot {
            group, line, flank, ..
        } => {
            let slot = formation_slot(i32::from(*line), i32::from(*flank));
            match group {
                Some(group) => format!("{slot} in {group}"),
                None => slot,
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::prompt::decision_prompt;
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
        assert!(kind_prompt.contains("\n## Kinds\n\nmove."), "{kind_prompt}");
        assert!(!kind_prompt.contains("{{"), "{kind_prompt}");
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
        let actions_at = action_prompt.find("\n## Actions").unwrap();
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
        let actions = history.find("\n## Actions").expect("actions");
        assert!(earlier < actions, "{history}");
        assert!(history.contains("turn 2: 0. end turn"), "{history}");
        let details = prompt.find("Details from the game").expect("details");
        let actions = prompt.find("\n## Actions").expect("actions");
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

    #[test]
    fn journal_is_its_own_tab() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let mut request = turn.request;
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
        let all = situation_text(Some(&request), SituationTab::All);
        assert!(!all.contains("journal:"), "{all}");
        assert!(all.contains("objective:"), "{all}");
        let journal = situation_text(Some(&request), SituationTab::Journal);
        assert!(journal.contains("journal: The Pass"), "{journal}");
        assert!(journal.contains("  Winter is coming."), "{journal}");
        assert!(
            journal.contains("  turn 3 Squire: The road is clear."),
            "{journal}"
        );
        assert!(!journal.contains("gold"), "{journal}");
    }

    #[test]
    fn opening_a_stack_shows_its_card() {
        let (turn, _reply) = turn(vec![Command::EndTurn]);
        let mut app = App::new();
        app.push(turn);
        let line = app
            .sections()
            .into_iter()
            .flat_map(|section| section.lines)
            .find(|line| line.text.contains("you s @"))
            .expect("stack line");
        let detail = line.detail.expect("stack detail");
        app.open_detail_ref(detail);
        let card = app.detail_text().expect("stack card");
        assert_eq!(card.title, "stack s");
        assert!(card.body.contains("position: 4,5"), "{}", card.body);
        app.close_detail();
        assert!(app.detail_text().is_none());
    }

    #[test]
    fn swap_commands_flow_through_group_unit_and_slot_pickers() {
        let (turn, rx) = turn(vec![
            Command::SwapUnit {
                unit: "u1".into(),
                title: "Archer".into(),
                group: UnitGroup::Stack("s".into()),
                line: 0,
                flank: 1,
            },
            Command::EndTurn,
            Command::SwapUnit {
                unit: "u1".into(),
                title: "Archer".into(),
                group: UnitGroup::Stack("s".into()),
                line: 1,
                flank: 1,
            },
        ]);
        let mut app = App::new();
        app.push(turn);
        let labels = app.row_labels();
        assert!(labels.iter().any(|line| line == "swap-internal"));
        assert!(!labels.iter().any(|line| line.starts_with("swap Archer")));
        let index = labels
            .iter()
            .position(|line| line == "swap-internal")
            .unwrap();
        app.activate(index);
        let flow = app.flow().expect("swap flow");
        assert_eq!(flow.title, "Swap internal");
        assert_eq!(flow.steps, ["Group", "Unit", "Position", "Confirm"]);
        assert_eq!(flow.step, 0);
        assert!(app
            .command_labels()
            .iter()
            .any(|line| line == "swap-internal"));
        assert_eq!(app.row_labels(), vec!["stack s"]);
        app.activate(0);
        assert_eq!(app.flow().expect("unit step").step, 1);
        app.flow_step_to(0);
        assert_eq!(app.flow().expect("group step").step, 0);
        app.activate(0);
        assert!(app.row_labels()[0].contains("Archer"));
        app.activate(0);
        assert_eq!(app.flow().expect("slot step").step, 2);
        assert_eq!(app.row_labels().len(), 2);
        app.activate(1);
        let confirm = app.flow().expect("confirm step");
        assert_eq!(confirm.step, 3);
        assert!(confirm.summary.expect("summary").contains("swap Archer"));
        app.confirm_flow();
        assert!(app.flow().is_none());
        assert_eq!(rx.try_recv().unwrap(), 2);
    }

    #[test]
    fn swap_external_flow_chooses_source_group_unit_and_target_slot() {
        let (turn, rx) = turn(vec![
            Command::EndTurn,
            Command::TransferUnit {
                unit: "u1".into(),
                title: "Archer".into(),
                source: UnitGroup::City("cap".into()),
                target: UnitGroup::Stack("s".into()),
                line: 0,
                flank: 0,
            },
            Command::TransferUnit {
                unit: "u1".into(),
                title: "Archer".into(),
                source: UnitGroup::City("cap".into()),
                target: UnitGroup::Stack("s".into()),
                line: 1,
                flank: 0,
            },
        ]);
        let mut app = App::new();
        app.push(turn);
        let labels = app.row_labels();
        assert!(labels.iter().any(|line| line == "swap-external"));
        assert!(!labels
            .iter()
            .any(|line| line.starts_with("transfer Archer")));
        let index = labels
            .iter()
            .position(|line| line == "swap-external")
            .unwrap();
        app.activate(index);
        let flow = app.flow().expect("swap flow");
        assert_eq!(flow.title, "Swap external");
        assert_eq!(flow.steps, ["Source", "Unit", "Position", "Confirm"]);
        assert_eq!(app.row_labels(), vec!["city cap"]);
        app.activate(0);
        assert_eq!(app.flow().expect("unit step").step, 1);
        assert!(app.row_labels()[0].contains("Archer"));
        app.cancel_flow();
        assert!(app.flow().is_none());
        assert!(app
            .command_labels()
            .iter()
            .any(|line| line == "swap-external"));
        let index = app
            .row_labels()
            .iter()
            .position(|line| line == "swap-external")
            .unwrap();
        app.activate(index);
        app.activate(0);
        app.activate(0);
        let slots = app.row_labels();
        assert_eq!(slots.len(), 2);
        assert!(slots[0].contains("in stack s"), "{slots:?}");
        app.activate(1);
        let confirm = app.flow().expect("confirm step");
        assert_eq!(confirm.step, 3);
        assert!(confirm
            .summary
            .expect("summary")
            .contains("transfer Archer"));
        app.confirm_flow();
        assert_eq!(rx.try_recv().unwrap(), 2);
    }

    #[test]
    fn hire_flow_chooses_where_who_and_confirms() {
        let (turn, rx) = turn(vec![
            Command::HireUnit {
                city: "cap".into(),
                unit: "u1".into(),
                title: "Archer".into(),
                cost: "50 gold".into(),
                line: 0,
                flank: 0,
            },
            Command::HireUnit {
                city: "cap".into(),
                unit: "u2".into(),
                title: "Guard".into(),
                cost: "60 gold".into(),
                line: 0,
                flank: 0,
            },
            Command::HireUnit {
                city: "cap".into(),
                unit: "u1".into(),
                title: "Archer".into(),
                cost: "50 gold".into(),
                line: 1,
                flank: 0,
            },
        ]);
        let mut app = App::new();
        app.push(turn);
        let labels = app.row_labels();
        assert!(labels.iter().any(|line| line == "hire"));
        assert!(!labels.iter().any(|line| line.starts_with("hire Archer")));
        let index = labels.iter().position(|line| line == "hire").unwrap();
        app.activate(index);
        let flow = app.flow().expect("hire flow");
        assert_eq!(flow.title, "Hire");
        assert_eq!(flow.steps, ["Where", "Who", "Confirm"]);
        assert_eq!(flow.step, 0);
        assert_eq!(app.row_labels().len(), 2);
        app.activate(0);
        assert_eq!(app.flow().expect("who step").step, 1);
        let choices = app.row_labels();
        assert_eq!(choices.len(), 2);
        assert!(choices[1].contains("Guard"), "{choices:?}");
        app.activate(1);
        let confirm = app.flow().expect("confirm step");
        assert_eq!(confirm.step, 2);
        assert!(confirm.summary.expect("summary").contains("hire Guard"));
        app.confirm_flow();
        assert!(app.flow().is_none());
        assert_eq!(rx.try_recv().unwrap(), 1);
    }

    #[test]
    fn attack_flow_chooses_attacker_target_with_cost_and_confirms() {
        let (turn, rx) = turn(vec![
            Command::EndTurn,
            Command::AttackStack {
                stack: "s".into(),
                target: "e".into(),
            },
        ]);
        let Turn { mut request, reply } = turn;
        request.stacks.push(StackView {
            id: "e".into(),
            owner: 2,
            x: 6,
            y: 5,
            movement: 0,
            own: false,
            units: vec![],
        });
        let mut rows = vec!["04".repeat(8); 8];
        rows[5] = (0..8)
            .map(|x| if x == 6 { "02" } else { "04" })
            .collect::<String>();
        request.map = Some(MapView {
            width: 8,
            height: 8,
            rows,
        });
        let mut app = App::new();
        app.push(Turn { request, reply });
        let labels = app.row_labels();
        assert!(labels.iter().any(|line| line == "attack"));
        assert!(!labels.iter().any(|line| line.starts_with("attack s")));
        let index = labels.iter().position(|line| line == "attack").unwrap();
        app.activate(index);
        let flow = app.flow().expect("attack flow");
        assert_eq!(flow.title, "Attack");
        assert_eq!(flow.steps, ["Attacker", "Target", "Confirm"]);
        assert_eq!(flow.step, 0);
        assert_eq!(app.row_labels(), vec!["attack s"]);
        app.activate(0);
        assert_eq!(app.flow().expect("target step").step, 1);
        let targets = app.row_labels();
        assert_eq!(targets.len(), 1);
        assert!(targets[0].contains("enemy e @ 6,5"), "{targets:?}");
        assert!(targets[0].contains("[4 MP]"), "{targets:?}");
        app.activate(0);
        let confirm = app.flow().expect("confirm step");
        assert_eq!(confirm.step, 2);
        assert!(confirm.summary.expect("summary").contains("attack s -> e"));
        app.confirm_flow();
        assert!(app.flow().is_none());
        assert_eq!(rx.try_recv().unwrap(), 1);
    }

    #[test]
    fn build_flow_chooses_building_and_confirms() {
        let (turn, rx) = turn(vec![
            Command::EndTurn,
            Command::Build {
                building: "wall".into(),
                title: "Wall".into(),
                cost: "100 gold".into(),
            },
            Command::Build {
                building: "tower".into(),
                title: "Tower".into(),
                cost: "200 gold".into(),
            },
        ]);
        let mut app = App::new();
        app.push(turn);
        let labels = app.row_labels();
        assert!(labels.iter().any(|line| line == "build"));
        assert!(!labels.iter().any(|line| line.starts_with("build Wall")));
        let index = labels.iter().position(|line| line == "build").unwrap();
        app.activate(index);
        let flow = app.flow().expect("build flow");
        assert_eq!(flow.title, "Build");
        assert_eq!(flow.steps, ["Building", "Confirm"]);
        assert_eq!(flow.step, 0);
        let choices = app.row_labels();
        assert_eq!(choices.len(), 2);
        assert!(choices[1].contains("Tower"), "{choices:?}");
        app.activate(1);
        let confirm = app.flow().expect("confirm step");
        assert_eq!(confirm.step, 1);
        assert!(confirm.summary.expect("summary").contains("build Tower"));
        app.confirm_flow();
        assert!(app.flow().is_none());
        assert_eq!(rx.try_recv().unwrap(), 2);
    }

    #[test]
    fn heal_and_resurrect_flows_confirm() {
        let (turn1, rx1) = turn(vec![
            Command::HealUnit {
                unit: "u1".into(),
                group: UnitGroup::Stack("s".into()),
            },
            Command::HealUnit {
                unit: "u2".into(),
                group: UnitGroup::Stack("s".into()),
            },
            Command::ResurrectUnit {
                unit: "u3".into(),
                group: UnitGroup::City("cap".into()),
            },
        ]);
        let mut app = App::new();
        app.push(turn1);
        let labels = app.row_labels();
        assert!(labels.iter().any(|line| line == "heal"));
        assert!(labels.iter().any(|line| line == "resurrect"));
        assert!(!labels.iter().any(|line| line.starts_with("heal u1")));
        let heal_index = labels.iter().position(|line| line == "heal").unwrap();
        app.activate(heal_index);
        let flow = app.flow().expect("heal flow");
        assert_eq!(flow.title, "Heal");
        assert_eq!(flow.steps, ["Unit", "Confirm"]);
        assert_eq!(app.row_labels().len(), 2);
        app.activate(1);
        let confirm = app.flow().expect("heal confirm");
        assert_eq!(confirm.step, 1);
        assert!(confirm.summary.expect("summary").contains("heal u2"));
        app.confirm_flow();
        assert_eq!(rx1.try_recv().unwrap(), 1);

        let (turn2, rx2) = turn(vec![
            Command::ResurrectUnit {
                unit: "u3".into(),
                group: UnitGroup::City("cap".into()),
            },
            Command::EndTurn,
        ]);
        let mut app = App::new();
        app.push(turn2);
        let labels = app.row_labels();
        let index = labels.iter().position(|line| line == "resurrect").unwrap();
        app.activate(index);
        let flow = app.flow().expect("resurrect flow");
        assert_eq!(flow.title, "Resurrect");
        assert_eq!(flow.steps, ["Unit", "Confirm"]);
        assert_eq!(app.row_labels(), vec!["resurrect u3 in city cap"]);
        app.activate(0);
        let confirm = app.flow().expect("resurrect confirm");
        assert_eq!(confirm.step, 1);
        assert!(confirm
            .summary
            .expect("summary")
            .contains("resurrect u3 in city cap"));
        app.confirm_flow();
        assert!(app.flow().is_none());
        assert_eq!(rx2.try_recv().unwrap(), 0);
    }
}

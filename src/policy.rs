use crate::protocol::{ActRequest, Command, Phase};

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error("no legal commands in the snapshot")]
    Empty,
    #[error("the chosen command is missing from the snapshot")]
    Missing,
}

/// Picks one offered command.
///
/// On the map it walks toward the nearest visible enemy stack, leaves a city
/// when it cannot, and otherwise ends the turn. In battle it attacks the
/// lowest-hitpoint enemy, then defends, then skips.
pub fn choose(request: &ActRequest) -> Result<u16, PolicyError> {
    if request.commands.is_empty() {
        return Err(PolicyError::Empty);
    }
    let index = match request.phase {
        Phase::World => choose_world(request),
        Phase::Battle => choose_battle(request),
    };
    usize::from(index)
        .lt(&request.commands.len())
        .then_some(index)
        .ok_or(PolicyError::Missing)
}

fn choose_world(request: &ActRequest) -> u16 {
    let enemies: Vec<(i32, i32)> = request
        .stacks
        .iter()
        .filter(|stack| !stack.own)
        .map(|stack| (stack.x, stack.y))
        .collect();
    let recommended_upgrade = request.leader_upgrade.as_ref().and_then(|upgrade| {
        upgrade
            .options
            .iter()
            .find(|option| option.recommended && option.available)
            .map(|option| option.upgrade.as_str())
    });
    let mut best_move: Option<(u16, i32)> = None;
    let mut attack: Option<u16> = None;
    let mut attack_ruin: Option<u16> = None;
    let mut pick_up_bag: Option<u16> = None;
    let mut visit_site: Option<u16> = None;
    let mut exit: Option<u16> = None;
    let mut end_turn: Option<u16> = None;
    let mut continue_hotseat: Option<u16> = None;
    let mut learn_recommended: Option<u16> = None;
    let mut learn_upgrade: Option<u16> = None;
    let mut postpone_upgrade: Option<u16> = None;
    let mut confirm: Option<u16> = None;
    let mut moves = 0u16;

    for (position, command) in request.commands.iter().enumerate() {
        let index = position as u16;
        match command {
            Command::ContinueHotseatTurn => {
                continue_hotseat.get_or_insert(index);
            }
            Command::LearnLeaderUpgrade { upgrade, .. } => {
                if recommended_upgrade == Some(upgrade.as_str()) {
                    learn_recommended.get_or_insert(index);
                } else {
                    learn_upgrade.get_or_insert(index);
                }
            }
            Command::PostponeLeaderUpgrade { .. } => {
                postpone_upgrade.get_or_insert(index);
            }
            Command::Confirm => {
                confirm.get_or_insert(index);
            }
            Command::AttackStack { stack, .. }
                if request
                    .stacks
                    .iter()
                    .any(|view| view.id == *stack && view.own) =>
            {
                attack.get_or_insert(index);
            }
            Command::AttackRuin { stack, .. }
                if request
                    .stacks
                    .iter()
                    .any(|view| view.id == *stack && view.own) =>
            {
                attack_ruin.get_or_insert(index);
            }
            Command::PickUpBag { stack, .. }
                if request
                    .stacks
                    .iter()
                    .any(|view| view.id == *stack && view.own) =>
            {
                pick_up_bag.get_or_insert(index);
            }
            Command::VisitSite { stack, .. }
                if request
                    .stacks
                    .iter()
                    .any(|view| view.id == *stack && view.own) =>
            {
                visit_site.get_or_insert(index);
            }
            Command::MoveStack { stack, x, y }
                if !enemies.is_empty()
                    && request
                        .stacks
                        .iter()
                        .any(|view| view.id == *stack && view.own) =>
            {
                moves += 1;
                let score = enemies
                    .iter()
                    .map(|(enemy_x, enemy_y)| (x - enemy_x).abs() + (y - enemy_y).abs())
                    .min()
                    .unwrap_or(i32::MAX);
                if best_move.map(|(_, best)| score < best).unwrap_or(true) {
                    best_move = Some((index, score));
                }
            }
            Command::ExitStack { .. } => {
                exit.get_or_insert(index);
            }
            Command::EndTurn => end_turn = Some(index),
            _ => {}
        }
    }

    let (index, distance, reason) = if let Some(index) = continue_hotseat {
        (index, None, "continue_hotseat")
    } else if let Some(index) = learn_recommended {
        (index, None, "learn_recommended")
    } else if let Some(index) = learn_upgrade {
        (index, None, "learn_leader_upgrade")
    } else if let Some(index) = postpone_upgrade {
        (index, None, "postpone_leader_upgrade")
    } else if let Some(index) = attack {
        (index, None, "attack_enemy")
    } else if let Some(index) = attack_ruin {
        (index, None, "attack_ruin")
    } else if let Some(index) = pick_up_bag {
        (index, None, "pick_up_bag")
    } else if let Some(index) = visit_site {
        (index, None, "visit_site")
    } else if let Some((index, distance)) = best_move {
        (index, Some(distance), "nearest_enemy")
    } else if let Some(index) = exit {
        (index, None, "exit_city")
    } else if let Some(index) = confirm {
        (index, None, "confirm")
    } else if let Some(index) = end_turn {
        (index, None, "end_turn")
    } else {
        (0, None, "fallback")
    };
    log_world(request, index, moves, distance, reason);
    index
}

fn choose_battle(request: &ActRequest) -> u16 {
    let mut best_attack: Option<(u16, i32)> = None;
    let mut defend: Option<u16> = None;
    let mut skip: Option<u16> = None;
    let mut confirm: Option<u16> = None;
    let mut attacks = 0u16;

    for (position, command) in request.commands.iter().enumerate() {
        let index = position as u16;
        match command {
            Command::AttackUnit { target, .. } => {
                let hp = request
                    .battle_units
                    .iter()
                    .find(|unit| unit.id == *target)
                    .map(|unit| unit.hp)
                    .unwrap_or(i32::MAX);
                if hp <= 0 {
                    continue;
                }
                attacks += 1;
                if best_attack.map(|(_, best)| hp < best).unwrap_or(true) {
                    best_attack = Some((index, hp));
                }
            }
            Command::Defend { .. } => defend = Some(index),
            Command::Skip { .. } => {
                skip.get_or_insert(index);
            }
            Command::Confirm => {
                confirm.get_or_insert(index);
            }
            _ => {}
        }
    }

    let (index, target_hp, reason) = if let Some((index, target_hp)) = best_attack {
        (index, Some(target_hp), "weakest_enemy")
    } else if let Some(index) = defend {
        (index, None, "defend")
    } else if let Some(index) = skip {
        (index, None, "skip")
    } else if let Some(index) = confirm {
        (index, None, "confirm")
    } else {
        (0, None, "fallback")
    };
    log_battle(request, index, attacks, target_hp, reason);
    index
}

fn log_world(
    request: &ActRequest,
    index: u16,
    moves: u16,
    distance: Option<i32>,
    reason: &'static str,
) {
    let action = command_text(request, index);
    let enemies = stacks_text(request, false);
    let own_stacks = stacks_text(request, true);
    match distance {
        Some(distance) => tracing::info!(
            player_id = request.player_id,
            turn = request.turn,
            enemies = %enemies,
            own_stacks = %own_stacks,
            moves,
            index,
            distance,
            action = %action,
            reason,
            "decision"
        ),
        None => tracing::info!(
            player_id = request.player_id,
            turn = request.turn,
            enemies = %enemies,
            own_stacks = %own_stacks,
            moves,
            index,
            action = %action,
            reason,
            "decision"
        ),
    }
}

fn log_battle(
    request: &ActRequest,
    index: u16,
    attacks: u16,
    target_hp: Option<i32>,
    reason: &'static str,
) {
    let action = command_text(request, index);
    let units = battle_units_text(request);
    let battle_unit = match request.battle_unit {
        Some(unit) => unit.to_string(),
        None => "-".to_owned(),
    };
    match target_hp {
        Some(target_hp) => tracing::info!(
            player_id = request.player_id,
            turn = request.turn,
            battle_unit = %battle_unit,
            units = %units,
            attacks,
            index,
            target_hp,
            action = %action,
            reason,
            "decision"
        ),
        None => tracing::info!(
            player_id = request.player_id,
            turn = request.turn,
            battle_unit = %battle_unit,
            units = %units,
            attacks,
            index,
            action = %action,
            reason,
            "decision"
        ),
    }
}

fn command_text(request: &ActRequest, index: u16) -> String {
    request
        .commands
        .get(usize::from(index))
        .map(ToString::to_string)
        .unwrap_or_else(|| "missing".to_owned())
}

fn stacks_text(request: &ActRequest, own: bool) -> String {
    let text = request
        .stacks
        .iter()
        .filter(|stack| stack.own == own)
        .map(|stack| format!("{}@{},{}", stack.id, stack.x, stack.y))
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        "-".to_owned()
    } else {
        text
    }
}

fn battle_units_text(request: &ActRequest) -> String {
    let text = request
        .battle_units
        .iter()
        .map(|unit| format!("{} {} hp={} own={}", unit.id, unit.side, unit.hp, unit.own))
        .collect::<Vec<_>>()
        .join("; ");
    if text.is_empty() {
        "-".to_owned()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::*;

    fn world(commands: Vec<Command>, stacks: Vec<StackView>) -> ActRequest {
        ActRequest {
            version: VERSION,
            phase: Phase::World,
            player_id: 1,
            turn: 1,
            gold: 0,
            death_mana: 0,
            rune_mana: 0,
            life_mana: 0,
            infernal_mana: 0,
            grove_mana: 0,
            battle_unit: None,
            stacks,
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

    fn own(id: &str, x: i32, y: i32) -> StackView {
        StackView {
            id: id.into(),
            owner: 1,
            x,
            y,
            movement: 10,
            own: true,
            units: vec![],
        }
    }

    #[test]
    fn moves_toward_the_nearest_visible_enemy() {
        let request = world(
            vec![
                Command::EndTurn,
                Command::MoveStack {
                    stack: "hero".into(),
                    x: 0,
                    y: 0,
                },
                Command::MoveStack {
                    stack: "hero".into(),
                    x: 3,
                    y: 0,
                },
            ],
            vec![
                own("hero", 1, 0),
                StackView {
                    id: "enemy".into(),
                    owner: 2,
                    x: 4,
                    y: 0,
                    movement: 0,
                    own: false,
                    units: vec![],
                },
            ],
        );
        assert_eq!(choose(&request).unwrap(), 2);
    }

    #[test]
    fn leaves_a_city_before_ending_the_turn() {
        let request = world(
            vec![
                Command::EndTurn,
                Command::ExitStack {
                    stack: "hero".into(),
                },
            ],
            vec![own("hero", 1, 1)],
        );
        assert_eq!(choose(&request).unwrap(), 1);
    }

    #[test]
    fn ends_the_turn_when_nothing_else_is_useful() {
        let request = world(
            vec![
                Command::EndTurn,
                Command::MoveStack {
                    stack: "hero".into(),
                    x: 2,
                    y: 2,
                },
            ],
            vec![own("hero", 1, 1)],
        );
        assert_eq!(choose(&request).unwrap(), 0);
    }

    #[test]
    fn attacks_an_unexplored_ruin() {
        let request = world(
            vec![
                Command::EndTurn,
                Command::MoveStack {
                    stack: "hero".into(),
                    x: 3,
                    y: 0,
                },
                Command::AttackRuin {
                    stack: "hero".into(),
                    target: "ruin1".into(),
                },
            ],
            vec![own("hero", 1, 0)],
        );
        assert_eq!(choose(&request).unwrap(), 2);
    }

    #[test]
    fn attacks_an_enemy_before_walking_toward_it() {
        let request = world(
            vec![
                Command::EndTurn,
                Command::MoveStack {
                    stack: "hero".into(),
                    x: 3,
                    y: 0,
                },
                Command::AttackStack {
                    stack: "hero".into(),
                    target: "enemy".into(),
                },
            ],
            vec![
                own("hero", 1, 0),
                StackView {
                    id: "enemy".into(),
                    owner: 2,
                    x: 4,
                    y: 0,
                    movement: 0,
                    own: false,
                    units: vec![],
                },
            ],
        );
        assert_eq!(choose(&request).unwrap(), 2);
    }

    #[test]
    fn chooses_the_recommended_leader_upgrade() {
        let mut request = world(
            vec![
                Command::PostponeLeaderUpgrade {
                    stack: "hero".into(),
                },
                Command::LearnLeaderUpgrade {
                    stack: "hero".into(),
                    upgrade: "other".into(),
                    title: "Other".into(),
                },
                Command::LearnLeaderUpgrade {
                    stack: "hero".into(),
                    upgrade: "banner".into(),
                    title: "Banner".into(),
                },
            ],
            vec![own("hero", 1, 0)],
        );
        request.leader_upgrade = Some(LeaderUpgradeView {
            stack: "hero".into(),
            leader: "Hero".into(),
            level: 2,
            pending: 1,
            options: vec![LeaderUpgradeOptionView {
                upgrade: "banner".into(),
                name: "Banner".into(),
                description: String::new(),
                recommended: true,
                available: true,
                error: String::new(),
            }],
        });
        assert_eq!(choose(&request).unwrap(), 2);
    }

    #[test]
    fn continues_a_hotseat_turn() {
        let mut request = world(
            vec![Command::EndTurn, Command::ContinueHotseatTurn],
            vec![own("hero", 1, 0)],
        );
        request.hotseat_turn = Some(HotseatTurnView {
            player_id: 2,
            lord_name: "Lord".into(),
            race_name: "Undead Hordes".into(),
        });
        assert_eq!(choose(&request).unwrap(), 1);
    }

    #[test]
    fn confirms_a_reward() {
        let mut request = world(vec![Command::Confirm], vec![]);
        request.reward = Some("You are victorious!\nGold 200".into());
        assert_eq!(choose(&request).unwrap(), 0);
    }

    #[test]
    fn picks_up_a_bag_before_walking() {
        let request = world(
            vec![
                Command::MoveStack {
                    stack: "s".into(),
                    x: 3,
                    y: 3,
                },
                Command::PickUpBag {
                    stack: "s".into(),
                    bag: "b1".into(),
                    x: 2,
                    y: 2,
                },
            ],
            vec![own("s", 0, 0)],
        );
        assert_eq!(choose(&request).unwrap(), 1);
    }

    #[test]
    fn visits_a_site() {
        let request = world(
            vec![
                Command::EndTurn,
                Command::VisitSite {
                    stack: "s".into(),
                    site: "m".into(),
                    title: "Merchant".into(),
                    x: 2,
                    y: 2,
                },
            ],
            vec![own("s", 0, 0)],
        );
        assert_eq!(choose(&request).unwrap(), 1);
    }

    #[test]
    fn attacks_the_weakest_enemy() {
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
                    hp: 100,
                    max_hp: 100,
                    level: 1,
                    definition: "a".into(),
                    attack: String::new(),
                },
                BattleUnitView {
                    id: 2,
                    side: Side::Defender,
                    own: false,
                    line: 0,
                    flank: 0,
                    hp: 40,
                    max_hp: 40,
                    level: 1,
                    definition: "b".into(),
                    attack: String::new(),
                },
                BattleUnitView {
                    id: 3,
                    side: Side::Defender,
                    own: false,
                    line: 0,
                    flank: 0,
                    hp: 10,
                    max_hp: 30,
                    level: 1,
                    definition: "c".into(),
                    attack: String::new(),
                },
            ],
            commands: vec![
                Command::AttackUnit {
                    attacker: 1,
                    target: 2,
                },
                Command::AttackUnit {
                    attacker: 1,
                    target: 3,
                },
                Command::Defend { unit: 1 },
            ],
        };
        assert_eq!(choose(&request).unwrap(), 1);
    }
}

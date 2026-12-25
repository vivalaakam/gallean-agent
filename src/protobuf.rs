tonic::include_proto!("gallean.protocol");

use crate::protocol as model;
use model::{fail, ProtocolResult};

impl TryFrom<Phase> for model::Phase {
    type Error = model::ProtocolError;
    fn try_from(value: Phase) -> ProtocolResult<Self> {
        match value {
            Phase::World => Ok(Self::World),
            Phase::Battle => Ok(Self::Battle),
            _ => Err(fail("unknown phase")),
        }
    }
}

impl TryFrom<Side> for model::Side {
    type Error = model::ProtocolError;
    fn try_from(value: Side) -> ProtocolResult<Self> {
        match value {
            Side::Attacker => Ok(Self::Attacker),
            Side::Defender => Ok(Self::Defender),
            _ => Err(fail("unknown side")),
        }
    }
}

impl TryFrom<UnitGroup> for model::UnitGroup {
    type Error = model::ProtocolError;
    fn try_from(value: UnitGroup) -> ProtocolResult<Self> {
        match UnitGroupKind::try_from(value.kind) {
            Ok(UnitGroupKind::Stack) => Ok(Self::Stack(checked_string(value.id)?)),
            Ok(UnitGroupKind::City) => Ok(Self::City(checked_string(value.id)?)),
            _ => Err(fail("unknown unit group")),
        }
    }
}

impl TryFrom<Snapshot> for model::ActRequest {
    type Error = model::ProtocolError;
    fn try_from(value: Snapshot) -> ProtocolResult<Self> {
        if value.version != u32::from(model::VERSION) {
            return Err(fail("unsupported version"));
        }
        if value.commands.len() > model::MAX_COMMANDS {
            return Err(fail("too many commands"));
        }
        for (index, command) in value.commands.iter().enumerate() {
            if command.index as usize != index {
                return Err(fail("command index is not its position"));
            }
        }
        Ok(Self {
            version: u16::try_from(value.version)
                .map_err(|_| fail("numeric field out of range"))?,
            phase: Phase::try_from(value.phase)
                .map_err(|_| fail("unknown enum value"))?
                .try_into()?,
            player_id: value.player_id,
            turn: value.turn,
            gold: value.gold,
            death_mana: value.death_mana,
            rune_mana: value.rune_mana,
            life_mana: value.life_mana,
            infernal_mana: value.infernal_mana,
            grove_mana: value.grove_mana,
            battle_unit: value.battle_unit,
            stacks: value
                .stacks
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
            cities: value
                .cities
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
            buildings: value
                .buildings
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
            ruins: value
                .ruins
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
            map: value.map.map(TryInto::try_into).transpose()?,
            objects: value
                .objects
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
            leader_upgrade: value.leader_upgrade.map(TryInto::try_into).transpose()?,
            hotseat_turn: value.hotseat_turn.map(TryInto::try_into).transpose()?,
            reward: value.reward.map(checked_string).transpose()?,
            dialog: value.dialog.map(TryInto::try_into).transpose()?,
            income: value.income.map(TryInto::try_into).transpose()?,
            objective: value.objective.map(checked_string).transpose()?,
            journal: value
                .journal
                .ok_or_else(|| fail("missing journal_view"))?
                .try_into()?,
            goals: value
                .goals
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
            battle_units: value
                .battle_units
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
            commands: value
                .commands
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
        })
    }
}

impl TryFrom<StackView> for model::StackView {
    type Error = model::ProtocolError;
    fn try_from(value: StackView) -> ProtocolResult<Self> {
        Ok(Self {
            id: checked_string(value.id)?,
            owner: value.owner,
            x: value.x,
            y: value.y,
            movement: value.movement,
            own: value.own,
            units: value
                .units
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
        })
    }
}

impl TryFrom<UnitView> for model::UnitView {
    type Error = model::ProtocolError;
    fn try_from(value: UnitView) -> ProtocolResult<Self> {
        Ok(Self {
            id: checked_string(value.id)?,
            definition: checked_string(value.definition)?,
            hp: value.hp,
            max_hp: value.max_hp,
            level: value.level,
            line: value
                .line
                .map(|value| u8::try_from(value).map_err(|_| fail("formation field out of range")))
                .transpose()?,
            flank: value
                .flank
                .map(|value| u8::try_from(value).map_err(|_| fail("formation field out of range")))
                .transpose()?,
        })
    }
}

impl TryFrom<CityView> for model::CityView {
    type Error = model::ProtocolError;
    fn try_from(value: CityView) -> ProtocolResult<Self> {
        Ok(Self {
            id: checked_string(value.id)?,
            name: checked_string(value.name)?,
            owner: value.owner,
            x: value.x,
            y: value.y,
            entrance_x: value.entrance_x,
            entrance_y: value.entrance_y,
            own: value.own,
            units: value
                .units
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
        })
    }
}

impl TryFrom<BuildingView> for model::BuildingView {
    type Error = model::ProtocolError;
    fn try_from(value: BuildingView) -> ProtocolResult<Self> {
        Ok(Self {
            id: checked_string(value.id)?,
            name: checked_string(value.name)?,
            cost: checked_string(value.cost)?,
            acquired: value.acquired,
        })
    }
}

impl TryFrom<JournalView> for model::JournalView {
    type Error = model::ProtocolError;
    fn try_from(value: JournalView) -> ProtocolResult<Self> {
        Ok(Self {
            title: checked_string(value.title)?,
            briefing: checked_string(value.briefing)?,
            entries: value
                .entries
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
        })
    }
}

impl TryFrom<JournalEntry> for model::JournalEntry {
    type Error = model::ProtocolError;
    fn try_from(value: JournalEntry) -> ProtocolResult<Self> {
        Ok(Self {
            turn: value.turn,
            speaker: checked_string(value.speaker)?,
            emote: checked_string(value.emote)?,
            text: checked_string(value.text)?,
        })
    }
}

impl TryFrom<MapGoalView> for model::MapGoalView {
    type Error = model::ProtocolError;
    fn try_from(value: MapGoalView) -> ProtocolResult<Self> {
        Ok(Self {
            kind: checked_string(value.kind)?,
            id: checked_string(value.id)?,
            name: checked_string(value.name)?,
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        })
    }
}

impl TryFrom<RuinView> for model::RuinView {
    type Error = model::ProtocolError;
    fn try_from(value: RuinView) -> ProtocolResult<Self> {
        Ok(Self {
            id: checked_string(value.id)?,
            name: checked_string(value.name)?,
            x: value.x,
            y: value.y,
        })
    }
}

impl TryFrom<MapView> for model::MapView {
    type Error = model::ProtocolError;
    fn try_from(value: MapView) -> ProtocolResult<Self> {
        Ok(Self {
            width: value.width,
            height: value.height,
            rows: value
                .rows
                .into_iter()
                .map(checked_string)
                .collect::<ProtocolResult<_>>()?,
        })
    }
}

impl TryFrom<MapObjectView> for model::MapObjectView {
    type Error = model::ProtocolError;
    fn try_from(value: MapObjectView) -> ProtocolResult<Self> {
        Ok(Self {
            id: checked_string(value.id)?,
            kind: checked_string(value.kind)?,
            name: checked_string(value.name)?,
            own: value.own,
            x: value.x,
            y: value.y,
            entrance_x: value.entrance_x,
            entrance_y: value.entrance_y,
        })
    }
}

impl TryFrom<LeaderUpgradeView> for model::LeaderUpgradeView {
    type Error = model::ProtocolError;
    fn try_from(value: LeaderUpgradeView) -> ProtocolResult<Self> {
        Ok(Self {
            stack: checked_string(value.stack)?,
            leader: checked_string(value.leader)?,
            level: value.level,
            pending: value.pending,
            options: value
                .options
                .into_iter()
                .map(TryInto::try_into)
                .collect::<ProtocolResult<_>>()?,
        })
    }
}

impl TryFrom<LeaderUpgradeOptionView> for model::LeaderUpgradeOptionView {
    type Error = model::ProtocolError;
    fn try_from(value: LeaderUpgradeOptionView) -> ProtocolResult<Self> {
        Ok(Self {
            upgrade: checked_string(value.upgrade)?,
            name: checked_string(value.name)?,
            description: checked_string(value.description)?,
            recommended: value.recommended,
            available: value.available,
            error: checked_string(value.error)?,
        })
    }
}

impl TryFrom<HotseatTurnView> for model::HotseatTurnView {
    type Error = model::ProtocolError;
    fn try_from(value: HotseatTurnView) -> ProtocolResult<Self> {
        Ok(Self {
            player_id: value.player_id,
            lord_name: checked_string(value.lord_name)?,
            race_name: checked_string(value.race_name)?,
        })
    }
}

impl TryFrom<DialogView> for model::DialogView {
    type Error = model::ProtocolError;
    fn try_from(value: DialogView) -> ProtocolResult<Self> {
        Ok(Self {
            speaker: checked_string(value.speaker)?,
            text: checked_string(value.text)?,
        })
    }
}

impl TryFrom<TurnIncomeView> for model::TurnIncomeView {
    type Error = model::ProtocolError;
    fn try_from(value: TurnIncomeView) -> ProtocolResult<Self> {
        Ok(Self {
            turn: value.turn,
            gold: value.gold,
            death_mana: value.death_mana,
            rune_mana: value.rune_mana,
            life_mana: value.life_mana,
            infernal_mana: value.infernal_mana,
            grove_mana: value.grove_mana,
        })
    }
}

impl TryFrom<BattleUnitView> for model::BattleUnitView {
    type Error = model::ProtocolError;
    fn try_from(value: BattleUnitView) -> ProtocolResult<Self> {
        Ok(Self {
            id: value.id,
            side: Side::try_from(value.side)
                .map_err(|_| fail("unknown enum value"))?
                .try_into()?,
            own: value.own,
            line: value.line,
            flank: value.flank,
            hp: value.hp,
            max_hp: value.max_hp,
            level: value.level,
            definition: checked_string(value.definition)?,
            attack: checked_string(value.attack)?,
        })
    }
}

impl TryFrom<Command> for model::Command {
    type Error = model::ProtocolError;
    fn try_from(value: Command) -> ProtocolResult<Self> {
        use command::Parameters;
        Ok(
            match (CommandKind::try_from(value.kind), value.parameters) {
                (Ok(CommandKind::EndTurn), None) => Self::EndTurn,
                (Ok(CommandKind::QuickSave), None) => Self::QuickSave,
                (Ok(CommandKind::QuickLoad), None) => Self::QuickLoad,
                (Ok(CommandKind::MoveStack), Some(Parameters::MoveStack(args))) => {
                    Self::MoveStack {
                        stack: checked_string(args.stack)?,
                        x: args.x,
                        y: args.y,
                    }
                }
                (Ok(CommandKind::ExitStack), Some(Parameters::ExitStack(args))) => {
                    Self::ExitStack { stack: args.stack }
                }
                (Ok(CommandKind::HealUnit), Some(Parameters::HealUnit(args))) => Self::HealUnit {
                    unit: checked_string(args.unit)?,
                    group: args
                        .group
                        .ok_or_else(|| fail("missing unit_group"))?
                        .try_into()?,
                },
                (Ok(CommandKind::ResurrectUnit), Some(Parameters::ResurrectUnit(args))) => {
                    Self::ResurrectUnit {
                        unit: checked_string(args.unit)?,
                        group: args
                            .group
                            .ok_or_else(|| fail("missing unit_group"))?
                            .try_into()?,
                    }
                }
                (Ok(CommandKind::Build), Some(Parameters::Build(args))) => Self::Build {
                    building: checked_string(args.building)?,
                    title: checked_string(args.title)?,
                    cost: checked_string(args.cost)?,
                },
                (Ok(CommandKind::AttackStack), Some(Parameters::AttackStack(args))) => {
                    Self::AttackStack {
                        stack: checked_string(args.stack)?,
                        target: checked_string(args.target)?,
                    }
                }
                (Ok(CommandKind::AttackRuin), Some(Parameters::AttackRuin(args))) => {
                    Self::AttackRuin {
                        stack: checked_string(args.stack)?,
                        target: checked_string(args.target)?,
                    }
                }
                (
                    Ok(CommandKind::LearnLeaderUpgrade),
                    Some(Parameters::LearnLeaderUpgrade(args)),
                ) => Self::LearnLeaderUpgrade {
                    stack: checked_string(args.stack)?,
                    upgrade: checked_string(args.upgrade)?,
                    title: checked_string(args.title)?,
                },
                (
                    Ok(CommandKind::PostponeLeaderUpgrade),
                    Some(Parameters::PostponeLeaderUpgrade(args)),
                ) => Self::PostponeLeaderUpgrade { stack: args.stack },
                (Ok(CommandKind::OpenLeaderUpgrade), Some(Parameters::OpenLeaderUpgrade(args))) => {
                    Self::OpenLeaderUpgrade { stack: args.stack }
                }
                (Ok(CommandKind::ContinueHotseatTurn), None) => Self::ContinueHotseatTurn,
                (Ok(CommandKind::PickUpBag), Some(Parameters::PickUpBag(args))) => {
                    Self::PickUpBag {
                        stack: checked_string(args.stack)?,
                        bag: checked_string(args.bag)?,
                        x: args.x,
                        y: args.y,
                    }
                }
                (Ok(CommandKind::VisitSite), Some(Parameters::VisitSite(args))) => {
                    Self::VisitSite {
                        stack: checked_string(args.stack)?,
                        site: checked_string(args.site)?,
                        title: checked_string(args.title)?,
                        x: args.x,
                        y: args.y,
                    }
                }
                (Ok(CommandKind::ResearchSpell), Some(Parameters::ResearchSpell(args))) => {
                    Self::ResearchSpell {
                        spell: checked_string(args.spell)?,
                        title: checked_string(args.title)?,
                        description: checked_string(args.description)?,
                        cost: checked_string(args.cost)?,
                    }
                }
                (Ok(CommandKind::CastSpell), Some(Parameters::CastSpell(args))) => {
                    Self::CastSpell {
                        spell: checked_string(args.spell)?,
                        title: checked_string(args.title)?,
                        description: checked_string(args.description)?,
                        cost: checked_string(args.cost)?,
                        x: args.x,
                        y: args.y,
                        affects: checked_string(args.affects)?,
                    }
                }
                (Ok(CommandKind::HireUnit), Some(Parameters::HireUnit(args))) => Self::HireUnit {
                    city: checked_string(args.city)?,
                    unit: checked_string(args.unit)?,
                    title: checked_string(args.title)?,
                    cost: checked_string(args.cost)?,
                    line: u8::try_from(args.line)
                        .map_err(|_| fail("numeric field out of range"))?,
                    flank: u8::try_from(args.flank)
                        .map_err(|_| fail("numeric field out of range"))?,
                },
                (Ok(CommandKind::SwapUnit), Some(Parameters::SwapUnit(args))) => Self::SwapUnit {
                    unit: checked_string(args.unit)?,
                    title: checked_string(args.title)?,
                    group: args
                        .group
                        .ok_or_else(|| fail("missing unit_group"))?
                        .try_into()?,
                    line: u8::try_from(args.line)
                        .map_err(|_| fail("numeric field out of range"))?,
                    flank: u8::try_from(args.flank)
                        .map_err(|_| fail("numeric field out of range"))?,
                },
                (Ok(CommandKind::TransferUnit), Some(Parameters::TransferUnit(args))) => {
                    Self::TransferUnit {
                        unit: checked_string(args.unit)?,
                        title: checked_string(args.title)?,
                        source: args
                            .source
                            .ok_or_else(|| fail("missing unit_group"))?
                            .try_into()?,
                        target: args
                            .target
                            .ok_or_else(|| fail("missing unit_group"))?
                            .try_into()?,
                        line: u8::try_from(args.line)
                            .map_err(|_| fail("numeric field out of range"))?,
                        flank: u8::try_from(args.flank)
                            .map_err(|_| fail("numeric field out of range"))?,
                    }
                }
                (Ok(CommandKind::TransferItem), Some(Parameters::TransferItem(args))) => {
                    Self::TransferItem {
                        item: checked_string(args.item)?,
                        title: checked_string(args.title)?,
                        source: args
                            .source
                            .ok_or_else(|| fail("missing unit_group"))?
                            .try_into()?,
                        target: args
                            .target
                            .ok_or_else(|| fail("missing unit_group"))?
                            .try_into()?,
                    }
                }
                (Ok(CommandKind::TransferInventory), Some(Parameters::TransferInventory(args))) => {
                    Self::TransferInventory {
                        source: args
                            .source
                            .ok_or_else(|| fail("missing unit_group"))?
                            .try_into()?,
                        target: args
                            .target
                            .ok_or_else(|| fail("missing unit_group"))?
                            .try_into()?,
                    }
                }
                (Ok(CommandKind::HireMercenary), Some(Parameters::HireMercenary(args))) => {
                    Self::HireMercenary {
                        stack: checked_string(args.stack)?,
                        site: checked_string(args.site)?,
                        site_title: checked_string(args.site_title)?,
                        unit: checked_string(args.unit)?,
                        title: checked_string(args.title)?,
                        level: args.level,
                        cost: checked_string(args.cost)?,
                        line: u8::try_from(args.line)
                            .map_err(|_| fail("numeric field out of range"))?,
                        flank: u8::try_from(args.flank)
                            .map_err(|_| fail("numeric field out of range"))?,
                    }
                }
                (Ok(CommandKind::HireLeader), Some(Parameters::HireLeader(args))) => {
                    Self::HireLeader {
                        city: checked_string(args.city)?,
                        leader: checked_string(args.leader)?,
                        title: checked_string(args.title)?,
                        description: checked_string(args.description)?,
                        cost: checked_string(args.cost)?,
                    }
                }
                (Ok(CommandKind::UpgradeCity), Some(Parameters::UpgradeCity(args))) => {
                    Self::UpgradeCity {
                        city: checked_string(args.city)?,
                        title: checked_string(args.title)?,
                        level: args.level,
                        cost: checked_string(args.cost)?,
                    }
                }
                (Ok(CommandKind::PlantRod), Some(Parameters::PlantRod(args))) => Self::PlantRod {
                    stack: checked_string(args.stack)?,
                    x: args.x,
                    y: args.y,
                    cost: checked_string(args.cost)?,
                },
                (Ok(CommandKind::RemoveRod), Some(Parameters::RemoveRod(args))) => {
                    Self::RemoveRod {
                        stack: checked_string(args.stack)?,
                        x: args.x,
                        y: args.y,
                    }
                }
                (Ok(CommandKind::Defend), Some(Parameters::Defend(args))) => {
                    Self::Defend { unit: args.unit }
                }
                (Ok(CommandKind::Wait), Some(Parameters::Wait(args))) => {
                    Self::Wait { unit: args.unit }
                }
                (Ok(CommandKind::Skip), Some(Parameters::Skip(args))) => {
                    Self::Skip { unit: args.unit }
                }
                (Ok(CommandKind::Retreat), Some(Parameters::Retreat(args))) => {
                    Self::Retreat { unit: args.unit }
                }
                (Ok(CommandKind::AttackUnit), Some(Parameters::AttackUnit(args))) => {
                    Self::AttackUnit {
                        attacker: args.attacker,
                        target: args.target,
                    }
                }
                (Ok(CommandKind::AttackTile), Some(Parameters::AttackTile(args))) => {
                    Self::AttackTile {
                        attacker: args.attacker,
                        side: Side::try_from(args.side)
                            .map_err(|_| fail("unknown enum value"))?
                            .try_into()?,
                        line: u8::try_from(args.line)
                            .map_err(|_| fail("numeric field out of range"))?,
                        flank: u8::try_from(args.flank)
                            .map_err(|_| fail("numeric field out of range"))?,
                    }
                }
                (Ok(CommandKind::Confirm), None) => Self::Confirm,
                _ => return Err(fail("unknown command kind or mismatched parameters")),
            },
        )
    }
}

pub fn decode_act(request: ActRequest) -> ProtocolResult<model::ActRequest> {
    request
        .snapshot
        .ok_or_else(|| fail("missing snapshot"))?
        .try_into()
}

pub(crate) fn act_response(command: u16) -> ActResponse {
    ActResponse {
        version: u32::from(model::VERSION),
        command: Some(u32::from(command)),
    }
}

pub fn decode_result(result: ControlResult) -> ProtocolResult<model::ToolResult> {
    let status =
        ControlStatus::try_from(result.status).map_err(|_| fail("unknown control status"))?;
    if status == ControlStatus::Unspecified {
        return Err(fail("missing control status"));
    }
    for id in [&result.epoch, &result.session, &result.decision]
        .into_iter()
        .flatten()
    {
        if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(fail("invalid game control identifier"));
        }
    }
    let inspected = result
        .units
        .into_iter()
        .map(|card| model::Inspected {
            kind: "unit".into(),
            id: card.id,
            text: card.text,
        })
        .chain(result.items.into_iter().map(|card| model::Inspected {
            kind: "item".into(),
            id: card.id,
            text: card.text,
        }))
        .chain(result.stacks.into_iter().map(|card| model::Inspected {
            kind: "stack".into(),
            id: card.id,
            text: card.text,
        }))
        .chain(result.cities.into_iter().map(|card| model::Inspected {
            kind: "city".into(),
            id: card.id,
            text: card.text,
        }))
        .collect();
    Ok(model::ToolResult {
        status: status
            .as_str_name()
            .trim_start_matches("CONTROL_STATUS_")
            .to_ascii_lowercase(),
        phrase: result.phrase,
        epoch: result.epoch,
        sequence: result.sequence,
        session: result.session,
        decision: result.decision,
        nonce: result.nonce,
        snapshot: result.snapshot.map(TryInto::try_into).transpose()?,
        report: result.report,
        play_id: result
            .play_id
            .and_then(|id| uuid::Uuid::parse_str(&id).ok()),
        inspected,
        logs: result
            .logs
            .into_iter()
            .map(|line| {
                let source = match LogSource::try_from(line.source) {
                    Ok(LogSource::Battle) => model::LogSource::Battle,
                    Ok(LogSource::World) | Ok(LogSource::Unspecified) => model::LogSource::World,
                    Err(_) => return Err(fail("unknown log source")),
                };
                Ok(model::LogLine {
                    sequence: line.sequence,
                    source,
                    text: line.text,
                })
            })
            .collect::<ProtocolResult<_>>()?,
        log_sequence: result.log_sequence,
    })
}

pub fn observe(quick_actions: bool, if_nonce: Option<u64>) -> ControlCommand {
    ControlCommand {
        tool: ToolKind::Observe as i32,
        arguments: Some(ControlArguments {
            quick_actions,
            if_nonce,
            ..Default::default()
        }),
    }
}

pub fn act(nonce: u64, command: u16) -> ControlCommand {
    ControlCommand {
        tool: ToolKind::Act as i32,
        arguments: Some(ControlArguments {
            nonce: Some(nonce),
            command: Some(u32::from(command)),
            ..Default::default()
        }),
    }
}

pub fn logs(after: u64) -> ControlCommand {
    ControlCommand {
        tool: ToolKind::Logs as i32,
        arguments: Some(ControlArguments {
            log_after: Some(after),
            ..Default::default()
        }),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectTarget {
    All,
    Unit(String),
    Item(String),
    Stack(String),
    City(String),
}

pub fn inspect(target: InspectTarget) -> ControlCommand {
    let mut arguments = ControlArguments::default();
    match target {
        InspectTarget::All => {}
        InspectTarget::Unit(unit) => arguments.unit = Some(unit),
        InspectTarget::Item(item) => arguments.item = Some(item),
        InspectTarget::Stack(stack) => arguments.stack = Some(stack),
        InspectTarget::City(city) => arguments.city = Some(city),
    }
    ControlCommand {
        tool: ToolKind::Inspect as i32,
        arguments: Some(arguments),
    }
}

fn checked_string(value: String) -> ProtocolResult<String> {
    if value.len() > model::MAX_STRING {
        return Err(fail("string is too long"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    fn snapshot() -> Snapshot {
        Snapshot {
            version: u32::from(model::VERSION),
            phase: Phase::World as i32,
            journal: Some(JournalView::default()),
            ..Default::default()
        }
    }

    #[test]
    fn signed_command_encoding_matches_csharp_and_preserves_full_nonce_and_command_zero() {
        let command = ControlCommand {
            tool: ToolKind::Act as i32,
            arguments: Some(ControlArguments {
                nonce: Some(u64::MAX),
                command: Some(0),
                ..Default::default()
            }),
        };
        // Shared conformance vector with ProtobufProtocolTests in Gallean.
        let expected = [
            0x08, 0x05, 0x12, 0x0d, 0x20, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0x01, 0x30, 0x00,
        ];
        assert_eq!(command.encode_to_vec(), expected);
        let args = ControlCommand::decode(expected.as_slice())
            .unwrap()
            .arguments
            .unwrap();
        assert_eq!(args.nonce, Some(u64::MAX));
        assert_eq!(args.command, Some(0));
        assert_eq!(args.if_nonce, None);
    }

    #[test]
    fn snapshot_round_trip_preserves_optional_fields_resources_map_and_journal() {
        let wire = Snapshot {
            battle_unit: Some(0),
            player_id: 4,
            gold: 120,
            death_mana: 3,
            rune_mana: 4,
            life_mana: 5,
            infernal_mana: 6,
            grove_mana: 7,
            reward: Some(String::new()),
            objective: Some("Удержать перевал".into()),
            map: Some(MapView {
                width: 2,
                height: 1,
                rows: vec!["44".into()],
            }),
            journal: Some(JournalView {
                title: "Campaign".into(),
                briefing: "Briefing".into(),
                entries: vec![JournalEntry {
                    turn: 7,
                    speaker: "Squire".into(),
                    text: "Clear".into(),
                    ..Default::default()
                }],
            }),
            commands: vec![Command {
                kind: CommandKind::EndTurn as i32,
                ..Default::default()
            }],
            ..snapshot()
        };
        let decoded = Snapshot::decode(wire.encode_to_vec().as_slice()).unwrap();
        let result = model::ActRequest::try_from(decoded).unwrap();
        assert_eq!(result.battle_unit, Some(0));
        assert_eq!(
            (
                result.gold,
                result.death_mana,
                result.rune_mana,
                result.life_mana,
                result.infernal_mana,
                result.grove_mana
            ),
            (120, 3, 4, 5, 6, 7)
        );
        assert_eq!(result.reward, Some(String::new()));
        assert_eq!(result.objective.as_deref(), Some("Удержать перевал"));
        assert_eq!(result.map.unwrap().rows, ["44"]);
        assert_eq!(result.journal.entries[0].text, "Clear");
        assert_eq!(result.commands, [model::Command::EndTurn]);
    }

    #[test]
    fn cast_spell_distinguishes_absent_target_from_zero() {
        for (target, expected) in [(None, None), (Some(0), Some(0))] {
            let command = Command {
                kind: CommandKind::CastSpell as i32,
                parameters: Some(command::Parameters::CastSpell(CastSpellCommand {
                    spell: "fog".into(),
                    title: "Туман".into(),
                    x: target,
                    y: target,
                    ..Default::default()
                })),
                ..Default::default()
            };
            match model::Command::try_from(
                Command::decode(command.encode_to_vec().as_slice()).unwrap(),
            )
            .unwrap()
            {
                model::Command::CastSpell { x, y, title, .. } => {
                    assert_eq!((x, y), (expected, expected));
                    assert_eq!(title, "Туман");
                }
                other => panic!("unexpected command {other:?}"),
            }
        }
    }

    #[test]
    fn transfer_unit_preserves_both_group_kinds_and_formation() {
        let result = model::Command::try_from(Command {
            index: 7,
            kind: CommandKind::TransferUnit as i32,
            parameters: Some(command::Parameters::TransferUnit(TransferUnitCommand {
                unit: "unit".into(),
                title: "Unit".into(),
                source: Some(UnitGroup {
                    kind: UnitGroupKind::City as i32,
                    id: "capital".into(),
                }),
                target: Some(UnitGroup {
                    kind: UnitGroupKind::Stack as i32,
                    id: "army".into(),
                }),
                line: 1,
                flank: 2,
            })),
        })
        .unwrap();
        assert_eq!(
            result,
            model::Command::TransferUnit {
                unit: "unit".into(),
                title: "Unit".into(),
                source: model::UnitGroup::City("capital".into()),
                target: model::UnitGroup::Stack("army".into()),
                line: 1,
                flank: 2,
            }
        );
    }

    #[test]
    fn unknown_enum_values_and_mismatched_command_parameters_are_rejected() {
        assert!(model::ActRequest::try_from(Snapshot {
            phase: 99,
            ..snapshot()
        })
        .is_err());
        assert!(model::Command::try_from(Command {
            kind: 99,
            ..Default::default()
        })
        .is_err());
        assert!(model::Command::try_from(Command {
            kind: CommandKind::Defend as i32,
            parameters: Some(command::Parameters::Wait(WaitCommand { unit: 1 })),
            ..Default::default()
        })
        .is_err());
        assert!(model::Command::try_from(Command {
            kind: CommandKind::AttackTile as i32,
            parameters: Some(command::Parameters::AttackTile(AttackTileCommand {
                side: 99,
                ..Default::default()
            })),
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn invalid_version_indexes_and_out_of_range_formation_are_rejected() {
        assert!(model::ActRequest::try_from(Snapshot {
            version: 0,
            ..snapshot()
        })
        .is_err());
        assert!(model::ActRequest::try_from(Snapshot {
            commands: vec![Command {
                index: 1,
                kind: CommandKind::EndTurn as i32,
                ..Default::default()
            }],
            ..snapshot()
        })
        .is_err());
        assert!(model::UnitView::try_from(UnitView {
            line: Some(256),
            ..Default::default()
        })
        .is_err());
        assert!(model::UnitView::try_from(UnitView {
            id: "x".repeat(model::MAX_STRING + 1),
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn control_results_preserve_nonce_and_inspection_cards_without_struct_values() {
        let result = decode_result(ControlResult {
            status: ControlStatus::Ready as i32,
            nonce: Some(u64::MAX),
            play_id: Some("11111111-2222-3333-4444-555555555555".into()),
            units: vec![InspectionCard {
                id: "hero".into(),
                text: "Armor 10".into(),
            }],
            items: vec![InspectionCard {
                id: "potion".into(),
                text: "Healing".into(),
            }],
            logs: vec![LogLine {
                sequence: 4,
                source: LogSource::World as i32,
                text: "WorldTurnEndedEvent".into(),
            }],
            log_sequence: Some(4),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(result.nonce, Some(u64::MAX));
        assert!(result.play_id.is_some());
        assert_eq!(result.inspected[0].kind, "unit");
        assert_eq!(result.inspected[1].id, "potion");
        assert_eq!(result.logs[0].text, "WorldTurnEndedEvent");
        assert_eq!(result.logs[0].source, model::LogSource::World);
        assert_eq!(result.log_sequence, Some(4));
        assert!(decode_result(ControlResult::default()).is_err());
        assert!(decode_result(ControlResult {
            status: ControlStatus::Ready as i32,
            session: Some("invalid".into()),
            ..Default::default()
        })
        .is_err());
    }
}

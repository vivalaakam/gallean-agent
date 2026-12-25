//! Game observations and legal actions used by the agent.
//!
//! A request lists only commands the engine has already accepted as legal.
//! The response is the zero-based index of the command to execute.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActRequest {
    pub version: u16,
    pub phase: Phase,
    pub player_id: i32,
    pub turn: i32,
    pub gold: i32,
    pub death_mana: i32,
    pub rune_mana: i32,
    pub life_mana: i32,
    pub infernal_mana: i32,
    pub grove_mana: i32,
    /// Current battle unit, absent on the world map.
    pub battle_unit: Option<i32>,
    pub stacks: Vec<StackView>,
    pub cities: Vec<CityView>,
    pub buildings: Vec<BuildingView>,
    pub ruins: Vec<RuinView>,
    pub map: Option<MapView>,
    pub objects: Vec<MapObjectView>,
    pub leader_upgrade: Option<LeaderUpgradeView>,
    pub hotseat_turn: Option<HotseatTurnView>,
    pub reward: Option<String>,
    pub dialog: Option<DialogView>,
    pub income: Option<TurnIncomeView>,
    /// Current quest objective, as the journal sidebar shows it.
    pub objective: Option<String>,
    pub journal: JournalView,
    /// Map objective markers the player can see.
    pub goals: Vec<MapGoalView>,
    pub battle_units: Vec<BattleUnitView>,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    World,
    Battle,
}

impl std::fmt::Display for Phase {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Phase::World => "world",
            Phase::Battle => "battle",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackView {
    pub id: String,
    pub owner: i32,
    pub x: i32,
    pub y: i32,
    pub movement: i32,
    pub own: bool,
    pub units: Vec<UnitView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitView {
    pub id: String,
    pub definition: String,
    pub hp: i32,
    pub max_hp: i32,
    pub level: i32,
    /// Own formation slot. Absent for enemy world units.
    pub line: Option<u8>,
    pub flank: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CityView {
    pub id: String,
    pub name: String,
    pub owner: i32,
    pub x: i32,
    pub y: i32,
    pub entrance_x: i32,
    pub entrance_y: i32,
    pub own: bool,
    pub units: Vec<UnitView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildingView {
    pub id: String,
    pub name: String,
    pub cost: String,
    pub acquired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalView {
    pub title: String,
    pub briefing: String,
    pub entries: Vec<JournalEntry>,
}

impl JournalView {
    pub fn empty() -> Self {
        Self {
            title: String::new(),
            briefing: String::new(),
            entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.title.is_empty() && self.briefing.is_empty() && self.entries.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    pub turn: i32,
    pub speaker: String,
    pub emote: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapGoalView {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuinView {
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapView {
    pub width: i32,
    pub height: i32,
    pub rows: Vec<String>,
}

impl MapView {
    pub fn cell(&self, x: i32, y: i32) -> Option<u8> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        let row = self.rows.get(y as usize)?.as_bytes();
        let start = (x as usize).checked_mul(2)?;
        let hi = from_hex(*row.get(start)?)?;
        let lo = from_hex(*row.get(start + 1)?)?;
        Some((hi << 4) | lo)
    }
}

fn from_hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapObjectView {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub own: bool,
    pub x: i32,
    pub y: i32,
    pub entrance_x: i32,
    pub entrance_y: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaderUpgradeView {
    pub stack: String,
    pub leader: String,
    pub level: i32,
    pub pending: i32,
    pub options: Vec<LeaderUpgradeOptionView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaderUpgradeOptionView {
    pub upgrade: String,
    pub name: String,
    pub description: String,
    pub recommended: bool,
    pub available: bool,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotseatTurnView {
    pub player_id: i32,
    pub lord_name: String,
    pub race_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogView {
    pub speaker: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnIncomeView {
    pub turn: i32,
    pub gold: i32,
    pub death_mana: i32,
    pub rune_mana: i32,
    pub life_mana: i32,
    pub infernal_mana: i32,
    pub grove_mana: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BattleUnitView {
    pub id: i32,
    pub side: Side,
    pub own: bool,
    pub line: i32,
    pub flank: i32,
    pub hp: i32,
    pub max_hp: i32,
    pub level: i32,
    pub definition: String,
    pub attack: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Attacker,
    Defender,
}

impl std::fmt::Display for Side {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Side::Attacker => "attacker",
            Side::Defender => "defender",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitGroup {
    Stack(String),
    City(String),
}

impl std::fmt::Display for UnitGroup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnitGroup::Stack(id) => write!(formatter, "stack {id}"),
            UnitGroup::City(id) => write!(formatter, "city {id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    EndTurn,
    QuickSave,
    QuickLoad,
    MoveStack {
        stack: String,
        x: i32,
        y: i32,
    },
    ExitStack {
        stack: String,
    },
    HealUnit {
        unit: String,
        group: UnitGroup,
    },
    ResurrectUnit {
        unit: String,
        group: UnitGroup,
    },
    Build {
        building: String,
        title: String,
        cost: String,
    },
    AttackStack {
        stack: String,
        target: String,
    },
    AttackRuin {
        stack: String,
        target: String,
    },
    LearnLeaderUpgrade {
        stack: String,
        upgrade: String,
        title: String,
    },
    PostponeLeaderUpgrade {
        stack: String,
    },
    OpenLeaderUpgrade {
        stack: String,
    },
    ContinueHotseatTurn,
    PickUpBag {
        stack: String,
        bag: String,
        x: i32,
        y: i32,
    },
    VisitSite {
        stack: String,
        site: String,
        title: String,
        x: i32,
        y: i32,
    },
    ResearchSpell {
        spell: String,
        title: String,
        description: String,
        cost: String,
    },
    CastSpell {
        spell: String,
        title: String,
        description: String,
        cost: String,
        x: Option<i32>,
        y: Option<i32>,
        affects: String,
    },
    HireUnit {
        city: String,
        unit: String,
        title: String,
        cost: String,
        line: u8,
        flank: u8,
    },
    SwapUnit {
        unit: String,
        title: String,
        group: UnitGroup,
        line: u8,
        flank: u8,
    },
    TransferUnit {
        unit: String,
        title: String,
        source: UnitGroup,
        target: UnitGroup,
        line: u8,
        flank: u8,
    },
    TransferItem {
        item: String,
        title: String,
        source: UnitGroup,
        target: UnitGroup,
    },
    TransferInventory {
        source: UnitGroup,
        target: UnitGroup,
    },
    HireMercenary {
        stack: String,
        site: String,
        site_title: String,
        unit: String,
        title: String,
        level: i32,
        cost: String,
        line: u8,
        flank: u8,
    },
    HireLeader {
        city: String,
        leader: String,
        title: String,
        description: String,
        cost: String,
    },
    UpgradeCity {
        city: String,
        title: String,
        level: i32,
        cost: String,
    },
    PlantRod {
        stack: String,
        x: i32,
        y: i32,
        cost: String,
    },
    RemoveRod {
        stack: String,
        x: i32,
        y: i32,
    },
    Defend {
        unit: i32,
    },
    Wait {
        unit: i32,
    },
    Skip {
        unit: i32,
    },
    Retreat {
        unit: i32,
    },
    AttackUnit {
        attacker: i32,
        target: i32,
    },
    AttackTile {
        attacker: i32,
        side: Side,
        line: u8,
        flank: u8,
    },
    Confirm,
}

impl std::fmt::Display for Command {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Command::EndTurn => formatter.write_str("end turn"),
            Command::QuickSave => formatter.write_str("quicksave"),
            Command::QuickLoad => formatter.write_str("quickload"),
            Command::MoveStack { stack, x, y } => write!(formatter, "move {stack} to {x},{y}"),
            Command::ExitStack { stack } => write!(formatter, "exit {stack}"),
            Command::HealUnit { unit, group } => write!(formatter, "heal {unit} in {group}"),
            Command::ResurrectUnit { unit, group } => {
                write!(formatter, "resurrect {unit} in {group}")
            }
            Command::Build {
                building,
                title,
                cost,
            } => {
                if cost.is_empty() {
                    write!(formatter, "build {title} ({building})")
                } else {
                    write!(formatter, "build {title} for {cost} ({building})")
                }
            }
            Command::AttackStack { stack, target } => {
                write!(formatter, "attack {stack} -> {target}")
            }
            Command::AttackRuin { stack, target } => {
                write!(formatter, "attack {stack} -> ruin {target}")
            }
            Command::LearnLeaderUpgrade { upgrade, title, .. } => {
                write!(formatter, "learn {title} ({upgrade})")
            }
            Command::PostponeLeaderUpgrade { stack } => {
                write!(formatter, "postpone leader upgrade for {stack}")
            }
            Command::OpenLeaderUpgrade { stack } => {
                write!(formatter, "open leader upgrade for {stack}")
            }
            Command::ContinueHotseatTurn => formatter.write_str("continue hotseat turn"),
            Command::PickUpBag { stack, bag, x, y } => {
                write!(formatter, "pick up bag {bag} at {x},{y} with {stack}")
            }
            Command::VisitSite {
                stack,
                site,
                title,
                x,
                y,
            } => {
                if title.is_empty() {
                    write!(formatter, "visit {site} at {x},{y} with {stack}")
                } else {
                    write!(formatter, "visit {title} ({site}) at {x},{y} with {stack}")
                }
            }
            Command::ResearchSpell {
                spell, title, cost, ..
            } => {
                if cost.is_empty() {
                    write!(formatter, "research {title} ({spell})")
                } else {
                    write!(formatter, "research {title} for {cost} ({spell})")
                }
            }
            Command::CastSpell {
                spell,
                title,
                x,
                y,
                affects,
                ..
            } => match (x, y) {
                (Some(x), Some(y)) if !affects.is_empty() => {
                    write!(formatter, "cast {title} ({spell}) at {x},{y} ({affects})")
                }
                (Some(x), Some(y)) => write!(formatter, "cast {title} ({spell}) at {x},{y}"),
                _ => write!(formatter, "cast {title} ({spell})"),
            },
            Command::HireUnit {
                city,
                unit,
                title,
                cost,
                line,
                flank,
            } => write!(
                formatter,
                "hire {title} ({unit}) into city {city} at {} for {cost}",
                formation_slot(i32::from(*line), i32::from(*flank))
            ),
            Command::SwapUnit {
                unit,
                title,
                group,
                line,
                flank,
            } => write!(
                formatter,
                "swap {title} ({unit}) in {group} at {}",
                formation_slot(i32::from(*line), i32::from(*flank))
            ),
            Command::TransferUnit {
                unit,
                title,
                source,
                target,
                line,
                flank,
            } => write!(
                formatter,
                "transfer {title} ({unit}) from {source} to {target} at {}",
                formation_slot(i32::from(*line), i32::from(*flank))
            ),
            Command::TransferItem {
                item,
                title,
                source,
                target,
            } => write!(
                formatter,
                "transfer {title} ({item}) from {source} to {target}"
            ),
            Command::TransferInventory { source, target } => {
                write!(formatter, "transfer all items from {source} to {target}")
            }
            Command::HireMercenary {
                stack,
                site,
                site_title,
                unit,
                title,
                level,
                cost,
                line,
                flank,
            } => {
                let place = formation_slot(i32::from(*line), i32::from(*flank));
                if site_title.is_empty() {
                    write!(
                        formatter,
                        "hire {title} ({unit}) level {level} into stack {stack} at {place} for {cost} ({site})"
                    )
                } else {
                    write!(
                        formatter,
                        "hire {title} ({unit}) level {level} into stack {stack} at {place} for {cost} ({site_title})"
                    )
                }
            }
            Command::HireLeader {
                city,
                leader,
                title,
                description,
                cost,
            } => {
                if description.is_empty() {
                    write!(
                        formatter,
                        "hire leader {title} ({leader}) at the entrance of city {city} for {cost}"
                    )
                } else {
                    write!(
                        formatter,
                        "hire leader {title} ({leader}) at the entrance of city {city} for {cost}: {description}"
                    )
                }
            }
            Command::UpgradeCity {
                city,
                title,
                level,
                cost,
            } => write!(
                formatter,
                "upgrade city {title} ({city}) to level {level} for {cost}"
            ),
            Command::PlantRod { stack, x, y, cost } => {
                write!(formatter, "plant rod with {stack} at {x},{y} for {cost}")
            }
            Command::RemoveRod { stack, x, y } => {
                write!(formatter, "remove rod with {stack} at {x},{y}")
            }
            Command::Defend { unit } => write!(formatter, "defend {unit}"),
            Command::Wait { unit } => write!(formatter, "wait {unit}"),
            Command::Skip { unit } => write!(formatter, "skip {unit}"),
            Command::Retreat { unit } => write!(formatter, "retreat {unit}"),
            Command::AttackUnit { attacker, target } => {
                write!(formatter, "attack {attacker} -> {target}")
            }
            Command::AttackTile {
                attacker,
                side,
                line,
                flank,
            } => write!(formatter, "attack {attacker} tile {side} {line},{flank}"),
            Command::Confirm => formatter.write_str("confirm"),
        }
    }
}

pub const VERSION: u16 = 17;

pub fn formation_slot(line: i32, flank: i32) -> String {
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

pub const MAX_STRING: usize = 16_384;
pub const MAX_COMMANDS: usize = 65_535;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ProtocolError(pub String);

pub type ProtocolResult<T> = Result<T, ProtocolError>;

pub fn fail(message: impl Into<String>) -> ProtocolError {
    ProtocolError(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_cell_reads_a_hex_byte() {
        let map = MapView {
            width: 3,
            height: 1,
            rows: vec!["000114".into()],
        };
        assert_eq!(map.cell(0, 0), Some(0));
        assert_eq!(map.cell(1, 0), Some(1));
        assert_eq!(map.cell(2, 0), Some(0x14));
        assert_eq!(map.cell(3, 0), None);
    }

    #[test]
    fn command_log_text_names_the_action() {
        assert_eq!(Command::EndTurn.to_string(), "end turn");
        assert_eq!(
            Command::MoveStack {
                stack: "s".into(),
                x: 4,
                y: 5
            }
            .to_string(),
            "move s to 4,5"
        );
        assert_eq!(
            Command::AttackUnit {
                attacker: 8,
                target: 2
            }
            .to_string(),
            "attack 8 -> 2"
        );
        assert_eq!(Command::Confirm.to_string(), "confirm");
        assert_eq!(
            Command::HireUnit {
                city: "c".into(),
                unit: "soldier".into(),
                title: "Soldier".into(),
                cost: "100 gold".into(),
                line: 1,
                flank: 0,
            }
            .to_string(),
            "hire Soldier (soldier) into city c at back bottom for 100 gold"
        );
        assert_eq!(
            Command::SwapUnit {
                unit: "u".into(),
                title: "Soldier".into(),
                group: UnitGroup::Stack("s".into()),
                line: 0,
                flank: 2,
            }
            .to_string(),
            "swap Soldier (u) in stack s at front top"
        );
        assert_eq!(
            Command::HireLeader {
                city: "c".into(),
                leader: "warrior".into(),
                title: "Warrior".into(),
                description: "Leads the army.".into(),
                cost: "200 gold".into(),
            }
            .to_string(),
            "hire leader Warrior (warrior) at the entrance of city c for 200 gold: Leads the army."
        );
        assert_eq!(
            Command::UpgradeCity {
                city: "c".into(),
                title: "Town".into(),
                level: 2,
                cost: "150 gold".into(),
            }
            .to_string(),
            "upgrade city Town (c) to level 2 for 150 gold"
        );
        assert_eq!(
            Command::PlantRod {
                stack: "s".into(),
                x: 4,
                y: 5,
                cost: "150 gold".into(),
            }
            .to_string(),
            "plant rod with s at 4,5 for 150 gold"
        );
        assert_eq!(
            Command::RemoveRod {
                stack: "s".into(),
                x: 4,
                y: 6,
            }
            .to_string(),
            "remove rod with s at 4,6"
        );
        assert_eq!(Phase::Battle.to_string(), "battle");
    }
}

#[derive(Debug)]
pub struct ToolResult {
    pub status: String,
    pub phrase: Option<String>,
    pub epoch: Option<String>,
    pub sequence: Option<u64>,
    pub session: Option<String>,
    pub decision: Option<String>,
    pub nonce: Option<u64>,
    pub snapshot: Option<ActRequest>,
    pub report: Option<String>,
    pub play_id: Option<uuid::Uuid>,
    pub inspected: Vec<Inspected>,
    pub logs: Vec<LogLine>,
    pub log_sequence: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    World,
    Battle,
}

impl LogSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::World => "world",
            Self::Battle => "battle",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub sequence: u64,
    pub source: LogSource,
    pub text: String,
}

#[derive(Debug)]
pub struct Inspected {
    pub kind: String,
    pub id: String,
    pub text: String,
}

pub(crate) fn validate_message(text: String) -> ProtocolResult<String> {
    if text.is_empty() || text.len() > 8 * 1024 {
        return Err(fail("message text is missing or too long"));
    }
    Ok(text)
}

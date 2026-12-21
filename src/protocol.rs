//! Wire document shared by the JSON and binary encodings.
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
    pub level: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CityView {
    pub id: String,
    pub owner: i32,
    pub x: i32,
    pub y: i32,
    pub own: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BattleUnitView {
    pub id: i32,
    pub side: Side,
    pub own: bool,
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
pub enum Command {
    EndTurn,
    MoveStack {
        stack: String,
        x: i32,
        y: i32,
    },
    ExitStack {
        stack: String,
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
            Command::MoveStack { stack, x, y } => write!(formatter, "move {stack} to {x},{y}"),
            Command::ExitStack { stack } => write!(formatter, "exit {stack}"),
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

pub const VERSION: u16 = 1;
pub const MAX_STRING: usize = 1024;
pub const MAX_COMMANDS: usize = 65_535;

#[derive(Debug)]
pub struct ProtocolError(pub String);

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ProtocolError {}

pub type ProtocolResult<T> = Result<T, ProtocolError>;

pub fn fail(message: impl Into<String>) -> ProtocolError {
    ProtocolError(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(Phase::Battle.to_string(), "battle");
    }
}

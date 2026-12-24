//! JSON object with the same fields as the binary frame. Key order does not matter.

use crate::protocol::*;

pub fn encode_response(command: u16) -> Vec<u8> {
    format!(r#"{{"version":{VERSION},"command":{command}}}"#).into_bytes()
}

pub fn encode_response_error(message: &str) -> Vec<u8> {
    format!(
        r#"{{"version":{VERSION},"error":"{}"}}"#,
        message.replace('"', "'")
    )
    .into_bytes()
}

pub fn decode_response(bytes: &[u8]) -> ProtocolResult<u16> {
    let value = parse(bytes)?;
    let command = value.field("command")?.as_i32()?;
    u16::try_from(command).map_err(|_| fail("command index is out of range"))
}

pub fn decode_message(bytes: &[u8]) -> ProtocolResult<String> {
    let text = parse(bytes)?.field("text")?.as_str()?.to_owned();
    if text.is_empty() || text.len() > 8 * 1024 {
        return Err(fail("message text is missing or too long"));
    }
    Ok(text)
}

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
    /// Playthrough id from the game save. Absent when the scenario has no id yet.
    pub play_id: Option<String>,
    /// Unit and item cards from `inspect`. Empty for every other tool.
    pub inspected: Vec<Inspected>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspected {
    pub kind: String,
    pub id: String,
    pub text: String,
}

pub fn decode_tool_result(bytes: &[u8]) -> ProtocolResult<ToolResult> {
    let value = parse(bytes)?;
    if let Ok(error) = value.field("error") {
        return Err(fail(error.field("message")?.as_str()?));
    }
    let result = value.field("result")?;
    let identifier = |name| {
        let Ok(value) = result.field(name) else {
            return Ok(None);
        };
        let id = value.as_str()?;
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(fail("invalid game control identifier"));
        }
        Ok(Some(id.to_owned()))
    };
    Ok(ToolResult {
        status: result.field("status")?.as_str()?.to_owned(),
        phrase: result
            .field("phrase")
            .ok()
            .and_then(|v| v.as_str().ok())
            .map(str::to_owned),
        epoch: identifier("epoch")?,
        sequence: result
            .field("sequence")
            .ok()
            .and_then(|v| v.as_str().ok())
            .and_then(|v| v.parse().ok()),
        session: identifier("session")?,
        decision: identifier("decision")?,
        nonce: result
            .field("nonce")
            .ok()
            .map(|value| {
                value
                    .as_str()?
                    .parse::<u64>()
                    .map_err(|_| fail("invalid game nonce"))
            })
            .transpose()?,
        snapshot: result
            .field("snapshot")
            .ok()
            .map(decode_snapshot)
            .transpose()?,
        report: result
            .field("report")
            .ok()
            .and_then(|v| v.as_str().ok())
            .map(str::to_owned),
        play_id: optional_play_id(&result)?,
        inspected: {
            let mut cards = decode_cards(&result, "units", "unit")?;
            cards.extend(decode_cards(&result, "items", "item")?);
            cards
        },
    })
}

fn optional_play_id(result: &Json) -> ProtocolResult<Option<String>> {
    let Ok(value) = result.field("play_id") else {
        return Ok(None);
    };
    let Ok(text) = value.as_str() else {
        return Ok(None);
    };
    Ok(parse_play_id(text))
}

pub(crate) fn parse_play_id(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let valid = match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        };
        if !valid {
            return None;
        }
    }
    let id = text.to_ascii_lowercase();
    if id == "00000000-0000-0000-0000-000000000000" {
        None
    } else {
        Some(id)
    }
}

fn decode_cards(result: &Json, name: &str, kind: &str) -> ProtocolResult<Vec<Inspected>> {
    let Ok(value) = result.field(name) else {
        return Ok(Vec::new());
    };
    let mut cards = Vec::new();
    for card in value.as_array()? {
        cards.push(Inspected {
            kind: kind.to_owned(),
            id: card.field("id")?.as_str()?.to_owned(),
            text: card.field("text")?.as_str()?.to_owned(),
        });
    }
    Ok(cards)
}

pub fn decode_request(bytes: &[u8]) -> ProtocolResult<ActRequest> {
    decode_snapshot(&parse(bytes)?)
}

fn decode_snapshot(value: &Json) -> ProtocolResult<ActRequest> {
    if value.field("version")?.as_i32()? != i32::from(VERSION) {
        return Err(fail("unsupported version"));
    }
    let phase = match value.field("phase")?.as_str()? {
        "world" => Phase::World,
        "battle" => Phase::Battle,
        _ => return Err(fail("unknown phase")),
    };
    let battle_unit = match value.field("battle_unit")? {
        Json::Null => None,
        other => Some(other.as_i32()?),
    };
    let mut stacks = Vec::new();
    for stack in value.field("stacks")?.as_array()? {
        let units = decode_units(stack.field("units")?)?;
        stacks.push(StackView {
            id: stack.field("id")?.as_str()?.to_owned(),
            owner: stack.field("owner")?.as_i32()?,
            x: stack.field("x")?.as_i32()?,
            y: stack.field("y")?.as_i32()?,
            movement: stack.field("movement")?.as_i32()?,
            own: stack.field("own")?.as_bool()?,
            units,
        });
    }
    let mut cities = Vec::new();
    for city in value.field("cities")?.as_array()? {
        cities.push(CityView {
            id: city.field("id")?.as_str()?.to_owned(),
            name: city.field("name")?.as_str()?.to_owned(),
            owner: city.field("owner")?.as_i32()?,
            x: city.field("x")?.as_i32()?,
            y: city.field("y")?.as_i32()?,
            entrance_x: city.field("entrance_x")?.as_i32()?,
            entrance_y: city.field("entrance_y")?.as_i32()?,
            own: city.field("own")?.as_bool()?,
            units: decode_units(city.field("units")?)?,
        });
    }
    let mut buildings = Vec::new();
    for building in value.field("buildings")?.as_array()? {
        buildings.push(BuildingView {
            id: building.field("id")?.as_str()?.to_owned(),
            name: building.field("name")?.as_str()?.to_owned(),
            cost: building.field("cost")?.as_str()?.to_owned(),
            acquired: building.field("acquired")?.as_bool()?,
        });
    }
    let mut ruins = Vec::new();
    for ruin in value.field("ruins")?.as_array()? {
        ruins.push(RuinView {
            id: ruin.field("id")?.as_str()?.to_owned(),
            name: ruin.field("name")?.as_str()?.to_owned(),
            x: ruin.field("x")?.as_i32()?,
            y: ruin.field("y")?.as_i32()?,
        });
    }
    let mut objects = Vec::new();
    for object in value.field("objects")?.as_array()? {
        objects.push(MapObjectView {
            id: object.field("id")?.as_str()?.to_owned(),
            kind: object.field("kind")?.as_str()?.to_owned(),
            name: object.field("name")?.as_str()?.to_owned(),
            own: object.field("own")?.as_bool()?,
            x: object.field("x")?.as_i32()?,
            y: object.field("y")?.as_i32()?,
            entrance_x: object.field("entrance_x")?.as_i32()?,
            entrance_y: object.field("entrance_y")?.as_i32()?,
        });
    }
    let map = match value.field("map")? {
        Json::Null => None,
        other => {
            let width = other.field("width")?.as_i32()?;
            let height = other.field("height")?.as_i32()?;
            let mut rows = Vec::new();
            for row in other.field("rows")?.as_array()? {
                rows.push(row.as_str()?.to_owned());
            }
            Some(MapView {
                width,
                height,
                rows,
            })
        }
    };
    let leader_upgrade = match value.field("leader_upgrade")? {
        Json::Null => None,
        other => Some(decode_leader_upgrade(other)?),
    };
    let hotseat_turn = match value.field("hotseat_turn")? {
        Json::Null => None,
        other => Some(HotseatTurnView {
            player_id: other.field("player_id")?.as_i32()?,
            lord_name: other.field("lord_name")?.as_str()?.to_owned(),
            race_name: other.field("race_name")?.as_str()?.to_owned(),
        }),
    };
    let reward = match value.field("reward")? {
        Json::Null => None,
        other => Some(other.as_str()?.to_owned()),
    };
    let dialog = match value.field("dialog")? {
        Json::Null => None,
        other => Some(DialogView {
            speaker: other.field("speaker")?.as_str()?.to_owned(),
            text: other.field("text")?.as_str()?.to_owned(),
        }),
    };
    let income = match value.field("income")? {
        Json::Null => None,
        other => Some(TurnIncomeView {
            turn: other.field("turn")?.as_i32()?,
            gold: other.field("gold")?.as_i32()?,
            death_mana: other.field("death_mana")?.as_i32()?,
            rune_mana: other.field("rune_mana")?.as_i32()?,
            life_mana: other.field("life_mana")?.as_i32()?,
            infernal_mana: other.field("infernal_mana")?.as_i32()?,
            grove_mana: other.field("grove_mana")?.as_i32()?,
        }),
    };
    let objective = match value.try_field("objective")? {
        None | Some(Json::Null) => None,
        Some(other) => Some(other.as_str()?.to_owned()),
    };
    let journal = match value.try_field("journal")? {
        None | Some(Json::Null) => JournalView::empty(),
        Some(other) => decode_journal(other)?,
    };
    let goals = match value.try_field("goals")? {
        None | Some(Json::Null) => Vec::new(),
        Some(other) => decode_goals(other)?,
    };
    let mut battle_units = Vec::new();
    for unit in value.field("battle_units")?.as_array()? {
        let side = match unit.field("side")?.as_str()? {
            "attacker" => Side::Attacker,
            "defender" => Side::Defender,
            _ => return Err(fail("unknown side")),
        };
        battle_units.push(BattleUnitView {
            id: unit.field("id")?.as_i32()?,
            side,
            own: unit.field("own")?.as_bool()?,
            line: unit.field("line")?.as_i32()?,
            flank: unit.field("flank")?.as_i32()?,
            hp: unit.field("hp")?.as_i32()?,
            max_hp: unit.field("max_hp")?.as_i32()?,
            level: unit.field("level")?.as_i32()?,
            definition: unit.field("definition")?.as_str()?.to_owned(),
            attack: unit.field("attack")?.as_str()?.to_owned(),
        });
    }
    let mut commands = Vec::new();
    for (position, command) in value.field("commands")?.as_array()?.iter().enumerate() {
        let index = command.field("index")?.as_i32()?;
        if index != position as i32 {
            return Err(fail("command index is not its position"));
        }
        commands.push(decode_command(command)?);
    }
    if commands.len() > MAX_COMMANDS {
        return Err(fail("too many commands"));
    }
    Ok(ActRequest {
        version: VERSION,
        phase,
        player_id: value.field("player_id")?.as_i32()?,
        turn: value.field("turn")?.as_i32()?,
        gold: value.field("gold")?.as_i32()?,
        death_mana: value.field("death_mana")?.as_i32()?,
        rune_mana: value.field("rune_mana")?.as_i32()?,
        life_mana: value.field("life_mana")?.as_i32()?,
        infernal_mana: value.field("infernal_mana")?.as_i32()?,
        grove_mana: value.field("grove_mana")?.as_i32()?,
        battle_unit,
        stacks,
        cities,
        buildings,
        ruins,
        map,
        objects,
        leader_upgrade,
        hotseat_turn,
        reward,
        dialog,
        income,
        objective,
        journal,
        goals,
        battle_units,
        commands,
    })
}

fn decode_journal(value: &Json) -> ProtocolResult<JournalView> {
    let mut entries = Vec::new();
    for entry in value.field("entries")?.as_array()? {
        entries.push(JournalEntry {
            turn: entry.field("turn")?.as_i32()?,
            speaker: entry.field("speaker")?.as_str()?.to_owned(),
            emote: entry.field("emote")?.as_str()?.to_owned(),
            text: entry.field("text")?.as_str()?.to_owned(),
        });
    }
    Ok(JournalView {
        title: value.field("title")?.as_str()?.to_owned(),
        briefing: value.field("briefing")?.as_str()?.to_owned(),
        entries,
    })
}

fn decode_goals(value: &Json) -> ProtocolResult<Vec<MapGoalView>> {
    let mut goals = Vec::new();
    for goal in value.as_array()? {
        goals.push(MapGoalView {
            kind: goal.field("kind")?.as_str()?.to_owned(),
            id: goal.field("id")?.as_str()?.to_owned(),
            name: goal.field("name")?.as_str()?.to_owned(),
            x: goal.field("x")?.as_i32()?,
            y: goal.field("y")?.as_i32()?,
            width: goal.field("width")?.as_i32()?,
            height: goal.field("height")?.as_i32()?,
        });
    }
    Ok(goals)
}

fn decode_leader_upgrade(value: &Json) -> ProtocolResult<LeaderUpgradeView> {
    let mut options = Vec::new();
    for option in value.field("options")?.as_array()? {
        options.push(LeaderUpgradeOptionView {
            upgrade: option.field("upgrade")?.as_str()?.to_owned(),
            name: option.field("name")?.as_str()?.to_owned(),
            description: option.field("description")?.as_str()?.to_owned(),
            recommended: option.field("recommended")?.as_bool()?,
            available: option.field("available")?.as_bool()?,
            error: option.field("error")?.as_str()?.to_owned(),
        });
    }
    Ok(LeaderUpgradeView {
        stack: value.field("stack")?.as_str()?.to_owned(),
        leader: value.field("leader")?.as_str()?.to_owned(),
        level: value.field("level")?.as_i32()?,
        pending: value.field("pending")?.as_i32()?,
        options,
    })
}

fn decode_units(value: &Json) -> ProtocolResult<Vec<UnitView>> {
    let mut units = Vec::new();
    for unit in value.as_array()? {
        let line = optional_u8(unit, "line")?;
        let flank = optional_u8(unit, "flank")?;
        if line.is_some() != flank.is_some() {
            return Err(fail("unit slot is incomplete"));
        }
        units.push(UnitView {
            id: unit.field("id")?.as_str()?.to_owned(),
            definition: unit.field("definition")?.as_str()?.to_owned(),
            hp: unit.field("hp")?.as_i32()?,
            max_hp: unit.field("max_hp")?.as_i32()?,
            level: unit.field("level")?.as_i32()?,
            line,
            flank,
        });
    }
    Ok(units)
}

fn decode_group(command: &Json) -> ProtocolResult<UnitGroup> {
    decode_named_group(command, "group", "group_id")
}

fn decode_named_group(command: &Json, kind: &str, id_field: &str) -> ProtocolResult<UnitGroup> {
    let id = command.field(id_field)?.as_str()?.to_owned();
    match command.field(kind)?.as_str()? {
        "stack" => Ok(UnitGroup::Stack(id)),
        "city" => Ok(UnitGroup::City(id)),
        _ => Err(fail("unknown unit group")),
    }
}

fn optional_u8(value: &Json, name: &str) -> ProtocolResult<Option<u8>> {
    match value.try_field(name)? {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Number(number)) => u8::try_from(*number)
            .map(Some)
            .map_err(|_| fail("bad slot")),
        Some(_) => Err(fail("expected a number")),
    }
}

fn decode_slot(command: &Json) -> ProtocolResult<(u8, u8)> {
    Ok((
        u8::try_from(command.field("line")?.as_i32()?).map_err(|_| fail("bad line"))?,
        u8::try_from(command.field("flank")?.as_i32()?).map_err(|_| fail("bad flank"))?,
    ))
}

fn optional_i32(value: &Json) -> ProtocolResult<Option<i32>> {
    match value {
        Json::Null => Ok(None),
        Json::Number(number) => Ok(Some(*number)),
        _ => Err(fail("expected a number")),
    }
}

fn decode_command(command: &Json) -> ProtocolResult<Command> {
    Ok(match command.field("name")?.as_str()? {
        "end_turn" => Command::EndTurn,
        "quick_save" => Command::QuickSave,
        "quick_load" => Command::QuickLoad,
        "move_stack" => Command::MoveStack {
            stack: command.field("stack")?.as_str()?.to_owned(),
            x: command.field("x")?.as_i32()?,
            y: command.field("y")?.as_i32()?,
        },
        "exit_stack" => Command::ExitStack {
            stack: command.field("stack")?.as_str()?.to_owned(),
        },
        "heal_unit" => Command::HealUnit {
            unit: command.field("unit")?.as_str()?.to_owned(),
            group: decode_group(command)?,
        },
        "resurrect_unit" => Command::ResurrectUnit {
            unit: command.field("unit")?.as_str()?.to_owned(),
            group: decode_group(command)?,
        },
        "build" => Command::Build {
            building: command.field("building")?.as_str()?.to_owned(),
            title: command.field("title")?.as_str()?.to_owned(),
            cost: command.field("cost")?.as_str()?.to_owned(),
        },
        "attack_stack" => Command::AttackStack {
            stack: command.field("stack")?.as_str()?.to_owned(),
            target: command.field("target")?.as_str()?.to_owned(),
        },
        "attack_ruin" => Command::AttackRuin {
            stack: command.field("stack")?.as_str()?.to_owned(),
            target: command.field("target")?.as_str()?.to_owned(),
        },
        "learn_leader_upgrade" => Command::LearnLeaderUpgrade {
            stack: command.field("stack")?.as_str()?.to_owned(),
            upgrade: command.field("upgrade")?.as_str()?.to_owned(),
            title: command.field("title")?.as_str()?.to_owned(),
        },
        "postpone_leader_upgrade" => Command::PostponeLeaderUpgrade {
            stack: command.field("stack")?.as_str()?.to_owned(),
        },
        "open_leader_upgrade" => Command::OpenLeaderUpgrade {
            stack: command.field("stack")?.as_str()?.to_owned(),
        },
        "continue_hotseat_turn" => Command::ContinueHotseatTurn,
        "pick_up_bag" => Command::PickUpBag {
            stack: command.field("stack")?.as_str()?.to_owned(),
            bag: command.field("bag")?.as_str()?.to_owned(),
            x: command.field("x")?.as_i32()?,
            y: command.field("y")?.as_i32()?,
        },
        "visit_site" => Command::VisitSite {
            stack: command.field("stack")?.as_str()?.to_owned(),
            site: command.field("site")?.as_str()?.to_owned(),
            title: command.field("title")?.as_str()?.to_owned(),
            x: command.field("x")?.as_i32()?,
            y: command.field("y")?.as_i32()?,
        },
        "research_spell" => Command::ResearchSpell {
            spell: command.field("spell")?.as_str()?.to_owned(),
            title: command.field("title")?.as_str()?.to_owned(),
            description: command.field("description")?.as_str()?.to_owned(),
            cost: command.field("cost")?.as_str()?.to_owned(),
        },
        "cast_spell" => Command::CastSpell {
            spell: command.field("spell")?.as_str()?.to_owned(),
            title: command.field("title")?.as_str()?.to_owned(),
            description: command.field("description")?.as_str()?.to_owned(),
            cost: command.field("cost")?.as_str()?.to_owned(),
            x: optional_i32(command.field("x")?)?,
            y: optional_i32(command.field("y")?)?,
            affects: command.field("affects")?.as_str()?.to_owned(),
        },
        "hire_unit" => {
            let (line, flank) = decode_slot(command)?;
            Command::HireUnit {
                city: command.field("city")?.as_str()?.to_owned(),
                unit: command.field("unit")?.as_str()?.to_owned(),
                title: command.field("title")?.as_str()?.to_owned(),
                cost: command.field("cost")?.as_str()?.to_owned(),
                line,
                flank,
            }
        }
        "place_unit" => {
            let (line, flank) = decode_slot(command)?;
            Command::PlaceUnit {
                unit: command.field("unit")?.as_str()?.to_owned(),
                title: command.field("title")?.as_str()?.to_owned(),
                group: decode_group(command)?,
                line,
                flank,
            }
        }
        "transfer_unit" => {
            let (line, flank) = decode_slot(command)?;
            Command::TransferUnit {
                unit: command.field("unit")?.as_str()?.to_owned(),
                title: command.field("title")?.as_str()?.to_owned(),
                source: decode_named_group(command, "source", "source_id")?,
                target: decode_named_group(command, "target", "target_id")?,
                line,
                flank,
            }
        }
        "hire_mercenary" => {
            let (line, flank) = decode_slot(command)?;
            Command::HireMercenary {
                stack: command.field("stack")?.as_str()?.to_owned(),
                site: command.field("site")?.as_str()?.to_owned(),
                site_title: command.field("site_title")?.as_str()?.to_owned(),
                unit: command.field("unit")?.as_str()?.to_owned(),
                title: command.field("title")?.as_str()?.to_owned(),
                level: command.field("level")?.as_i32()?,
                cost: command.field("cost")?.as_str()?.to_owned(),
                line,
                flank,
            }
        }
        "hire_leader" => Command::HireLeader {
            city: command.field("city")?.as_str()?.to_owned(),
            leader: command.field("leader")?.as_str()?.to_owned(),
            title: command.field("title")?.as_str()?.to_owned(),
            description: command.field("description")?.as_str()?.to_owned(),
            cost: command.field("cost")?.as_str()?.to_owned(),
        },
        "upgrade_city" => Command::UpgradeCity {
            city: command.field("city")?.as_str()?.to_owned(),
            title: command.field("title")?.as_str()?.to_owned(),
            level: command.field("level")?.as_i32()?,
            cost: command.field("cost")?.as_str()?.to_owned(),
        },
        "plant_rod" => Command::PlantRod {
            stack: command.field("stack")?.as_str()?.to_owned(),
            x: command.field("x")?.as_i32()?,
            y: command.field("y")?.as_i32()?,
            cost: command.field("cost")?.as_str()?.to_owned(),
        },
        "remove_rod" => Command::RemoveRod {
            stack: command.field("stack")?.as_str()?.to_owned(),
            x: command.field("x")?.as_i32()?,
            y: command.field("y")?.as_i32()?,
        },
        "defend" => Command::Defend {
            unit: command.field("unit")?.as_i32()?,
        },
        "wait" => Command::Wait {
            unit: command.field("unit")?.as_i32()?,
        },
        "skip" => Command::Skip {
            unit: command.field("unit")?.as_i32()?,
        },
        "retreat" => Command::Retreat {
            unit: command.field("unit")?.as_i32()?,
        },
        "attack_unit" => Command::AttackUnit {
            attacker: command.field("attacker")?.as_i32()?,
            target: command.field("target")?.as_i32()?,
        },
        "attack_tile" => Command::AttackTile {
            attacker: command.field("attacker")?.as_i32()?,
            side: match command.field("side")?.as_str()? {
                "attacker" => Side::Attacker,
                "defender" => Side::Defender,
                _ => return Err(fail("unknown side")),
            },
            line: u8::try_from(command.field("line")?.as_i32()?).map_err(|_| fail("bad line"))?,
            flank: u8::try_from(command.field("flank")?.as_i32()?)
                .map_err(|_| fail("bad flank"))?,
        },
        "confirm" => Command::Confirm,
        _ => return Err(fail("unknown command")),
    })
}

#[derive(Debug)]
enum Json {
    Null,
    Bool(bool),
    Number(i32),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn field(&self, name: &str) -> ProtocolResult<&Json> {
        self.try_field(name)?
            .ok_or_else(|| fail(format!("missing {name}")))
    }

    fn try_field(&self, name: &str) -> ProtocolResult<Option<&Json>> {
        let Json::Object(fields) = self else {
            return Err(fail("expected an object"));
        };
        Ok(fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value))
    }

    fn as_array(&self) -> ProtocolResult<&[Json]> {
        match self {
            Json::Array(items) => Ok(items),
            _ => Err(fail("expected an array")),
        }
    }

    fn as_str(&self) -> ProtocolResult<&str> {
        match self {
            Json::String(value) => Ok(value),
            _ => Err(fail("expected a string")),
        }
    }

    fn as_bool(&self) -> ProtocolResult<bool> {
        match self {
            Json::Bool(value) => Ok(*value),
            _ => Err(fail("expected a bool")),
        }
    }

    fn as_i32(&self) -> ProtocolResult<i32> {
        match self {
            Json::Number(value) => Ok(*value),
            _ => Err(fail("expected a number")),
        }
    }
}

fn parse(bytes: &[u8]) -> ProtocolResult<Json> {
    let text = std::str::from_utf8(bytes).map_err(|_| fail("json is not utf-8"))?;
    let mut parser = Parser { text, at: 0 };
    let value = parser.value()?;
    parser.skip();
    if parser.at != parser.text.len() {
        return Err(fail("trailing json"));
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn value(&mut self) -> ProtocolResult<Json> {
        self.skip();
        let Some(ch) = self.peek() else {
            return Err(fail("truncated json"));
        };
        match ch {
            'n' => self.literal("null", Json::Null),
            't' => self.literal("true", Json::Bool(true)),
            'f' => self.literal("false", Json::Bool(false)),
            '"' => Ok(Json::String(self.string()?)),
            '[' => self.array(),
            '{' => self.object(),
            '-' | '0'..='9' => Ok(Json::Number(self.number()?)),
            _ => Err(fail("invalid json")),
        }
    }

    fn literal(&mut self, text: &str, value: Json) -> ProtocolResult<Json> {
        if self.text[self.at..].starts_with(text) {
            self.at += text.len();
            Ok(value)
        } else {
            Err(fail("invalid json"))
        }
    }

    fn array(&mut self) -> ProtocolResult<Json> {
        self.bump();
        let mut items = Vec::new();
        self.skip();
        if self.peek() == Some(']') {
            self.bump();
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip();
            match self.peek() {
                Some(',') => self.bump(),
                Some(']') => {
                    self.bump();
                    return Ok(Json::Array(items));
                }
                _ => return Err(fail("invalid json")),
            }
        }
    }

    fn object(&mut self) -> ProtocolResult<Json> {
        self.bump();
        let mut fields = Vec::new();
        self.skip();
        if self.peek() == Some('}') {
            self.bump();
            return Ok(Json::Object(fields));
        }
        loop {
            self.skip();
            if self.peek() != Some('"') {
                return Err(fail("invalid json"));
            }
            let key = self.string()?;
            self.skip();
            if self.peek() != Some(':') {
                return Err(fail("invalid json"));
            }
            self.bump();
            fields.push((key, self.value()?));
            self.skip();
            match self.peek() {
                Some(',') => self.bump(),
                Some('}') => {
                    self.bump();
                    return Ok(Json::Object(fields));
                }
                _ => return Err(fail("invalid json")),
            }
        }
    }

    fn string(&mut self) -> ProtocolResult<String> {
        self.bump();
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            self.bump();
            match ch {
                '"' => {
                    if out.len() > MAX_STRING {
                        return Err(fail("string is too long"));
                    }
                    return Ok(out);
                }
                '\\' => {
                    let escaped = self.peek().ok_or_else(|| fail("truncated json"))?;
                    self.bump();
                    match escaped {
                        '"' | '\\' | '/' => out.push(escaped),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => out.push(self.unicode_escape()?),
                        _ => return Err(fail("bad escape")),
                    }
                }
                other => out.push(other),
            }
        }
        Err(fail("truncated json"))
    }

    fn unicode_escape(&mut self) -> ProtocolResult<char> {
        let high = self.hex_quad()?;
        let code = if (0xd800..=0xdbff).contains(&high) {
            if !self.text[self.at..].starts_with("\\u") {
                return Err(fail("missing low surrogate"));
            }
            self.at += 2;
            let low = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err(fail("invalid low surrogate"));
            }
            0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
        } else {
            high
        };
        char::from_u32(code).ok_or_else(|| fail("bad unicode escape"))
    }

    fn hex_quad(&mut self) -> ProtocolResult<u32> {
        let digits = self
            .text
            .get(self.at..self.at + 4)
            .ok_or_else(|| fail("truncated unicode escape"))?;
        let code = u32::from_str_radix(digits, 16).map_err(|_| fail("bad unicode escape"))?;
        self.at += 4;
        Ok(code)
    }

    fn number(&mut self) -> ProtocolResult<i32> {
        let start = self.at;
        if self.peek() == Some('-') {
            self.bump();
        }
        while matches!(self.peek(), Some('0'..='9')) {
            self.bump();
        }
        self.text[start..self.at]
            .parse::<i32>()
            .map_err(|_| fail("bad number"))
    }

    fn skip(&mut self) {
        while matches!(self.peek(), Some(' ' | '\n' | '\r' | '\t')) {
            self.bump();
        }
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn bump(&mut self) {
        if let Some(ch) = self.peek() {
            self.at += ch.len_utf8();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spell_commands() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"research_spell","spell":"learn","title":"Restoration","description":"Restores movement","cost":"200 gold"},{"index":1,"name":"cast_spell","spell":"veil","title":"Veil","description":"Covers the land","cost":"0 gold","x":2,"y":2,"affects":"enemy stack e"},{"index":2,"name":"cast_spell","spell":"mist","title":"Mist","description":"The whole land","cost":"0 gold","x":null,"y":null,"affects":""}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(
            request.commands,
            vec![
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
            ]
        );
    }

    #[test]
    fn parses_a_compact_world_request() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[{"id":"s","owner":1,"x":4,"y":5,"movement":6,"own":true,"units":[{"id":"u","definition":"d","hp":7,"max_hp":10,"level":1}]}],"cities":[{"id":"c","name":"City","owner":1,"x":2,"y":3,"entrance_x":5,"entrance_y":6,"own":true,"units":[{"id":"u2","definition":"g","hp":30,"max_hp":60,"level":2}]}],"buildings":[{"id":"temple","name":"Temple","cost":"100 gold","acquired":true}],"ruins":[{"id":"r","name":"Ruins","x":3,"y":4}],"map":null,"objects":[],"leader_upgrade":{"stack":"s","leader":"Hero","level":2,"pending":1,"options":[{"upgrade":"banner","name":"Banner","description":"Raises leadership","recommended":true,"available":true,"error":""}]},"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"end_turn"},{"index":1,"name":"heal_unit","unit":"u2","group":"city","group_id":"c"},{"index":2,"name":"resurrect_unit","unit":"u3","group":"stack","group_id":"s"},{"index":3,"name":"build","building":"barracks","title":"Barracks","cost":"50 gold"},{"index":4,"name":"attack_stack","stack":"s","target":"e"},{"index":5,"name":"attack_ruin","stack":"s","target":"r"},{"index":6,"name":"learn_leader_upgrade","stack":"s","upgrade":"banner","title":"Banner"},{"index":7,"name":"postpone_leader_upgrade","stack":"s"},{"index":8,"name":"open_leader_upgrade","stack":"s"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.phase, Phase::World);
        assert_eq!(
            request.commands,
            vec![
                Command::EndTurn,
                Command::HealUnit {
                    unit: "u2".into(),
                    group: UnitGroup::City("c".into()),
                },
                Command::ResurrectUnit {
                    unit: "u3".into(),
                    group: UnitGroup::Stack("s".into()),
                },
                Command::Build {
                    building: "barracks".into(),
                    title: "Barracks".into(),
                    cost: "50 gold".into(),
                },
                Command::AttackStack {
                    stack: "s".into(),
                    target: "e".into(),
                },
                Command::AttackRuin {
                    stack: "s".into(),
                    target: "r".into(),
                },
                Command::LearnLeaderUpgrade {
                    stack: "s".into(),
                    upgrade: "banner".into(),
                    title: "Banner".into(),
                },
                Command::PostponeLeaderUpgrade { stack: "s".into() },
                Command::OpenLeaderUpgrade { stack: "s".into() },
            ]
        );
        assert_eq!(request.stacks[0].units[0].definition, "d");
        assert_eq!(request.stacks[0].units[0].max_hp, 10);
        assert_eq!(request.cities[0].name, "City");
        assert_eq!(request.cities[0].x, 2);
        assert_eq!(request.cities[0].y, 3);
        assert_eq!(request.cities[0].entrance_x, 5);
        assert_eq!(request.cities[0].entrance_y, 6);
        assert_eq!(request.cities[0].units[0].hp, 30);
        assert_eq!(request.buildings[0].name, "Temple");
        assert!(request.buildings[0].acquired);
        assert_eq!(request.ruins[0].name, "Ruins");
        assert_eq!(request.ruins[0].x, 3);
        let upgrade = request.leader_upgrade.unwrap();
        assert_eq!(upgrade.leader, "Hero");
        assert_eq!(upgrade.pending, 1);
        assert!(upgrade.options[0].recommended);
        assert!(upgrade.options[0].available);
        assert!(request.hotseat_turn.is_none());
        assert!(request.reward.is_none());
        assert_eq!(decode_response(&encode_response(0)).unwrap(), 0);
    }

    #[test]
    fn parses_hire_place_and_transfer() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[{"id":"s","owner":1,"x":4,"y":5,"movement":6,"own":true,"units":[{"id":"u","definition":"d","hp":7,"max_hp":10,"level":1,"line":0,"flank":2}]}],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"hire_unit","city":"c","unit":"soldier","title":"Soldier","cost":"100 gold","line":1,"flank":0},{"index":1,"name":"place_unit","unit":"u","title":"Soldier","group":"stack","group_id":"s","line":0,"flank":1},{"index":2,"name":"transfer_unit","unit":"u","title":"Soldier","source":"city","source_id":"c","target":"stack","target_id":"s","line":1,"flank":2},{"index":3,"name":"hire_mercenary","stack":"s","site":"m","site_title":"Camp","unit":"wolf","title":"Wolf","level":3,"cost":"50 gold","line":0,"flank":0}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.stacks[0].units[0].line, Some(0));
        assert_eq!(request.stacks[0].units[0].flank, Some(2));
        assert_eq!(
            request.commands,
            vec![
                Command::HireUnit {
                    city: "c".into(),
                    unit: "soldier".into(),
                    title: "Soldier".into(),
                    cost: "100 gold".into(),
                    line: 1,
                    flank: 0,
                },
                Command::PlaceUnit {
                    unit: "u".into(),
                    title: "Soldier".into(),
                    group: UnitGroup::Stack("s".into()),
                    line: 0,
                    flank: 1,
                },
                Command::TransferUnit {
                    unit: "u".into(),
                    title: "Soldier".into(),
                    source: UnitGroup::City("c".into()),
                    target: UnitGroup::Stack("s".into()),
                    line: 1,
                    flank: 2,
                },
                Command::HireMercenary {
                    stack: "s".into(),
                    site: "m".into(),
                    site_title: "Camp".into(),
                    unit: "wolf".into(),
                    title: "Wolf".into(),
                    level: 3,
                    cost: "50 gold".into(),
                    line: 0,
                    flank: 0,
                },
            ]
        );
        assert!(request.objective.is_none());
        assert!(request.journal.is_empty());
        assert!(request.goals.is_empty());
    }

    #[test]
    fn parses_journal_goals_and_leader_hire() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"objective":"Hold the pass","journal":{"title":"The Pass","briefing":"Winter is coming.","entries":[{"turn":3,"speaker":"Squire","emote":"","text":"The road is clear."}]},"goals":[{"kind":"stack","id":"e","name":"","x":8,"y":9,"width":1,"height":1}],"battle_units":[],"commands":[{"index":0,"name":"hire_leader","city":"c","leader":"warrior","title":"Warrior","description":"Leads the army.","cost":"200 gold"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.objective.as_deref(), Some("Hold the pass"));
        assert_eq!(request.journal.title, "The Pass");
        assert_eq!(request.journal.entries[0].speaker, "Squire");
        assert_eq!(request.goals[0].id, "e");
        assert_eq!(
            request.commands,
            vec![Command::HireLeader {
                city: "c".into(),
                leader: "warrior".into(),
                title: "Warrior".into(),
                description: "Leads the army.".into(),
                cost: "200 gold".into(),
            }]
        );
    }

    #[test]
    fn parses_a_reward_confirmation() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":"You are victorious!\nYou found treasure.\nGold 200","dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"confirm"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.commands, vec![Command::Confirm]);
        assert_eq!(
            request.reward.as_deref(),
            Some("You are victorious!\nYou found treasure.\nGold 200")
        );
    }

    #[test]
    fn parses_a_hotseat_turn_request() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":0,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":{"player_id":2,"lord_name":"Player2","race_name":"Undead Hordes"},"reward":null,"dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"continue_hotseat_turn"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.commands, vec![Command::ContinueHotseatTurn]);
        let hotseat = request.hotseat_turn.unwrap();
        assert_eq!(hotseat.player_id, 2);
        assert_eq!(hotseat.lord_name, "Player2");
        assert_eq!(hotseat.race_name, "Undead Hordes");
        assert!(request.leader_upgrade.is_none());
    }

    #[test]
    fn parses_a_tool_decision_with_a_unicode_report() {
        let response = br#"{"jsonrpc":"2.0","id":1,"result":{"status":"ready","decision":"0123456789abcdef0123456789abcdef","snapshot":{"version":15,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"end_turn"}]},"report":"\uD83D\uDDE1"}}"#;
        let result = decode_tool_result(response).unwrap();
        assert_eq!(
            result.decision.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert_eq!(result.snapshot.unwrap().commands, vec![Command::EndTurn]);
        assert_eq!(result.report.as_deref(), Some("🗡"));
        assert_eq!(result.play_id, None);
    }

    #[test]
    fn reads_a_play_id_without_requiring_one() {
        let response = br#"{"jsonrpc":"2.0","id":1,"result":{"status":"ready","play_id":"11111111-2222-3333-4444-555555555555"}}"#;
        let result = decode_tool_result(response).unwrap();
        assert_eq!(
            result.play_id.as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
        let missing = br#"{"jsonrpc":"2.0","id":1,"result":{"status":"ready"}}"#;
        assert_eq!(decode_tool_result(missing).unwrap().play_id, None);
    }

    #[test]
    fn parses_map_objects_and_site_actions() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":0,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":{"width":2,"height":2,"rows":["04","AV"]},"objects":[{"id":"m","kind":"merchant","name":"Merchant","own":false,"x":0,"y":0,"entrance_x":1,"entrance_y":1},{"id":"b","kind":"bag","name":"Bag","own":false,"x":1,"y":0,"entrance_x":1,"entrance_y":0}],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"pick_up_bag","stack":"s","bag":"b","x":1,"y":0},{"index":1,"name":"visit_site","stack":"s","site":"m","title":"Merchant","x":1,"y":1}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.commands.len(), 2);
        assert_eq!(
            request.commands[0],
            Command::PickUpBag {
                stack: "s".into(),
                bag: "b".into(),
                x: 1,
                y: 0,
            }
        );
        assert_eq!(
            request.commands[1],
            Command::VisitSite {
                stack: "s".into(),
                site: "m".into(),
                title: "Merchant".into(),
                x: 1,
                y: 1,
            }
        );
        let map = request.map.unwrap();
        assert_eq!(map.cell(0, 0), Some(0));
        assert_eq!(map.cell(1, 0), Some(4));
        assert_eq!(map.cell(1, 1), Some(31));
        assert_eq!(request.objects[0].kind, "merchant");
        assert_eq!(request.objects[1].id, "b");
    }

    #[test]
    fn parses_a_dialog_confirmation() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":{"speaker":"Squire","text":"Greetings, milord."},"income":null,"battle_units":[],"commands":[{"index":0,"name":"confirm"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.commands, vec![Command::Confirm]);
        let dialog = request.dialog.unwrap();
        assert_eq!(dialog.speaker, "Squire");
        assert_eq!(dialog.text, "Greetings, milord.");
    }

    #[test]
    fn parses_a_battle_result_confirmation() {
        let json = br#"{"version":15,"phase":"battle","player_id":1,"turn":3,"gold":0,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"battle_units":[{"id":1,"side":"attacker","own":true,"line":0,"flank":0,"hp":40,"max_hp":60,"level":1,"definition":"fighter","attack":"Damage: One adjacent cell 1 (Melee)"},{"id":2,"side":"defender","own":false,"line":1,"flank":1,"hp":0,"max_hp":30,"level":1,"definition":"raider","attack":"Damage: All units 6 (All)"}],"commands":[{"index":0,"name":"confirm"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.commands, vec![Command::Confirm]);
        assert_eq!(request.battle_units[0].hp, 40);
        assert_eq!(request.battle_units[0].line, 0);
        assert_eq!(request.battle_units[0].flank, 0);
        assert_eq!(request.battle_units[1].max_hp, 30);
        assert_eq!(request.battle_units[1].line, 1);
        assert_eq!(request.battle_units[1].flank, 1);
        assert_eq!(request.battle_unit, None);
        assert!(request.reward.is_none());
    }

    #[test]
    fn parses_city_upgrade_and_rods() {
        let json = br#"{"version":15,"phase":"world","player_id":1,"turn":2,"gold":500,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"buildings":[],"ruins":[],"map":null,"objects":[],"leader_upgrade":null,"hotseat_turn":null,"reward":null,"dialog":null,"income":null,"battle_units":[],"commands":[{"index":0,"name":"upgrade_city","city":"town","title":"Town","level":2,"cost":"150 gold"},{"index":1,"name":"plant_rod","stack":"planter","x":9,"y":8,"cost":"150 gold"},{"index":2,"name":"remove_rod","stack":"remover","x":15,"y":10}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(
            request.commands,
            vec![
                Command::UpgradeCity {
                    city: "town".into(),
                    title: "Town".into(),
                    level: 2,
                    cost: "150 gold".into(),
                },
                Command::PlantRod {
                    stack: "planter".into(),
                    x: 9,
                    y: 8,
                    cost: "150 gold".into(),
                },
                Command::RemoveRod {
                    stack: "remover".into(),
                    x: 15,
                    y: 10,
                },
            ]
        );
    }
}

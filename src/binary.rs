//! Little-endian frame.
//!
//! Request: `GLAG`, version u16, kind u8 = 1, phase u8 (1 world, 2 battle),
//! player i32, turn i32, six resource i32s, battle unit i32 (`-1` if none),
//! then counted stacks, cities, buildings, ruins, battle units, and commands.
//! Strings are u16 length plus UTF-8. Command opcode follows the index u16.
//! Response: `GLAG`, version u16, kind u8 = 2, pad u8 = 0, command index u16.

use crate::protocol::*;

const MAGIC: &[u8; 4] = b"GLAG";
const KIND_REQUEST: u8 = 1;
const KIND_RESPONSE: u8 = 2;

const END_TURN: u8 = 0;
const MOVE_STACK: u8 = 1;
const DEFEND: u8 = 2;
const WAIT: u8 = 3;
const SKIP: u8 = 4;
const RETREAT: u8 = 5;
const ATTACK_UNIT: u8 = 6;
const ATTACK_TILE: u8 = 7;
const EXIT_STACK: u8 = 8;
const CONFIRM: u8 = 9;
const HEAL_UNIT: u8 = 10;
const RESURRECT_UNIT: u8 = 11;
const BUILD: u8 = 12;
const ATTACK_STACK: u8 = 13;
const ATTACK_RUIN: u8 = 14;
const LEARN_LEADER_UPGRADE: u8 = 15;
const POSTPONE_LEADER_UPGRADE: u8 = 16;
const OPEN_LEADER_UPGRADE: u8 = 17;
const CONTINUE_HOTSEAT_TURN: u8 = 18;
const PICK_UP_BAG: u8 = 19;
const VISIT_SITE: u8 = 20;
const RESEARCH_SPELL: u8 = 21;
const CAST_SPELL: u8 = 22;
const QUICK_SAVE: u8 = 23;
const QUICK_LOAD: u8 = 24;
const HIRE_UNIT: u8 = 25;
const PLACE_UNIT: u8 = 26;
const TRANSFER_UNIT: u8 = 27;
const HIRE_MERCENARY: u8 = 28;
const HIRE_LEADER: u8 = 29;
const UPGRADE_CITY: u8 = 30;
const PLANT_ROD: u8 = 31;
const REMOVE_ROD: u8 = 32;

pub fn encode_request(request: &ActRequest) -> ProtocolResult<Vec<u8>> {
    if request.commands.len() > MAX_COMMANDS {
        return Err(fail("too many commands"));
    }

    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.push(KIND_REQUEST);
    out.push(phase_byte(request.phase));
    write_i32(&mut out, request.player_id);
    write_i32(&mut out, request.turn);
    write_i32(&mut out, request.gold);
    write_i32(&mut out, request.death_mana);
    write_i32(&mut out, request.rune_mana);
    write_i32(&mut out, request.life_mana);
    write_i32(&mut out, request.infernal_mana);
    write_i32(&mut out, request.grove_mana);
    write_i32(&mut out, request.battle_unit.unwrap_or(-1));
    write_count(&mut out, request.stacks.len())?;
    for stack in &request.stacks {
        write_string(&mut out, &stack.id)?;
        write_i32(&mut out, stack.owner);
        write_i32(&mut out, stack.x);
        write_i32(&mut out, stack.y);
        write_i32(&mut out, stack.movement);
        out.push(u8::from(stack.own));
        write_count(&mut out, stack.units.len())?;
        for unit in &stack.units {
            write_unit(&mut out, unit)?;
        }
    }
    write_count(&mut out, request.cities.len())?;
    for city in &request.cities {
        write_string(&mut out, &city.id)?;
        write_string(&mut out, &city.name)?;
        write_i32(&mut out, city.owner);
        write_i32(&mut out, city.x);
        write_i32(&mut out, city.y);
        write_i32(&mut out, city.entrance_x);
        write_i32(&mut out, city.entrance_y);
        out.push(u8::from(city.own));
        write_count(&mut out, city.units.len())?;
        for unit in &city.units {
            write_unit(&mut out, unit)?;
        }
    }
    write_count(&mut out, request.buildings.len())?;
    for building in &request.buildings {
        write_string(&mut out, &building.id)?;
        write_string(&mut out, &building.name)?;
        write_string(&mut out, &building.cost)?;
        out.push(u8::from(building.acquired));
    }
    write_count(&mut out, request.ruins.len())?;
    for ruin in &request.ruins {
        write_string(&mut out, &ruin.id)?;
        write_string(&mut out, &ruin.name)?;
        write_i32(&mut out, ruin.x);
        write_i32(&mut out, ruin.y);
    }
    match &request.map {
        None => out.push(0),
        Some(map) => {
            out.push(1);
            write_i32(&mut out, map.width);
            write_i32(&mut out, map.height);
            write_count(&mut out, map.rows.len())?;
            for row in &map.rows {
                write_string(&mut out, row)?;
            }
        }
    }
    write_count(&mut out, request.objects.len())?;
    for object in &request.objects {
        write_string(&mut out, &object.id)?;
        write_string(&mut out, &object.kind)?;
        write_string(&mut out, &object.name)?;
        out.push(u8::from(object.own));
        write_i32(&mut out, object.x);
        write_i32(&mut out, object.y);
        write_i32(&mut out, object.entrance_x);
        write_i32(&mut out, object.entrance_y);
    }
    write_leader_upgrade(&mut out, request.leader_upgrade.as_ref())?;
    write_hotseat_turn(&mut out, request.hotseat_turn.as_ref())?;
    write_reward(&mut out, request.reward.as_deref())?;
    write_dialog(&mut out, request.dialog.as_ref())?;
    write_income(&mut out, request.income.as_ref())?;
    write_objective(&mut out, request.objective.as_deref())?;
    write_journal(&mut out, &request.journal)?;
    write_goals(&mut out, &request.goals)?;
    write_count(&mut out, request.battle_units.len())?;
    for unit in &request.battle_units {
        write_i32(&mut out, unit.id);
        out.push(side_byte(unit.side));
        out.push(u8::from(unit.own));
        write_i32(&mut out, unit.line);
        write_i32(&mut out, unit.flank);
        write_i32(&mut out, unit.hp);
        write_i32(&mut out, unit.max_hp);
        write_i32(&mut out, unit.level);
        write_string(&mut out, &unit.definition)?;
        write_string(&mut out, &unit.attack)?;
    }
    write_count(&mut out, request.commands.len())?;
    for (index, command) in request.commands.iter().enumerate() {
        out.extend_from_slice(&(index as u16).to_le_bytes());
        write_command(&mut out, command)?;
    }
    Ok(out)
}

pub fn decode_request(bytes: &[u8]) -> ProtocolResult<ActRequest> {
    let mut cursor = Cursor { bytes, at: 0 };
    let magic = cursor.take(4)?;
    if magic != MAGIC {
        return Err(fail("bad magic"));
    }
    if cursor.u16()? != VERSION {
        return Err(fail("unsupported version"));
    }
    if cursor.u8()? != KIND_REQUEST {
        return Err(fail("not a request"));
    }
    let phase = parse_phase(cursor.u8()?)?;
    let player_id = cursor.i32()?;
    let turn = cursor.i32()?;
    let gold = cursor.i32()?;
    let death_mana = cursor.i32()?;
    let rune_mana = cursor.i32()?;
    let life_mana = cursor.i32()?;
    let infernal_mana = cursor.i32()?;
    let grove_mana = cursor.i32()?;
    let battle_unit_raw = cursor.i32()?;
    let battle_unit = (battle_unit_raw >= 0).then_some(battle_unit_raw);
    let stack_count = cursor.u16()? as usize;
    let mut stacks = Vec::with_capacity(stack_count);
    for _ in 0..stack_count {
        let id = cursor.string()?;
        let owner = cursor.i32()?;
        let x = cursor.i32()?;
        let y = cursor.i32()?;
        let movement = cursor.i32()?;
        let own = cursor.u8()? != 0;
        let unit_count = cursor.u16()? as usize;
        let mut units = Vec::with_capacity(unit_count);
        for _ in 0..unit_count {
            units.push(read_unit(&mut cursor)?);
        }
        stacks.push(StackView {
            id,
            owner,
            x,
            y,
            movement,
            own,
            units,
        });
    }
    let city_count = cursor.u16()? as usize;
    let mut cities = Vec::with_capacity(city_count);
    for _ in 0..city_count {
        let id = cursor.string()?;
        let name = cursor.string()?;
        let owner = cursor.i32()?;
        let x = cursor.i32()?;
        let y = cursor.i32()?;
        let entrance_x = cursor.i32()?;
        let entrance_y = cursor.i32()?;
        let own = cursor.u8()? != 0;
        let unit_count = cursor.u16()? as usize;
        let mut units = Vec::with_capacity(unit_count);
        for _ in 0..unit_count {
            units.push(read_unit(&mut cursor)?);
        }
        cities.push(CityView {
            id,
            name,
            owner,
            x,
            y,
            entrance_x,
            entrance_y,
            own,
            units,
        });
    }
    let building_count = cursor.u16()? as usize;
    let mut buildings = Vec::with_capacity(building_count);
    for _ in 0..building_count {
        buildings.push(BuildingView {
            id: cursor.string()?,
            name: cursor.string()?,
            cost: cursor.string()?,
            acquired: cursor.u8()? != 0,
        });
    }
    let ruin_count = cursor.u16()? as usize;
    let mut ruins = Vec::with_capacity(ruin_count);
    for _ in 0..ruin_count {
        ruins.push(RuinView {
            id: cursor.string()?,
            name: cursor.string()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
        });
    }
    let map = if cursor.u8()? == 0 {
        None
    } else {
        let width = cursor.i32()?;
        let height = cursor.i32()?;
        let row_count = cursor.u16()? as usize;
        let mut rows = Vec::with_capacity(row_count);
        for _ in 0..row_count {
            rows.push(cursor.string()?);
        }
        Some(MapView {
            width,
            height,
            rows,
        })
    };
    let object_count = cursor.u16()? as usize;
    let mut objects = Vec::with_capacity(object_count);
    for _ in 0..object_count {
        objects.push(MapObjectView {
            id: cursor.string()?,
            kind: cursor.string()?,
            name: cursor.string()?,
            own: cursor.u8()? != 0,
            x: cursor.i32()?,
            y: cursor.i32()?,
            entrance_x: cursor.i32()?,
            entrance_y: cursor.i32()?,
        });
    }
    let leader_upgrade = read_leader_upgrade(&mut cursor)?;
    let hotseat_turn = read_hotseat_turn(&mut cursor)?;
    let reward = read_reward(&mut cursor)?;
    let dialog = read_dialog(&mut cursor)?;
    let income = read_income(&mut cursor)?;
    let objective = read_objective(&mut cursor)?;
    let journal = read_journal(&mut cursor)?;
    let goals = read_goals(&mut cursor)?;
    let battle_count = cursor.u16()? as usize;
    let mut battle_units = Vec::with_capacity(battle_count);
    for _ in 0..battle_count {
        battle_units.push(BattleUnitView {
            id: cursor.i32()?,
            side: parse_side(cursor.u8()?)?,
            own: cursor.u8()? != 0,
            line: cursor.i32()?,
            flank: cursor.i32()?,
            hp: cursor.i32()?,
            max_hp: cursor.i32()?,
            level: cursor.i32()?,
            definition: cursor.string()?,
            attack: cursor.string()?,
        });
    }
    let command_count = cursor.u16()? as usize;
    if command_count > MAX_COMMANDS {
        return Err(fail("too many commands"));
    }
    let mut commands = Vec::with_capacity(command_count);
    for expected in 0..command_count {
        let index = cursor.u16()? as usize;
        if index != expected {
            return Err(fail("command index is not its position"));
        }
        commands.push(read_command(&mut cursor)?);
    }
    if cursor.at != cursor.bytes.len() {
        return Err(fail("trailing bytes"));
    }
    Ok(ActRequest {
        version: VERSION,
        phase,
        player_id,
        turn,
        gold,
        death_mana,
        rune_mana,
        life_mana,
        infernal_mana,
        grove_mana,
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

pub fn encode_response(command: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.push(KIND_RESPONSE);
    out.push(0);
    out.extend_from_slice(&command.to_le_bytes());
    out
}

pub fn decode_response(bytes: &[u8]) -> ProtocolResult<u16> {
    if bytes.len() != 10
        || &bytes[0..4] != MAGIC
        || u16::from_le_bytes([bytes[4], bytes[5]]) != VERSION
        || bytes[6] != KIND_RESPONSE
    {
        return Err(fail("bad response"));
    }
    Ok(u16::from_le_bytes([bytes[8], bytes[9]]))
}

fn write_command(out: &mut Vec<u8>, command: &Command) -> ProtocolResult<()> {
    match command {
        Command::EndTurn => out.push(END_TURN),
        Command::QuickSave => out.push(QUICK_SAVE),
        Command::QuickLoad => out.push(QUICK_LOAD),
        Command::MoveStack { stack, x, y } => {
            out.push(MOVE_STACK);
            write_string(out, stack)?;
            write_i32(out, *x);
            write_i32(out, *y);
        }
        Command::Defend { unit } => {
            out.push(DEFEND);
            write_i32(out, *unit);
        }
        Command::Wait { unit } => {
            out.push(WAIT);
            write_i32(out, *unit);
        }
        Command::Skip { unit } => {
            out.push(SKIP);
            write_i32(out, *unit);
        }
        Command::Retreat { unit } => {
            out.push(RETREAT);
            write_i32(out, *unit);
        }
        Command::AttackUnit { attacker, target } => {
            out.push(ATTACK_UNIT);
            write_i32(out, *attacker);
            write_i32(out, *target);
        }
        Command::AttackTile {
            attacker,
            side,
            line,
            flank,
        } => {
            out.push(ATTACK_TILE);
            write_i32(out, *attacker);
            out.push(side_byte(*side));
            out.push(*line);
            out.push(*flank);
        }
        Command::ExitStack { stack } => {
            out.push(EXIT_STACK);
            write_string(out, stack)?;
        }
        Command::HealUnit { unit, group } => {
            out.push(HEAL_UNIT);
            write_string(out, unit)?;
            write_group(out, group)?;
        }
        Command::ResurrectUnit { unit, group } => {
            out.push(RESURRECT_UNIT);
            write_string(out, unit)?;
            write_group(out, group)?;
        }
        Command::Build {
            building,
            title,
            cost,
        } => {
            out.push(BUILD);
            write_string(out, building)?;
            write_string(out, title)?;
            write_string(out, cost)?;
        }
        Command::AttackStack { stack, target } => {
            out.push(ATTACK_STACK);
            write_string(out, stack)?;
            write_string(out, target)?;
        }
        Command::AttackRuin { stack, target } => {
            out.push(ATTACK_RUIN);
            write_string(out, stack)?;
            write_string(out, target)?;
        }
        Command::LearnLeaderUpgrade {
            stack,
            upgrade,
            title,
        } => {
            out.push(LEARN_LEADER_UPGRADE);
            write_string(out, stack)?;
            write_string(out, upgrade)?;
            write_string(out, title)?;
        }
        Command::PostponeLeaderUpgrade { stack } => {
            out.push(POSTPONE_LEADER_UPGRADE);
            write_string(out, stack)?;
        }
        Command::OpenLeaderUpgrade { stack } => {
            out.push(OPEN_LEADER_UPGRADE);
            write_string(out, stack)?;
        }
        Command::ContinueHotseatTurn => out.push(CONTINUE_HOTSEAT_TURN),
        Command::PickUpBag { stack, bag, x, y } => {
            out.push(PICK_UP_BAG);
            write_string(out, stack)?;
            write_string(out, bag)?;
            write_i32(out, *x);
            write_i32(out, *y);
        }
        Command::VisitSite {
            stack,
            site,
            title,
            x,
            y,
        } => {
            out.push(VISIT_SITE);
            write_string(out, stack)?;
            write_string(out, site)?;
            write_string(out, title)?;
            write_i32(out, *x);
            write_i32(out, *y);
        }
        Command::ResearchSpell {
            spell,
            title,
            description,
            cost,
        } => {
            out.push(RESEARCH_SPELL);
            write_string(out, spell)?;
            write_string(out, title)?;
            write_string(out, description)?;
            write_string(out, cost)?;
        }
        Command::CastSpell {
            spell,
            title,
            description,
            cost,
            x,
            y,
            affects,
        } => {
            out.push(CAST_SPELL);
            write_string(out, spell)?;
            write_string(out, title)?;
            write_string(out, description)?;
            write_string(out, cost)?;
            match (x, y) {
                (Some(x), Some(y)) => {
                    out.push(1);
                    write_i32(out, *x);
                    write_i32(out, *y);
                }
                _ => out.push(0),
            }
            write_string(out, affects)?;
        }
        Command::HireUnit {
            city,
            unit,
            title,
            cost,
            line,
            flank,
        } => {
            out.push(HIRE_UNIT);
            write_string(out, city)?;
            write_string(out, unit)?;
            write_string(out, title)?;
            write_string(out, cost)?;
            out.push(*line);
            out.push(*flank);
        }
        Command::PlaceUnit {
            unit,
            title,
            group,
            line,
            flank,
        } => {
            out.push(PLACE_UNIT);
            write_string(out, unit)?;
            write_string(out, title)?;
            write_group(out, group)?;
            out.push(*line);
            out.push(*flank);
        }
        Command::TransferUnit {
            unit,
            title,
            source,
            target,
            line,
            flank,
        } => {
            out.push(TRANSFER_UNIT);
            write_string(out, unit)?;
            write_string(out, title)?;
            write_group(out, source)?;
            write_group(out, target)?;
            out.push(*line);
            out.push(*flank);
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
            out.push(HIRE_MERCENARY);
            write_string(out, stack)?;
            write_string(out, site)?;
            write_string(out, site_title)?;
            write_string(out, unit)?;
            write_string(out, title)?;
            write_i32(out, *level);
            write_string(out, cost)?;
            out.push(*line);
            out.push(*flank);
        }
        Command::HireLeader {
            city,
            leader,
            title,
            description,
            cost,
        } => {
            out.push(HIRE_LEADER);
            write_string(out, city)?;
            write_string(out, leader)?;
            write_string(out, title)?;
            write_string(out, description)?;
            write_string(out, cost)?;
        }
        Command::UpgradeCity {
            city,
            title,
            level,
            cost,
        } => {
            out.push(UPGRADE_CITY);
            write_string(out, city)?;
            write_string(out, title)?;
            write_i32(out, *level);
            write_string(out, cost)?;
        }
        Command::PlantRod { stack, x, y, cost } => {
            out.push(PLANT_ROD);
            write_string(out, stack)?;
            write_i32(out, *x);
            write_i32(out, *y);
            write_string(out, cost)?;
        }
        Command::RemoveRod { stack, x, y } => {
            out.push(REMOVE_ROD);
            write_string(out, stack)?;
            write_i32(out, *x);
            write_i32(out, *y);
        }
        Command::Confirm => out.push(CONFIRM),
    }
    Ok(())
}

fn read_command(cursor: &mut Cursor<'_>) -> ProtocolResult<Command> {
    Ok(match cursor.u8()? {
        END_TURN => Command::EndTurn,
        QUICK_SAVE => Command::QuickSave,
        QUICK_LOAD => Command::QuickLoad,
        MOVE_STACK => Command::MoveStack {
            stack: cursor.string()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
        },
        DEFEND => Command::Defend {
            unit: cursor.i32()?,
        },
        WAIT => Command::Wait {
            unit: cursor.i32()?,
        },
        SKIP => Command::Skip {
            unit: cursor.i32()?,
        },
        RETREAT => Command::Retreat {
            unit: cursor.i32()?,
        },
        ATTACK_UNIT => Command::AttackUnit {
            attacker: cursor.i32()?,
            target: cursor.i32()?,
        },
        ATTACK_TILE => Command::AttackTile {
            attacker: cursor.i32()?,
            side: parse_side(cursor.u8()?)?,
            line: cursor.u8()?,
            flank: cursor.u8()?,
        },
        EXIT_STACK => Command::ExitStack {
            stack: cursor.string()?,
        },
        HEAL_UNIT => Command::HealUnit {
            unit: cursor.string()?,
            group: read_group(cursor)?,
        },
        RESURRECT_UNIT => Command::ResurrectUnit {
            unit: cursor.string()?,
            group: read_group(cursor)?,
        },
        BUILD => Command::Build {
            building: cursor.string()?,
            title: cursor.string()?,
            cost: cursor.string()?,
        },
        ATTACK_STACK => Command::AttackStack {
            stack: cursor.string()?,
            target: cursor.string()?,
        },
        ATTACK_RUIN => Command::AttackRuin {
            stack: cursor.string()?,
            target: cursor.string()?,
        },
        LEARN_LEADER_UPGRADE => Command::LearnLeaderUpgrade {
            stack: cursor.string()?,
            upgrade: cursor.string()?,
            title: cursor.string()?,
        },
        POSTPONE_LEADER_UPGRADE => Command::PostponeLeaderUpgrade {
            stack: cursor.string()?,
        },
        OPEN_LEADER_UPGRADE => Command::OpenLeaderUpgrade {
            stack: cursor.string()?,
        },
        CONTINUE_HOTSEAT_TURN => Command::ContinueHotseatTurn,
        PICK_UP_BAG => Command::PickUpBag {
            stack: cursor.string()?,
            bag: cursor.string()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
        },
        VISIT_SITE => Command::VisitSite {
            stack: cursor.string()?,
            site: cursor.string()?,
            title: cursor.string()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
        },
        RESEARCH_SPELL => Command::ResearchSpell {
            spell: cursor.string()?,
            title: cursor.string()?,
            description: cursor.string()?,
            cost: cursor.string()?,
        },
        CAST_SPELL => {
            let spell = cursor.string()?;
            let title = cursor.string()?;
            let description = cursor.string()?;
            let cost = cursor.string()?;
            let (x, y) = if cursor.u8()? == 1 {
                (Some(cursor.i32()?), Some(cursor.i32()?))
            } else {
                (None, None)
            };
            Command::CastSpell {
                spell,
                title,
                description,
                cost,
                x,
                y,
                affects: cursor.string()?,
            }
        }
        HIRE_UNIT => Command::HireUnit {
            city: cursor.string()?,
            unit: cursor.string()?,
            title: cursor.string()?,
            cost: cursor.string()?,
            line: cursor.u8()?,
            flank: cursor.u8()?,
        },
        PLACE_UNIT => Command::PlaceUnit {
            unit: cursor.string()?,
            title: cursor.string()?,
            group: read_group(cursor)?,
            line: cursor.u8()?,
            flank: cursor.u8()?,
        },
        TRANSFER_UNIT => Command::TransferUnit {
            unit: cursor.string()?,
            title: cursor.string()?,
            source: read_group(cursor)?,
            target: read_group(cursor)?,
            line: cursor.u8()?,
            flank: cursor.u8()?,
        },
        HIRE_MERCENARY => Command::HireMercenary {
            stack: cursor.string()?,
            site: cursor.string()?,
            site_title: cursor.string()?,
            unit: cursor.string()?,
            title: cursor.string()?,
            level: cursor.i32()?,
            cost: cursor.string()?,
            line: cursor.u8()?,
            flank: cursor.u8()?,
        },
        HIRE_LEADER => Command::HireLeader {
            city: cursor.string()?,
            leader: cursor.string()?,
            title: cursor.string()?,
            description: cursor.string()?,
            cost: cursor.string()?,
        },
        UPGRADE_CITY => Command::UpgradeCity {
            city: cursor.string()?,
            title: cursor.string()?,
            level: cursor.i32()?,
            cost: cursor.string()?,
        },
        PLANT_ROD => Command::PlantRod {
            stack: cursor.string()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
            cost: cursor.string()?,
        },
        REMOVE_ROD => Command::RemoveRod {
            stack: cursor.string()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
        },
        CONFIRM => Command::Confirm,
        _ => return Err(fail("unknown command")),
    })
}

fn write_leader_upgrade(
    out: &mut Vec<u8>,
    upgrade: Option<&LeaderUpgradeView>,
) -> ProtocolResult<()> {
    let Some(upgrade) = upgrade else {
        out.push(0);
        return Ok(());
    };
    out.push(1);
    write_string(out, &upgrade.stack)?;
    write_string(out, &upgrade.leader)?;
    write_i32(out, upgrade.level);
    write_i32(out, upgrade.pending);
    write_count(out, upgrade.options.len())?;
    for option in &upgrade.options {
        write_string(out, &option.upgrade)?;
        write_string(out, &option.name)?;
        write_string(out, &option.description)?;
        out.push(u8::from(option.recommended));
        out.push(u8::from(option.available));
        write_string(out, &option.error)?;
    }
    Ok(())
}

fn read_leader_upgrade(cursor: &mut Cursor<'_>) -> ProtocolResult<Option<LeaderUpgradeView>> {
    if cursor.u8()? == 0 {
        return Ok(None);
    }
    let stack = cursor.string()?;
    let leader = cursor.string()?;
    let level = cursor.i32()?;
    let pending = cursor.i32()?;
    let option_count = cursor.u16()? as usize;
    if option_count > MAX_COMMANDS {
        return Err(fail("too many options"));
    }
    let mut options = Vec::with_capacity(option_count);
    for _ in 0..option_count {
        options.push(LeaderUpgradeOptionView {
            upgrade: cursor.string()?,
            name: cursor.string()?,
            description: cursor.string()?,
            recommended: cursor.u8()? != 0,
            available: cursor.u8()? != 0,
            error: cursor.string()?,
        });
    }
    Ok(Some(LeaderUpgradeView {
        stack,
        leader,
        level,
        pending,
        options,
    }))
}

fn write_hotseat_turn(out: &mut Vec<u8>, turn: Option<&HotseatTurnView>) -> ProtocolResult<()> {
    let Some(turn) = turn else {
        out.push(0);
        return Ok(());
    };
    out.push(1);
    write_i32(out, turn.player_id);
    write_string(out, &turn.lord_name)?;
    write_string(out, &turn.race_name)?;
    Ok(())
}

fn read_hotseat_turn(cursor: &mut Cursor<'_>) -> ProtocolResult<Option<HotseatTurnView>> {
    if cursor.u8()? == 0 {
        return Ok(None);
    }
    Ok(Some(HotseatTurnView {
        player_id: cursor.i32()?,
        lord_name: cursor.string()?,
        race_name: cursor.string()?,
    }))
}

fn write_reward(out: &mut Vec<u8>, reward: Option<&str>) -> ProtocolResult<()> {
    let Some(reward) = reward else {
        out.push(0);
        return Ok(());
    };
    out.push(1);
    write_string(out, reward)
}

fn read_reward(cursor: &mut Cursor<'_>) -> ProtocolResult<Option<String>> {
    if cursor.u8()? == 0 {
        return Ok(None);
    }
    Ok(Some(cursor.string()?))
}

fn write_dialog(out: &mut Vec<u8>, dialog: Option<&DialogView>) -> ProtocolResult<()> {
    let Some(dialog) = dialog else {
        out.push(0);
        return Ok(());
    };
    out.push(1);
    write_string(out, &dialog.speaker)?;
    write_string(out, &dialog.text)
}

fn read_dialog(cursor: &mut Cursor<'_>) -> ProtocolResult<Option<DialogView>> {
    if cursor.u8()? == 0 {
        return Ok(None);
    }
    Ok(Some(DialogView {
        speaker: cursor.string()?,
        text: cursor.string()?,
    }))
}

fn write_objective(out: &mut Vec<u8>, objective: Option<&str>) -> ProtocolResult<()> {
    match objective {
        Some(objective) => {
            out.push(1);
            write_string(out, objective)?;
        }
        None => out.push(0),
    }
    Ok(())
}

fn read_objective(cursor: &mut Cursor<'_>) -> ProtocolResult<Option<String>> {
    if cursor.u8()? == 0 {
        Ok(None)
    } else {
        Ok(Some(cursor.string()?))
    }
}

fn write_journal(out: &mut Vec<u8>, journal: &JournalView) -> ProtocolResult<()> {
    write_string(out, &journal.title)?;
    write_string(out, &journal.briefing)?;
    write_count(out, journal.entries.len())?;
    for entry in &journal.entries {
        write_i32(out, entry.turn);
        write_string(out, &entry.speaker)?;
        write_string(out, &entry.emote)?;
        write_string(out, &entry.text)?;
    }
    Ok(())
}

fn read_journal(cursor: &mut Cursor<'_>) -> ProtocolResult<JournalView> {
    let title = cursor.string()?;
    let briefing = cursor.string()?;
    let count = cursor.u16()? as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        entries.push(JournalEntry {
            turn: cursor.i32()?,
            speaker: cursor.string()?,
            emote: cursor.string()?,
            text: cursor.string()?,
        });
    }
    Ok(JournalView {
        title,
        briefing,
        entries,
    })
}

fn write_goals(out: &mut Vec<u8>, goals: &[MapGoalView]) -> ProtocolResult<()> {
    write_count(out, goals.len())?;
    for goal in goals {
        write_string(out, &goal.kind)?;
        write_string(out, &goal.id)?;
        write_string(out, &goal.name)?;
        write_i32(out, goal.x);
        write_i32(out, goal.y);
        write_i32(out, goal.width);
        write_i32(out, goal.height);
    }
    Ok(())
}

fn read_goals(cursor: &mut Cursor<'_>) -> ProtocolResult<Vec<MapGoalView>> {
    let count = cursor.u16()? as usize;
    let mut goals = Vec::with_capacity(count);
    for _ in 0..count {
        goals.push(MapGoalView {
            kind: cursor.string()?,
            id: cursor.string()?,
            name: cursor.string()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
            width: cursor.i32()?,
            height: cursor.i32()?,
        });
    }
    Ok(goals)
}

fn write_income(out: &mut Vec<u8>, income: Option<&TurnIncomeView>) -> ProtocolResult<()> {
    let Some(income) = income else {
        out.push(0);
        return Ok(());
    };
    out.push(1);
    write_i32(out, income.turn);
    write_i32(out, income.gold);
    write_i32(out, income.death_mana);
    write_i32(out, income.rune_mana);
    write_i32(out, income.life_mana);
    write_i32(out, income.infernal_mana);
    write_i32(out, income.grove_mana);
    Ok(())
}

fn read_income(cursor: &mut Cursor<'_>) -> ProtocolResult<Option<TurnIncomeView>> {
    if cursor.u8()? == 0 {
        return Ok(None);
    }
    Ok(Some(TurnIncomeView {
        turn: cursor.i32()?,
        gold: cursor.i32()?,
        death_mana: cursor.i32()?,
        rune_mana: cursor.i32()?,
        life_mana: cursor.i32()?,
        infernal_mana: cursor.i32()?,
        grove_mana: cursor.i32()?,
    }))
}

fn write_group(out: &mut Vec<u8>, group: &UnitGroup) -> ProtocolResult<()> {
    match group {
        UnitGroup::Stack(id) => {
            out.push(0);
            write_string(out, id)?;
        }
        UnitGroup::City(id) => {
            out.push(1);
            write_string(out, id)?;
        }
    }
    Ok(())
}

fn read_group(cursor: &mut Cursor<'_>) -> ProtocolResult<UnitGroup> {
    match cursor.u8()? {
        0 => Ok(UnitGroup::Stack(cursor.string()?)),
        1 => Ok(UnitGroup::City(cursor.string()?)),
        _ => Err(fail("unknown unit group")),
    }
}

fn write_unit(out: &mut Vec<u8>, unit: &UnitView) -> ProtocolResult<()> {
    write_string(out, &unit.id)?;
    write_string(out, &unit.definition)?;
    write_i32(out, unit.hp);
    write_i32(out, unit.max_hp);
    write_i32(out, unit.level);
    match (unit.line, unit.flank) {
        (Some(line), Some(flank)) => {
            out.push(1);
            out.push(line);
            out.push(flank);
        }
        (None, None) => out.push(0),
        _ => return Err(fail("unit slot is incomplete")),
    }
    Ok(())
}

fn read_unit(cursor: &mut Cursor<'_>) -> ProtocolResult<UnitView> {
    let id = cursor.string()?;
    let definition = cursor.string()?;
    let hp = cursor.i32()?;
    let max_hp = cursor.i32()?;
    let level = cursor.i32()?;
    let (line, flank) = if cursor.u8()? == 1 {
        (Some(cursor.u8()?), Some(cursor.u8()?))
    } else {
        (None, None)
    };
    Ok(UnitView {
        id,
        definition,
        hp,
        max_hp,
        level,
        line,
        flank,
    })
}

fn phase_byte(phase: Phase) -> u8 {
    match phase {
        Phase::World => 1,
        Phase::Battle => 2,
    }
}

fn parse_phase(value: u8) -> ProtocolResult<Phase> {
    match value {
        1 => Ok(Phase::World),
        2 => Ok(Phase::Battle),
        _ => Err(fail("unknown phase")),
    }
}

fn side_byte(side: Side) -> u8 {
    match side {
        Side::Attacker => 0,
        Side::Defender => 1,
    }
}

fn parse_side(value: u8) -> ProtocolResult<Side> {
    match value {
        0 => Ok(Side::Attacker),
        1 => Ok(Side::Defender),
        _ => Err(fail("unknown side")),
    }
}

fn write_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_count(out: &mut Vec<u8>, count: usize) -> ProtocolResult<()> {
    let count = u16::try_from(count).map_err(|_| fail("too many items"))?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn write_string(out: &mut Vec<u8>, value: &str) -> ProtocolResult<()> {
    if value.len() > MAX_STRING {
        return Err(fail("string is too long"));
    }
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, length: usize) -> ProtocolResult<&'a [u8]> {
        let end = self
            .at
            .checked_add(length)
            .ok_or_else(|| fail("truncated"))?;
        if end > self.bytes.len() {
            return Err(fail("truncated"));
        }
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> ProtocolResult<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> ProtocolResult<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn i32(&mut self) -> ProtocolResult<i32> {
        let bytes = self.take(4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn string(&mut self) -> ProtocolResult<String> {
        let length = self.u16()? as usize;
        if length > MAX_STRING {
            return Err(fail("string is too long"));
        }
        let bytes = self.take(length)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| fail("string is not utf-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ActRequest {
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
                units: vec![UnitView {
                    id: "u".into(),
                    definition: "d".into(),
                    hp: 7,
                    max_hp: 10,
                    level: 1,
                    line: None,
                    flank: None,
                }],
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
            commands: vec![Command::EndTurn],
        }
    }

    #[test]
    fn end_turn_fixture_matches_the_host() {
        let bytes = encode_request(&sample()).unwrap();
        let expected = [
            71, 76, 65, 71, 15, 0, 1, 1, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 1, 0, 1, 0, 115, 1, 0, 0, 0,
            4, 0, 0, 0, 5, 0, 0, 0, 6, 0, 0, 0, 1, 1, 0, 1, 0, 117, 1, 0, 100, 7, 0, 0, 0, 10, 0,
            0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 1, 0, 0, 0, 0,
        ];
        assert_eq!(bytes, expected);
        assert_eq!(decode_request(&bytes).unwrap(), sample());
    }

    #[test]
    fn roundtrip_covers_every_command() {
        let request = ActRequest {
            version: VERSION,
            phase: Phase::Battle,
            player_id: 4,
            turn: 9,
            gold: 1,
            death_mana: 2,
            rune_mana: 3,
            life_mana: 4,
            infernal_mana: 5,
            grove_mana: 6,
            battle_unit: Some(8),
            stacks: vec![],
            cities: vec![CityView {
                id: "capital".into(),
                name: "Capital".into(),
                owner: 4,
                x: 1,
                y: 2,
                entrance_x: 3,
                entrance_y: 4,
                own: true,
                units: vec![UnitView {
                    id: "u2".into(),
                    definition: "guard".into(),
                    hp: 30,
                    max_hp: 60,
                    level: 2,
                    line: Some(0),
                    flank: Some(2),
                }],
            }],
            buildings: vec![BuildingView {
                id: "temple".into(),
                name: "Temple".into(),
                cost: "100 gold".into(),
                acquired: true,
            }],
            ruins: vec![RuinView {
                id: "ruin1".into(),
                name: "Ruins".into(),
                x: 3,
                y: 4,
            }],
            map: Some(MapView {
                width: 2,
                height: 2,
                rows: vec!["04".into(), "AV".into()],
            }),
            objects: vec![MapObjectView {
                id: "merchant".into(),
                kind: "merchant".into(),
                name: "Merchant".into(),
                own: false,
                x: 0,
                y: 0,
                entrance_x: 1,
                entrance_y: 1,
            }],
            leader_upgrade: Some(LeaderUpgradeView {
                stack: "a".into(),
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
            }),
            hotseat_turn: Some(HotseatTurnView {
                player_id: 4,
                lord_name: "Lord".into(),
                race_name: "Undead Hordes".into(),
            }),
            reward: Some("Treasure\nGold 100".into()),
            dialog: Some(DialogView {
                speaker: "Squire".into(),
                text: "Greetings".into(),
            }),
            income: Some(TurnIncomeView {
                turn: 7,
                gold: 10,
                death_mana: 2,
                rune_mana: 0,
                life_mana: 3,
                infernal_mana: 0,
                grove_mana: 1,
            }),
            objective: Some("Hold the pass".into()),
            journal: JournalView {
                title: "The Pass".into(),
                briefing: "Winter is coming.".into(),
                entries: vec![JournalEntry {
                    turn: 3,
                    speaker: "Squire".into(),
                    emote: String::new(),
                    text: "The road is clear.".into(),
                }],
            },
            goals: vec![MapGoalView {
                kind: "stack".into(),
                id: "e".into(),
                name: String::new(),
                x: 8,
                y: 9,
                width: 1,
                height: 1,
            }],
            battle_units: vec![BattleUnitView {
                id: 8,
                side: Side::Defender,
                own: true,
                line: 1,
                flank: 2,
                hp: 20,
                max_hp: 40,
                level: 3,
                definition: "g001".into(),
                attack: "Damage: Any cell 1 (Ranged)".into(),
            }],
            commands: vec![
                Command::AttackUnit {
                    attacker: 8,
                    target: 3,
                },
                Command::AttackTile {
                    attacker: 8,
                    side: Side::Attacker,
                    line: 0,
                    flank: 2,
                },
                Command::Defend { unit: 8 },
                Command::Wait { unit: 8 },
                Command::Skip { unit: 8 },
                Command::Retreat { unit: 8 },
                Command::MoveStack {
                    stack: "a".into(),
                    x: 9,
                    y: 8,
                },
                Command::ExitStack { stack: "a".into() },
                Command::HealUnit {
                    unit: "u2".into(),
                    group: UnitGroup::City("capital".into()),
                },
                Command::ResurrectUnit {
                    unit: "u3".into(),
                    group: UnitGroup::Stack("s".into()),
                },
                Command::Build {
                    building: "temple".into(),
                    title: "Temple".into(),
                    cost: "100 gold".into(),
                },
                Command::AttackStack {
                    stack: "a".into(),
                    target: "e".into(),
                },
                Command::AttackRuin {
                    stack: "a".into(),
                    target: "ruin1".into(),
                },
                Command::LearnLeaderUpgrade {
                    stack: "a".into(),
                    upgrade: "banner".into(),
                    title: "Banner".into(),
                },
                Command::PostponeLeaderUpgrade { stack: "a".into() },
                Command::OpenLeaderUpgrade { stack: "a".into() },
                Command::ContinueHotseatTurn,
                Command::PickUpBag {
                    stack: "a".into(),
                    bag: "bag1".into(),
                    x: 5,
                    y: 6,
                },
                Command::VisitSite {
                    stack: "a".into(),
                    site: "merchant".into(),
                    title: "Merchant".into(),
                    x: 4,
                    y: 4,
                },
                Command::ResearchSpell {
                    spell: "restore".into(),
                    title: "Restoration".into(),
                    description: "Restores movement".into(),
                    cost: "200 gold".into(),
                },
                Command::CastSpell {
                    spell: "veil".into(),
                    title: "Veil".into(),
                    description: "Covers the land".into(),
                    cost: "0 gold".into(),
                    x: Some(1),
                    y: Some(1),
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
                Command::HireUnit {
                    city: "capital".into(),
                    unit: "soldier".into(),
                    title: "Soldier".into(),
                    cost: "100 gold".into(),
                    line: 1,
                    flank: 0,
                },
                Command::PlaceUnit {
                    unit: "u2".into(),
                    title: "Guard".into(),
                    group: UnitGroup::City("capital".into()),
                    line: 0,
                    flank: 2,
                },
                Command::TransferUnit {
                    unit: "u2".into(),
                    title: "Guard".into(),
                    source: UnitGroup::City("capital".into()),
                    target: UnitGroup::Stack("a".into()),
                    line: 1,
                    flank: 1,
                },
                Command::HireMercenary {
                    stack: "a".into(),
                    site: "camp".into(),
                    site_title: "Mercenaries".into(),
                    unit: "wolf".into(),
                    title: "Wolf".into(),
                    level: 3,
                    cost: "50 gold".into(),
                    line: 0,
                    flank: 0,
                },
                Command::HireLeader {
                    city: "capital".into(),
                    leader: "warrior".into(),
                    title: "Warrior".into(),
                    description: "Leads the army.".into(),
                    cost: "200 gold".into(),
                },
                Command::UpgradeCity {
                    city: "town".into(),
                    title: "Town".into(),
                    level: 2,
                    cost: "150 gold".into(),
                },
                Command::PlantRod {
                    stack: "a".into(),
                    x: 4,
                    y: 5,
                    cost: "150 gold".into(),
                },
                Command::RemoveRod {
                    stack: "a".into(),
                    x: 4,
                    y: 6,
                },
                Command::EndTurn,
                Command::QuickSave,
                Command::QuickLoad,
                Command::Confirm,
            ],
        };
        let bytes = encode_request(&request).unwrap();
        assert_eq!(decode_request(&bytes).unwrap(), request);
        assert_eq!(decode_response(&encode_response(7)).unwrap(), 7);
    }
}

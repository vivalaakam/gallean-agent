//! Little-endian frame.
//!
//! Request: `GLAG`, version u16, kind u8 = 1, phase u8 (1 world, 2 battle),
//! player i32, turn i32, six resource i32s, battle unit i32 (`-1` if none),
//! then counted stacks, cities, battle units, and commands.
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
        write_i32(&mut out, city.owner);
        write_i32(&mut out, city.x);
        write_i32(&mut out, city.y);
        out.push(u8::from(city.own));
    }
    write_count(&mut out, request.battle_units.len())?;
    for unit in &request.battle_units {
        write_i32(&mut out, unit.id);
        out.push(side_byte(unit.side));
        out.push(u8::from(unit.own));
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
        cities.push(CityView {
            id: cursor.string()?,
            owner: cursor.i32()?,
            x: cursor.i32()?,
            y: cursor.i32()?,
            own: cursor.u8()? != 0,
        });
    }
    let battle_count = cursor.u16()? as usize;
    let mut battle_units = Vec::with_capacity(battle_count);
    for _ in 0..battle_count {
        battle_units.push(BattleUnitView {
            id: cursor.i32()?,
            side: parse_side(cursor.u8()?)?,
            own: cursor.u8()? != 0,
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
        Command::Confirm => out.push(CONFIRM),
    }
    Ok(())
}

fn read_command(cursor: &mut Cursor<'_>) -> ProtocolResult<Command> {
    Ok(match cursor.u8()? {
        END_TURN => Command::EndTurn,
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
        CONFIRM => Command::Confirm,
        _ => return Err(fail("unknown command")),
    })
}

fn write_unit(out: &mut Vec<u8>, unit: &UnitView) -> ProtocolResult<()> {
    write_string(out, &unit.id)?;
    write_string(out, &unit.definition)?;
    write_i32(out, unit.hp);
    write_i32(out, unit.level);
    Ok(())
}

fn read_unit(cursor: &mut Cursor<'_>) -> ProtocolResult<UnitView> {
    Ok(UnitView {
        id: cursor.string()?,
        definition: cursor.string()?,
        hp: cursor.i32()?,
        level: cursor.i32()?,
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
                    level: 1,
                }],
            }],
            cities: vec![],
            battle_units: vec![],
            commands: vec![Command::EndTurn],
        }
    }

    #[test]
    fn end_turn_fixture_matches_the_host() {
        let bytes = encode_request(&sample()).unwrap();
        let expected = [
            b'G', b'L', b'A', b'G', 1, 0, 1, 1, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 1, 0, 1, 0, b's',
            1, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0, 6, 0, 0, 0, 1, 1, 0, 1, 0, b'u', 1, 0, b'd', 7, 0,
            0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0,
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
                owner: 4,
                x: 1,
                y: 2,
                own: true,
            }],
            battle_units: vec![BattleUnitView {
                id: 8,
                side: Side::Defender,
                own: true,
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
                Command::EndTurn,
                Command::Confirm,
            ],
        };
        let bytes = encode_request(&request).unwrap();
        assert_eq!(decode_request(&bytes).unwrap(), request);
        assert_eq!(decode_response(&encode_response(7)).unwrap(), 7);
    }
}

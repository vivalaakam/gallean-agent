//! JSON object with the same fields as the binary frame. Key order does not matter.

use crate::protocol::*;

pub fn encode_response(command: u16) -> Vec<u8> {
    format!(r#"{{"version":1,"command":{command}}}"#).into_bytes()
}

pub fn encode_response_error(message: &str) -> Vec<u8> {
    format!(r#"{{"version":1,"error":"{}"}}"#, message.replace('"', "'")).into_bytes()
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
        sequence: result.field("sequence").ok().and_then(|v| v.as_str().ok()).and_then(|v| v.parse().ok()),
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
    })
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
        let mut units = Vec::new();
        for unit in stack.field("units")?.as_array()? {
            units.push(UnitView {
                id: unit.field("id")?.as_str()?.to_owned(),
                definition: unit.field("definition")?.as_str()?.to_owned(),
                hp: unit.field("hp")?.as_i32()?,
                level: unit.field("level")?.as_i32()?,
            });
        }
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
            owner: city.field("owner")?.as_i32()?,
            x: city.field("x")?.as_i32()?,
            y: city.field("y")?.as_i32()?,
            own: city.field("own")?.as_bool()?,
        });
    }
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
        battle_units,
        commands,
    })
}

fn decode_command(command: &Json) -> ProtocolResult<Command> {
    Ok(match command.field("name")?.as_str()? {
        "end_turn" => Command::EndTurn,
        "move_stack" => Command::MoveStack {
            stack: command.field("stack")?.as_str()?.to_owned(),
            x: command.field("x")?.as_i32()?,
            y: command.field("y")?.as_i32()?,
        },
        "exit_stack" => Command::ExitStack {
            stack: command.field("stack")?.as_str()?.to_owned(),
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
        let Json::Object(fields) = self else {
            return Err(fail("expected an object"));
        };
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
            .ok_or_else(|| fail(format!("missing {name}")))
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
    fn parses_a_compact_world_request() {
        let json = br#"{"version":1,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[{"id":"s","owner":1,"x":4,"y":5,"movement":6,"own":true,"units":[{"id":"u","definition":"d","hp":7,"level":1}]}],"cities":[],"battle_units":[],"commands":[{"index":0,"name":"end_turn"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.phase, Phase::World);
        assert_eq!(request.commands, vec![Command::EndTurn]);
        assert_eq!(request.stacks[0].units[0].definition, "d");
        assert_eq!(decode_response(&encode_response(0)).unwrap(), 0);
    }

    #[test]
    fn parses_a_tool_decision_with_a_unicode_report() {
        let response = br#"{"jsonrpc":"2.0","id":1,"result":{"status":"ready","decision":"0123456789abcdef0123456789abcdef","snapshot":{"version":1,"phase":"world","player_id":1,"turn":2,"gold":3,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"battle_units":[],"commands":[{"index":0,"name":"end_turn"}]},"report":"\uD83D\uDDE1"}}"#;
        let result = decode_tool_result(response).unwrap();
        assert_eq!(
            result.decision.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert_eq!(result.snapshot.unwrap().commands, vec![Command::EndTurn]);
        assert_eq!(result.report.as_deref(), Some("🗡"));
    }

    #[test]
    fn parses_a_battle_result_confirmation() {
        let json = br#"{"version":1,"phase":"battle","player_id":1,"turn":3,"gold":0,"death_mana":0,"rune_mana":0,"life_mana":0,"infernal_mana":0,"grove_mana":0,"battle_unit":null,"stacks":[],"cities":[],"battle_units":[{"id":1,"side":"attacker","own":true,"hp":40,"max_hp":60,"level":1,"definition":"fighter","attack":"Damage: One adjacent cell 1 (Melee)"},{"id":2,"side":"defender","own":false,"hp":0,"max_hp":30,"level":1,"definition":"raider","attack":"Damage: All units 6 (All)"}],"commands":[{"index":0,"name":"confirm"}]}"#;
        let request = decode_request(json).unwrap();
        assert_eq!(request.commands, vec![Command::Confirm]);
        assert_eq!(request.battle_units[0].hp, 40);
        assert_eq!(request.battle_units[1].max_hp, 30);
        assert_eq!(request.battle_unit, None);
    }
}

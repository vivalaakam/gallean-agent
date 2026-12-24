pub(super) enum Json {
    Null,
    Bool,
    Number,
    String(String),
    Array,
    Object(Vec<(String, Json)>),
}

impl Json {
    pub(super) fn get(&self, name: &str) -> Option<&Json> {
        let Json::Object(fields) = self else {
            return None;
        };
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    #[cfg(test)]
    pub(super) fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }
}

pub(super) fn parse_json(text: &str) -> Result<Json, String> {
    let mut parser = Parser { text, at: 0 };
    let value = parser.value(0)?;
    parser.skip();
    if parser.at != parser.text.len() {
        return Err("trailing json".into());
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 32 {
            return Err("Decision API JSON is too deep".into());
        }
        self.skip();
        match self.peek() {
            Some('n') => self.literal("null", Json::Null),
            Some('t') => self.literal("true", Json::Bool),
            Some('f') => self.literal("false", Json::Bool),
            Some('"') => Ok(Json::String(self.string()?)),
            Some('[') => self.array(depth),
            Some('{') => self.object(depth),
            Some('-' | '0'..='9') => {
                self.number()?;
                Ok(Json::Number)
            }
            _ => Err("invalid json".into()),
        }
    }

    fn literal(&mut self, text: &str, value: Json) -> Result<Json, String> {
        if self.text[self.at..].starts_with(text) {
            self.at += text.len();
            Ok(value)
        } else {
            Err("invalid json".into())
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, String> {
        self.bump();
        self.skip();
        if self.peek() == Some(']') {
            self.bump();
            return Ok(Json::Array);
        }
        loop {
            let _ = self.value(depth + 1)?;
            self.skip();
            match self.peek() {
                Some(',') => self.bump(),
                Some(']') => {
                    self.bump();
                    return Ok(Json::Array);
                }
                _ => return Err("invalid json".into()),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, String> {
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
                return Err("invalid json".into());
            }
            let key = self.string()?;
            self.skip();
            if self.peek() != Some(':') {
                return Err("invalid json".into());
            }
            self.bump();
            fields.push((key, self.value(depth + 1)?));
            self.skip();
            match self.peek() {
                Some(',') => self.bump(),
                Some('}') => {
                    self.bump();
                    return Ok(Json::Object(fields));
                }
                _ => return Err("invalid json".into()),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.bump();
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            self.bump();
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let escaped = self.peek().ok_or("truncated json")?;
                    self.bump();
                    match escaped {
                        '"' | '\\' | '/' => out.push(escaped),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => out.push(self.unicode_escape()?),
                        _ => return Err("bad escape".into()),
                    }
                }
                other => out.push(other),
            }
        }
        Err("truncated json".into())
    }

    fn unicode_escape(&mut self) -> Result<char, String> {
        let high = self.hex_quad()?;
        let code = if (0xd800..=0xdbff).contains(&high) {
            if !self.text[self.at..].starts_with("\\u") {
                return Err("missing low surrogate".into());
            }
            self.at += 2;
            let low = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err("invalid low surrogate".into());
            }
            0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
        } else {
            high
        };
        char::from_u32(code).ok_or_else(|| "bad unicode escape".into())
    }

    fn hex_quad(&mut self) -> Result<u32, String> {
        let digits = self
            .text
            .get(self.at..self.at + 4)
            .ok_or("truncated unicode escape")?;
        let code = u32::from_str_radix(digits, 16).map_err(|_| "bad unicode escape")?;
        self.at += 4;
        Ok(code)
    }

    fn number(&mut self) -> Result<(), String> {
        if self.peek() == Some('-') {
            self.bump();
        }
        let start = self.at;
        while matches!(self.peek(), Some('0'..='9')) {
            self.bump();
        }
        if self.at == start {
            return Err("bad number".into());
        }
        if self.peek() == Some('.') {
            self.bump();
            let fraction = self.at;
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
            if self.at == fraction {
                return Err("bad number".into());
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            let exponent = self.at;
            while matches!(self.peek(), Some('0'..='9')) {
                self.bump();
            }
            if self.at == exponent {
                return Err("bad number".into());
            }
        }
        Ok(())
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

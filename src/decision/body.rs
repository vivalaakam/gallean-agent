use super::studio::DecisionError;

const MAX_CHOICES: usize = 255;
const MAX_STATE_CHARS: usize = 200_000;
const MAX_QUESTION_CHARS: usize = 20_000;

fn catalog_model(model: &str) -> &str {
    match model.trim() {
        "jaredpalmer/kev-9b" => "kev-9b",
        "jaredpalmer/kev-4b" => "kev-4b",
        "jaredpalmer/kev-0.8b" => "kev-0.8b",
        other => other,
    }
}

#[cfg(test)]
pub(super) fn decision_body(
    model: &str,
    state: &str,
    actions: &[String],
) -> Result<String, DecisionError> {
    let options: Vec<(String, String)> = actions
        .iter()
        .enumerate()
        .map(|(index, action)| (index.to_string(), action.clone()))
        .collect();
    choice_body(
        model,
        state,
        "action",
        crate::tui::DECISION_INSTRUCTIONS,
        &options,
    )
}

pub(super) fn choice_body(
    model: &str,
    state: &str,
    question: &str,
    instructions: &str,
    options: &[(String, String)],
) -> Result<String, DecisionError> {
    if options.is_empty() {
        return Err(DecisionError::Step(String::from(
            "no legal actions to choose",
        )));
    }
    if options.len() > MAX_CHOICES {
        return Err(DecisionError::Step(format!(
            "too many legal actions for one decision ({}; the Decision API allows {MAX_CHOICES})",
            options.len()
        )));
    }
    if state.chars().count() > MAX_STATE_CHARS {
        return Err(DecisionError::Step(format!(
            "the decision state is longer than {MAX_STATE_CHARS} characters"
        )));
    }
    let measured = python_question(instructions, options);
    if question.chars().count() + measured.chars().count() > MAX_QUESTION_CHARS {
        return Err(DecisionError::Step(format!(
            "the decision question is longer than {MAX_QUESTION_CHARS} characters"
        )));
    }
    let mut body = String::new();
    body.push_str("{\"state\":");
    push_json_string(&mut body, state);
    body.push_str(",\"model\":");
    push_json_string(&mut body, catalog_model(model));
    body.push_str(",\"questions\":{");
    push_json_string(&mut body, question);
    body.push(':');
    write_question(&mut body, instructions, options);
    body.push('}');
    body.push('}');
    Ok(body)
}

/// Spaced the way Python `json.dumps` sizes a choice question (`ensure_ascii=False`).
fn python_question(instructions: &str, options: &[(String, String)]) -> String {
    let mut out = String::from("{\"type\": \"choice\", \"instructions\": ");
    push_json_string(&mut out, instructions);
    out.push_str(", \"criteria\": {");
    for (index, (key, description)) in options.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        push_json_string(&mut out, key);
        out.push_str(": ");
        push_json_string(&mut out, description);
    }
    out.push_str("}}");
    out
}

fn write_question(out: &mut String, instructions: &str, options: &[(String, String)]) {
    out.push_str("{\"type\":\"choice\",\"instructions\":");
    push_json_string(out, instructions);
    out.push_str(",\"criteria\":{");
    for (index, (key, description)) in options.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        push_json_string(out, key);
        out.push(':');
        push_json_string(out, description);
    }
    out.push_str("}}");
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{code:04x}", code = ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

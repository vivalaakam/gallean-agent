//! Short Disciples rules retrieved for the decision prompt.
//!
//! Unit and item numbers stay on the game screen. These notes explain how a
//! rule works, and the retriever is lexical: no model and no extra crate.

use std::sync::OnceLock;

const SOURCES: &[&str] = &[
    include_str!("../knowledge/movement.md"),
    include_str!("../knowledge/combat.md"),
    include_str!("../knowledge/items.md"),
    include_str!("../knowledge/economy.md"),
];

const MAX_NOTES: usize = 3;
const MAX_CHARS: usize = 1400;

struct Chunk {
    title: String,
    body: String,
    counts: Vec<(String, u32)>,
}

struct Index {
    chunks: Vec<Chunk>,
    document_frequency: Vec<(String, u32)>,
}

pub fn notes_for(query: &str) -> String {
    let index = index();
    let query_counts = counts(&tokenize(query));
    if query_counts.is_empty() {
        return String::new();
    }
    let mut ranked: Vec<(f32, usize)> = index
        .chunks
        .iter()
        .enumerate()
        .filter_map(|(ordinal, chunk)| {
            let score = score(chunk, &query_counts, index);
            (score > 0.0).then_some((score, ordinal))
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .0
            .total_cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    let mut body = String::new();
    let mut used = 0;
    for (_, ordinal) in ranked.into_iter().take(MAX_NOTES) {
        let chunk = &index.chunks[ordinal];
        let note = format!("- {}: {}", chunk.title, chunk.body);
        let separator = usize::from(!body.is_empty());
        if body.len() + separator + note.len() > MAX_CHARS {
            break;
        }
        if separator == 1 {
            body.push('\n');
        }
        body.push_str(&note);
        used += 1;
    }
    if used == 0 {
        return String::new();
    }
    format!("Rules. The screen's numbers, prices, and unit stats override these notes.\n{body}")
}

fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let chunks: Vec<Chunk> = SOURCES.iter().flat_map(|source| chunks(source)).collect();
        let mut document_frequency = Vec::new();
        for chunk in &chunks {
            for (token, _) in &chunk.counts {
                match document_frequency
                    .binary_search_by(|(known, _): &(String, u32)| known.cmp(token))
                {
                    Ok(index) => document_frequency[index].1 += 1,
                    Err(index) => document_frequency.insert(index, (token.clone(), 1)),
                }
            }
        }
        Index {
            chunks,
            document_frequency,
        }
    })
}

fn chunks(source: &str) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut title = String::new();
    let mut body = String::new();
    for line in source.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            push_chunk(&mut chunks, &title, &body);
            title = heading.trim().to_owned();
            body.clear();
        } else if !title.is_empty() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if !body.is_empty() {
                body.push(' ');
            }
            body.push_str(line);
        }
    }
    push_chunk(&mut chunks, &title, &body);
    chunks
}

fn push_chunk(chunks: &mut Vec<Chunk>, title: &str, body: &str) {
    if title.is_empty() || body.is_empty() {
        return;
    }
    let mut tokens = tokenize(title);
    tokens.extend(tokenize(body));
    chunks.push(Chunk {
        title: title.to_owned(),
        body: body.to_owned(),
        counts: counts(&tokens),
    });
}

fn score(chunk: &Chunk, query: &[(String, u32)], index: &Index) -> f32 {
    let documents = index.chunks.len() as f32;
    let mut score = 0.0;
    let mut title_hits = 0.0;
    let title_counts = counts(&tokenize(&chunk.title));
    for (token, query_count) in query {
        let Some(term_count) = chunk
            .counts
            .binary_search_by(|(known, _): &(String, u32)| known.cmp(token))
            .ok()
            .map(|found| chunk.counts[found].1)
        else {
            continue;
        };
        let documents_with_term = index
            .document_frequency
            .binary_search_by(|(known, _): &(String, u32)| known.cmp(token))
            .ok()
            .map(|found| index.document_frequency[found].1)
            .unwrap_or(1) as f32;
        let idf = ((documents + 1.0) / (documents_with_term + 1.0)).ln() + 1.0;
        let weight = (term_count.min(3) as f32) * (*query_count).min(3) as f32 * idf;
        score += weight;
        if title_counts
            .binary_search_by(|(known, _): &(String, u32)| known.cmp(token))
            .is_ok()
        {
            title_hits += weight;
        }
    }
    score + title_hits
}

fn counts(tokens: &[String]) -> Vec<(String, u32)> {
    let mut counts = Vec::new();
    for token in tokens {
        match counts.binary_search_by(|(known, _): &(String, u32)| known.cmp(token)) {
            Ok(index) => counts[index].1 += 1,
            Err(index) => counts.insert(index, (token.clone(), 1)),
        }
    }
    counts
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            current.push(character.to_ascii_lowercase());
        } else if !current.is_empty() {
            push_token(&mut tokens, &current);
            current.clear();
        }
    }
    if !current.is_empty() {
        push_token(&mut tokens, &current);
    }
    tokens
}

fn push_token(tokens: &mut Vec<String>, token: &str) {
    if token.len() >= 2 && !STOP.contains(&token) {
        tokens.push(token.to_owned());
    }
}

const STOP: &[&str] = &[
    "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "if", "in",
    "into", "is", "it", "its", "of", "on", "or", "per", "than", "that", "the", "then", "these",
    "this", "to", "until", "when", "with",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battle_prompt_retrieves_combat_rules() {
        let notes = notes_for("battle you #1 attacker hp 40/50 defend wait attack enemy #2");
        assert!(notes.contains("Initiative wait and defend"), "{notes}");
        assert!(notes.contains("Hit chance and damage"), "{notes}");
        assert!(!notes.contains("merchant"), "{notes}");
    }

    #[test]
    fn hire_prompt_retrieves_hiring_rules() {
        let notes = notes_for("hire leader Warrior at the entrance of city capital for 50 gold");
        assert!(notes.contains("Hire heal and sites"), "{notes}");
        assert!(notes.contains("front center"), "{notes}");
    }

    #[test]
    fn bag_prompt_retrieves_item_rules_without_a_price_catalog() {
        let notes = notes_for("pick up bag b1 at 3,4 with s potion banner");
        assert!(
            notes.contains("Chests and bags") || notes.contains("Item use"),
            "{notes}"
        );
        assert!(!notes.contains("150"), "{notes}");
        assert!(!notes.contains("JAX"), "{notes}");
    }

    #[test]
    fn unknown_prompt_adds_no_rules() {
        assert_eq!(notes_for("zzzz qqqq"), "");
    }

    #[test]
    fn notes_stay_short_and_defer_to_the_screen() {
        let notes = notes_for(
            "move attack defend wait retreat heal resurrect hire build research cast rest end turn bag potion banner leader city ruin merchant",
        );
        assert!(notes.starts_with("Rules. The screen's numbers"), "{notes}");
        assert!(notes.len() <= MAX_CHARS + 80, "{}", notes.len());
        assert!(notes.lines().filter(|line| line.starts_with("- ")).count() <= MAX_NOTES);
    }
}

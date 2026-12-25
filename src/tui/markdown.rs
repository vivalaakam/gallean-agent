use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

pub(super) fn render(source: &str) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut bold = 0usize;
    let mut italic = 0usize;
    let mut strike = 0usize;
    let mut heading = 0usize;
    let mut list_depth = 0usize;

    for event in Parser::new(source) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { .. } => heading += 1,
                Tag::Strong => bold += 1,
                Tag::Emphasis => italic += 1,
                Tag::Strikethrough => strike += 1,
                Tag::List(_) => list_depth += 1,
                Tag::Item => {
                    let indent = "  ".repeat(list_depth.saturating_sub(1));
                    spans.push(Span::styled(
                        format!("{indent}- "),
                        style(bold, italic, strike, heading),
                    ));
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    flush(&mut lines, &mut spans);
                    lines.push(Line::from(""));
                }
                TagEnd::Heading(_) => {
                    flush(&mut lines, &mut spans);
                    lines.push(Line::from(""));
                    heading = heading.saturating_sub(1);
                }
                TagEnd::Strong => bold = bold.saturating_sub(1),
                TagEnd::Emphasis => italic = italic.saturating_sub(1),
                TagEnd::Strikethrough => strike = strike.saturating_sub(1),
                TagEnd::Item => flush(&mut lines, &mut spans),
                TagEnd::List(_) => {
                    list_depth = list_depth.saturating_sub(1);
                    if !lines.is_empty() {
                        lines.push(Line::from(""));
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                spans.push(Span::styled(
                    text.to_string(),
                    style(bold, italic, strike, heading),
                ));
            }
            Event::Code(code) => {
                spans.push(Span::styled(
                    code.to_string(),
                    style(bold, italic, strike, heading).add_modifier(Modifier::UNDERLINED),
                ));
            }
            Event::SoftBreak => spans.push(Span::raw(" ")),
            Event::HardBreak => flush(&mut lines, &mut spans),
            Event::Rule => {
                flush(&mut lines, &mut spans);
                lines.push(Line::from("────────"));
                lines.push(Line::from(""));
            }
            _ => {}
        }
    }
    flush(&mut lines, &mut spans);
    while lines
        .last()
        .is_some_and(|line| line.spans.iter().all(|span| span.content.trim().is_empty()))
    {
        lines.pop();
    }
    lines
}

fn style(bold: usize, italic: usize, strike: usize, heading: usize) -> Style {
    let mut style = Style::default();
    if bold > 0 || heading > 0 {
        style = style.add_modifier(Modifier::BOLD);
    }
    if italic > 0 {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if strike > 0 {
        style = style.add_modifier(Modifier::CROSSED_OUT);
    }
    if heading > 0 {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    style
}

fn flush(lines: &mut Vec<Line<'static>>, spans: &mut Vec<Span<'static>>) {
    if !spans.is_empty() {
        lines.push(Line::from(std::mem::take(spans)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_markdown_headings_bullets_and_emphasis() {
        let lines = render(
            "# Sword\n\n*Weapon*\n\nSharp.\n\n- Damage +5\n- Speed -1\n\n_place: inventory_",
        );
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        assert!(text.iter().any(|line| line == "Sword"), "{text:?}");
        assert!(text.iter().any(|line| line == "Weapon"), "{text:?}");
        assert!(text.iter().any(|line| line == "- Damage +5"), "{text:?}");
        assert!(
            text.iter().any(|line| line == "place: inventory"),
            "{text:?}"
        );
        let heading = lines.iter().find(|line| {
            line.spans
                .iter()
                .any(|span| span.content.as_ref() == "Sword")
        });
        assert!(heading
            .unwrap()
            .spans
            .iter()
            .any(|span| span.style.add_modifier.contains(Modifier::BOLD)));
    }
}

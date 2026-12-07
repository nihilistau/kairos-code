//! What the TUI shows: transcript entries, turned into wrapped lines for a given width.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone)]
pub enum Entry {
    User {
        text: String,
        /// Typed while the agent was working; goes in before its next request.
        queued: bool,
    },
    Assistant(String),
    Reasoning(String),
    Tool {
        name: String,
        summary: String,
        args: Value,
        /// None while running.
        ok: Option<bool>,
        output: String,
    },
    Info(String),
    Warn(String),
    Error(String),
}

/// Lines shown for a collapsed tool output or diff before "ctrl+o to expand".
const COLLAPSED_DIFF: usize = 12;
const EXPANDED_OUTPUT: usize = 60;

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

/// Hard-wraps `text` to `width` columns, first line after `first`, the rest after `rest`.
pub fn wrap(
    text: &str,
    width: usize,
    style: Style,
    first: Span<'static>,
    rest: &str,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let width = width.max(8);
    let mut prefix = first;
    for raw in text.split('\n') {
        let raw = raw.trim_end_matches('\r').replace('\t', "    ");
        let mut cur = String::new();
        let mut w = prefix.width();
        let emit = |cur: &mut String, prefix: &mut Span<'static>, out: &mut Vec<Line<'static>>| {
            let p = std::mem::replace(prefix, Span::styled(rest.to_owned(), dim()));
            out.push(Line::from(vec![
                p,
                Span::styled(std::mem::take(cur), style),
            ]));
        };
        for ch in raw.chars() {
            let cw = ch.width().unwrap_or(0);
            if w + cw > width && !cur.is_empty() {
                emit(&mut cur, &mut prefix, &mut out);
                w = rest.chars().count();
            }
            cur.push(ch);
            w += cw;
        }
        emit(&mut cur, &mut prefix, &mut out);
    }
    out
}

fn more(n: usize) -> Line<'static> {
    Line::styled(format!("    … {n} more lines (ctrl+o to expand)"), dim())
}

/// `-`/`+` lines between two texts.
pub fn diff_lines(old: &str, new: &str) -> Vec<(char, String)> {
    let d = similar::TextDiff::from_lines(old, new);
    d.iter_all_changes()
        .map(|c| {
            let tag = match c.tag() {
                similar::ChangeTag::Delete => '-',
                similar::ChangeTag::Insert => '+',
                similar::ChangeTag::Equal => ' ',
            };
            (tag, c.value().trim_end_matches(['\n', '\r']).to_owned())
        })
        .collect()
}

fn diff_view(rows: &[(char, String)], width: usize, expand: bool) -> Vec<Line<'static>> {
    let limit = if expand { usize::MAX } else { COLLAPSED_DIFF };
    let mut out = Vec::new();
    for (tag, text) in rows.iter().take(limit) {
        let style = match tag {
            '-' => Style::default().fg(Color::Red),
            '+' => Style::default().fg(Color::Green),
            _ => dim(),
        };
        out.extend(wrap(
            text,
            width,
            style,
            Span::styled(format!("    {tag} "), style),
            "      ",
        ));
    }
    if rows.len() > limit {
        out.push(more(rows.len() - limit));
    }
    out
}

/// The lines for one entry.
pub fn entry_lines(e: &Entry, width: usize, expand: bool) -> Vec<Line<'static>> {
    match e {
        Entry::User { text, queued } => {
            let style = Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD);
            let mut l = wrap(text, width, style, Span::styled("› ", style), "  ");
            if *queued {
                l.push(Line::styled(
                    "  (queued: goes in before the next request)",
                    dim(),
                ));
            }
            l
        }
        Entry::Assistant(t) => wrap(
            t.trim_start_matches('\n'),
            width,
            Style::default(),
            Span::raw(""),
            "",
        ),
        Entry::Reasoning(t) => {
            let style = dim().add_modifier(Modifier::ITALIC);
            if expand {
                wrap(t.trim(), width, style, Span::styled("∴ ", style), "  ")
            } else {
                let last = t.trim().lines().last().unwrap_or("").to_owned();
                let head = format!("∴ thinking ({} chars) ", t.len());
                let room = width.saturating_sub(head.chars().count() + 2);
                let tail: String = last
                    .chars()
                    .rev()
                    .take(room)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                vec![Line::from(vec![
                    Span::styled(head, style),
                    Span::styled(tail, style),
                ])]
            }
        }
        Entry::Tool {
            name,
            summary,
            args,
            ok,
            output,
        } => {
            let (mark, color) = match ok {
                None => ("◌", Color::Yellow),
                Some(true) => ("●", Color::Green),
                Some(false) => ("●", Color::Red),
            };
            let head = Line::from(vec![
                Span::styled(format!("{mark} "), Style::default().fg(color)),
                Span::styled(name.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(" "),
                Span::styled(summary.clone(), Style::default().fg(Color::Gray)),
            ]);
            let mut out = vec![head];
            let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
            let failed = *ok == Some(false);
            match name.as_str() {
                "edit" if !failed => out.extend(diff_view(
                    &diff_lines(s("old_string"), s("new_string")),
                    width,
                    expand,
                )),
                "write" if !failed => {
                    let rows: Vec<(char, String)> =
                        s("content").lines().map(|l| ('+', l.to_owned())).collect();
                    if expand {
                        out.extend(diff_view(&rows, width, true));
                    } else {
                        out.push(Line::styled(
                            format!("    + {} lines (ctrl+o to show)", rows.len()),
                            dim(),
                        ));
                    }
                }
                _ if ok.is_some() => {
                    let lines: Vec<&str> = output.trim_end().lines().collect();
                    let style = if failed {
                        Style::default().fg(Color::Red)
                    } else {
                        dim()
                    };
                    let shown = if expand { EXPANDED_OUTPUT } else { 1 };
                    for l in lines.iter().take(shown) {
                        out.extend(wrap(l, width, style, Span::styled("  ⎿ ", dim()), "    "));
                    }
                    if lines.len() > shown {
                        out.push(more(lines.len() - shown));
                    }
                }
                _ => {}
            }
            out
        }
        Entry::Info(t) => wrap(t, width, dim(), Span::raw(""), ""),
        Entry::Warn(t) => {
            let st = Style::default().fg(Color::Yellow);
            wrap(t, width, st, Span::styled("! ", st), "  ")
        }
        Entry::Error(t) => {
            let st = Style::default().fg(Color::Red);
            wrap(t, width, st, Span::styled("✗ ", st), "  ")
        }
    }
}

/// All entries as lines, with a blank line between entries (none between consecutive tool calls).
pub fn transcript(entries: &[Entry], width: usize, expand: bool) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let both_tools = i > 0
            && matches!(e, Entry::Tool { .. })
            && matches!(entries[i - 1], Entry::Tool { .. });
        if i > 0 && !both_tools {
            out.push(Line::raw(""));
        }
        out.extend(entry_lines(e, width, expand));
    }
    out
}

/// `12.3k`
pub fn kilo(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn wraps_to_width_with_prefixes() {
        let l = wrap("abcdefghij\nxy", 8, Style::default(), Span::raw("> "), "  ");
        let t: Vec<String> = l.iter().map(text).collect();
        assert_eq!(t, ["> abcdef", "  ghij", "  xy"]);
        assert!(l.iter().all(|l| l.width() <= 8));
    }

    #[test]
    fn edit_shows_a_diff_collapsed_and_expanded() {
        let old = (0..20).map(|i| format!("line {i}\n")).collect::<String>();
        let new = old.replace("line 3\n", "line three\n");
        let e = Entry::Tool {
            name: "edit".into(),
            summary: "a.rs".into(),
            args: json!({"path": "a.rs", "old_string": old, "new_string": new}),
            ok: Some(true),
            output: "ok".into(),
        };
        let collapsed: Vec<String> = entry_lines(&e, 80, false).iter().map(text).collect();
        assert!(
            collapsed.iter().any(|l| l == "    - line 3"),
            "{collapsed:?}"
        );
        assert!(
            collapsed.iter().any(|l| l == "    + line three"),
            "{collapsed:?}"
        );
        assert!(collapsed.last().unwrap().contains("more lines"));
        let expanded = entry_lines(&e, 80, true);
        assert_eq!(expanded.len(), 1 + 21);
    }

    #[test]
    fn tool_output_collapses_to_one_line() {
        let e = Entry::Tool {
            name: "shell".into(),
            summary: "cargo test".into(),
            args: json!({}),
            ok: Some(true),
            output: "a\nb\nc".into(),
        };
        let t: Vec<String> = entry_lines(&e, 80, false).iter().map(text).collect();
        assert_eq!(t[1], "  ⎿ a");
        assert!(t[2].contains("2 more lines"));
        assert_eq!(entry_lines(&e, 80, true).len(), 4);
    }
}

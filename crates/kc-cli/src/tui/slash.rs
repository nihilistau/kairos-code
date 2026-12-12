//! Slash commands typed in the TUI.

use super::{App, Job, find_session, mode_name, sessions_dir};
use kc_config::settings::{self, List, Mode, Rule, Source};
use kc_providers::{Message, ReasoningControl, Role};

pub const HELP: &str = "\
/help                   this list
/plan [task]            read-only planning (thinking on); approve the plan to implement it
/mode MODE              default | accept-edits | plan | bypass (bypass needs --yolo)
/permissions            mode, rules and where each came from
/allow RULE [WHERE]     add a rule, e.g. /allow Shell(cargo test:*); WHERE = project (default), local, user
/ask RULE [WHERE]       ... that always asks
/deny RULE [WHERE]      ... that refuses
/unrule RULE            remove a rule from every settings file
/think on|off|N         reasoning for execution turns (N = budget in tokens)
/compact                summarise the conversation now to free context
/status                 tokens, cache, time and tool counts for this session
/sessions               this project's saved sessions
/skills                 skills the agent can load
/memory                 memory files (project and user)
/git [ARGS]             branch, changes and recent commits; with ARGS, runs git ARGS (e.g. /git diff --stat)
/note TEXT              add an entry to the project notebook (.kc/notes.md); /note alone shows it
/resume N|ID            switch to a saved session
/clear                  start a new session
/expand                 show tool output and diffs in full (also ctrl+o)
/export [FILE]          write conversation as Markdown
/quit                   leave (also ctrl+c on an empty line)
Keys: enter send · alt+enter or ctrl+j newline · esc interrupt · pgup/pgdn scroll · up/down history.
Typing while the agent works queues the message; it goes in before the next request.";

/// Commands that change the agent wait until it's free.
fn needs_idle(cmd: &str) -> bool {
    !matches!(
        cmd,
        "/help"
            | "/?"
            | "/expand"
            | "/quit"
            | "/exit"
            | "/permissions"
            | "/sessions"
            | "/skills"
            | "/memory"
            | "/note"
            | "/notes"
            | "/status"
            | "/export"
            | "/git"
    )
}

pub fn run(app: &mut App, line: &str) {
    let mut words = line.split_whitespace();
    let cmd = words.next().unwrap_or("");
    let rest = line[cmd.len()..].trim();
    if needs_idle(cmd) && app.busy() {
        app.warn(format!(
            "{cmd} has to wait until the agent is free (esc interrupts)"
        ));
        return;
    }
    match cmd {
        "/help" | "/?" => app.info(HELP),
        "/quit" | "/exit" => app.quit = true,
        "/expand" => app.expand = !app.expand,
        "/mode" => match rest.parse::<Mode>() {
            Ok(m) => set_mode(app, m),
            Err(e) => app.warn(format!("{e}; now {}", mode_name(app.mode))),
        },
        "/plan" => {
            if app.mode != Mode::Plan {
                app.mode_before_plan = app.mode;
                set_mode(app, Mode::Plan);
            }
            if !rest.is_empty() {
                app.run_task(format!(
                    "{rest}\n\nPlan only: explore what you need, then reply with a numbered plan (files to change, \
                     what changes, how to check it). Don't make changes yet."
                ));
            }
        }
        "/permissions" => permissions(app),
        "/allow" | "/ask" | "/deny" => {
            let list: List = cmd[1..].parse().expect("list name");
            add_rule(app, list, rest);
        }
        "/unrule" => remove_rule(app, rest),
        "/think" => think(app, rest),
        "/compact" => app.start(Job::Compact),
        "/status" => status(app),
        "/git" => git(app, rest),
        "/export" => export(app, rest),
        "/sessions" => {
            let Some(dir) = sessions_dir(&app.root) else {
                return;
            };
            let list = kc_core::session::list(&dir);
            let mut out = String::from("sessions (newest first; /resume N):");
            for (i, s) in list.iter().take(20).enumerate() {
                let mark = if s.id == app.session_id { "*" } else { " " };
                out.push_str(&format!(
                    "\n{mark}{:>3}  {}  {:>4} msgs  {}",
                    i + 1,
                    s.id,
                    s.messages,
                    kc_tools::clip(&s.title, 60).replace('\n', " ")
                ));
            }
            app.info(out);
        }
        "/skills" | "/memory" | "/note" | "/notes" => knowledge(app, cmd, rest),
        "/resume" => match find_session(&app.root, (!rest.is_empty()).then_some(rest)) {
            Ok(path) => {
                if let Err(e) = app.load(&path) {
                    app.error(e.to_string());
                }
            }
            Err(e) => app.warn(e),
        },
        "/clear" | "/new" => {
            app.entries.clear();
            app.stats = Default::default();
            match app.fresh() {
                Ok(()) => app.info(format!("new session {}", app.session_id)),
                Err(e) => app.error(e.to_string()),
            }
        }
        _ => app.warn(format!("unknown command {cmd}; /help lists them")),
    }
}

/// Read at the time of asking, so a skill or memory file written since the session began shows up here
/// (the agent itself sees it from the next session on).
fn knowledge(app: &mut App, cmd: &str, rest: &str) {
    let user = settings::Settings::user_dir();
    let k = kc_core::knowledge::Knowledge::load(&app.root, user.as_deref());
    match cmd {
        "/skills" => app.info(
            crate::know::skills_view(&app.root, &k)
                .trim_end()
                .to_owned(),
        ),
        "/memory" => app.info(crate::know::memory_view(&k).trim_end().to_owned()),
        _ if rest.is_empty() => match std::fs::read_to_string(&k.notes) {
            Ok(t) if !t.trim().is_empty() => app.info(t.trim_end().to_owned()),
            _ => app.info(format!("{} is empty", k.notes.display())),
        },
        _ => match kc_core::knowledge::add_note(&k.notes, "user", rest) {
            Ok(()) => app.info(format!("added to {}", k.notes.display())),
            Err(e) => app.error(e),
        },
    }
}

fn set_mode(app: &mut App, m: Mode) {
    let Some(a) = &mut app.agent else { return };
    a.set_mode(m);
    app.mode = a.policy().mode();
    if app.mode != m {
        app.warn(format!(
            "{} needs --yolo; mode stays {}",
            mode_name(m),
            mode_name(app.mode)
        ));
    } else {
        app.info(format!("mode {}", mode_name(m)));
    }
    if m != Mode::Plan {
        app.plan_review = false;
    }
}

fn permissions(app: &mut App) {
    let Some(a) = &app.agent else {
        app.warn("the agent is busy; try again when it's free");
        return;
    };
    let s = &a.policy().settings;
    let mut out = format!(
        "mode {} ({})",
        mode_name(a.policy().mode()),
        s.mode_source
            .map_or("default".to_owned(), |src| src.to_string())
    );
    for (label, rules) in [("deny", &s.deny), ("ask", &s.ask), ("allow", &s.allow)] {
        for r in rules {
            out.push_str(&format!("\n  {label:<5} {r}  ({})", r.source));
        }
    }
    if s.allow.is_empty() && s.ask.is_empty() && s.deny.is_empty() {
        out.push_str("\n  no rules");
    }
    out.push_str("\nfiles:");
    for src in [Source::User, Source::Project, Source::Local] {
        if let Some(p) = settings::file_for(src, &app.root) {
            let state = if p.exists() { "" } else { " (none)" };
            out.push_str(&format!("\n  {src}: {}{state}", p.display()));
        }
    }
    out.push_str("\nedit with /allow, /ask, /deny RULE [project|local|user] and /unrule RULE");
    app.info(out);
}

fn source_of(word: Option<&str>) -> Result<Source, String> {
    match word {
        None | Some("project") => Ok(Source::Project),
        Some("local") => Ok(Source::Local),
        Some("user") => Ok(Source::User),
        Some(w) => Err(format!(
            "unknown settings file {w:?} (project, local, user)"
        )),
    }
}

/// `Shell(cargo test:*) local` -> ("Shell(cargo test:*)", Some("local")). The rule may contain spaces.
fn split_rule(rest: &str) -> (&str, Option<&str>) {
    match rest.rsplit_once(' ') {
        Some((rule, w)) if ["project", "local", "user"].contains(&w) => (rule.trim(), Some(w)),
        _ => (rest, None),
    }
}

fn add_rule(app: &mut App, list: List, rest: &str) {
    let (text, where_) = split_rule(rest);
    let source = match source_of(where_) {
        Ok(s) => s,
        Err(e) => return app.warn(e),
    };
    let rule = match Rule::parse(text, source) {
        Ok(r) => r,
        Err(e) => return app.warn(e.to_string()),
    };
    let Some(path) = settings::file_for(source, &app.root) else {
        return;
    };
    match settings::edit_rule(&path, list, text, true) {
        Ok(changed) => {
            let shown = rule.to_string();
            if let Some(a) = &mut app.agent {
                a.policy_mut().settings.add_rule(list, rule);
            }
            app.info(format!(
                "{} {shown} {} {}",
                list.key(),
                if changed { "added to" } else { "already in" },
                path.display()
            ));
        }
        Err(e) => app.error(e.to_string()),
    }
}

fn remove_rule(app: &mut App, rule: &str) {
    if let Err(e) = Rule::parse(rule, Source::Flag) {
        return app.warn(e.to_string());
    }
    let mut removed = Vec::new();
    for src in [Source::User, Source::Project, Source::Local] {
        let Some(path) = settings::file_for(src, &app.root) else {
            continue;
        };
        for list in [List::Allow, List::Ask, List::Deny] {
            match settings::edit_rule(&path, list, rule, false) {
                Ok(true) => removed.push(format!("{} in {}", list.key(), path.display())),
                Ok(false) => {}
                Err(e) => app.error(e.to_string()),
            }
        }
    }
    if let Some(a) = &mut app.agent {
        for list in [List::Allow, List::Ask, List::Deny] {
            a.policy_mut().settings.remove_rule(list, rule);
        }
    }
    if removed.is_empty() {
        app.warn(format!(
            "{rule} isn't in any settings file (command-line rules last for the session)"
        ));
    } else {
        app.info(format!("removed {rule}: {}", removed.join(", ")));
    }
}

fn think(app: &mut App, arg: &str) {
    let Some(a) = &mut app.agent else { return };
    let cur = a.config().reasoning;
    let new = match arg {
        "on" => ReasoningControl {
            enabled: true,
            ..cur
        },
        "off" => ReasoningControl {
            enabled: false,
            ..cur
        },
        n => match n.parse::<u32>() {
            Ok(b) => ReasoningControl {
                enabled: true,
                budget: Some(b),
            },
            Err(_) => {
                let plan = a.config().plan_reasoning;
                return app.info(format!(
                    "execution turns: thinking {} (budget {:?}); plan turns: {:?}. /think on|off|N",
                    if cur.enabled { "on" } else { "off" },
                    cur.budget,
                    plan.map(|p| (p.enabled, p.budget))
                ));
            }
        },
    };
    a.config_mut().reasoning = new;
    app.info(format!(
        "execution turns: thinking {}{}",
        if new.enabled { "on" } else { "off" },
        new.budget
            .filter(|_| new.enabled)
            .map(|b| format!(", budget {b}"))
            .unwrap_or_default()
    ));
}

fn status(app: &mut App) {
    let Some(a) = &app.agent else {
        app.warn("the agent is busy; try again when it's free");
        return;
    };
    let line = crate::run::summary(kc_core::agent::StopReason::Done, &a.totals);
    let line = line.trim_start_matches("stop: Done | ").to_owned();
    let est = a.next_prompt_estimate();
    app.info(format!(
        "session {} · {} messages · next prompt ~{} tokens · {} compactions\n{line}",
        app.session_id,
        a.messages.len(),
        est,
        a.totals.compactions
    ));
}

/// `/git` alone: where the repository stands. `/git ARGS`: git itself, run for the person who typed it.
fn git(app: &mut App, rest: &str) {
    use kc_tools::git;
    let t = std::time::Duration::from_secs(30);
    if rest.is_empty() {
        match git::summary(&app.root, 5) {
            Some(v) => app.info(git::summary_text(&v)),
            None => app.warn(format!("{} is not in a git repository", app.root.display())),
        }
        return;
    }
    let words = match git::split_args(rest) {
        Ok(w) => w,
        Err(e) => return app.warn(e),
    };
    let args: Vec<&str> = words.iter().map(String::as_str).collect();
    match git::run(&app.root, &args, t) {
        Ok(out) if out.trim().is_empty() => app.info(format!("git {rest}: done")),
        Ok(out) => app.info(kc_tools::clip(out.trim_end(), 20_000)),
        Err(e) => app.warn(format!("git {rest}: {e}")),
    }
}

fn export(app: &mut App, rest: &str) {
    let Some(a) = &app.agent else {
        app.warn("the agent is busy; try again when it's free");
        return;
    };
    let path = if rest.is_empty() {
        app.root.join(format!("kc-session-{}.md", app.session_id))
    } else {
        let p = std::path::Path::new(rest);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            app.root.join(p)
        }
    };
    let md = export_markdown(&a.messages);
    match std::fs::write(&path, md) {
        Ok(()) => app.info(format!("exported to {}", path.display())),
        Err(e) => app.error(format!("export failed: {e}")),
    }
}

/// Build Markdown from conversation messages.
///
/// - `Role::User` → quoted block (`> `)
/// - `Role::Assistant` → content as-is, then each tool call as a bold line with
///   its summary and the first 20 lines of its result in a fenced code block.
/// - `Role::System` and `Role::Tool` (handled inline with tool calls) are skipped.
fn export_markdown(messages: &[Message]) -> String {
    let mut out = String::new();
    for msg in messages {
        match msg.role {
            Role::System => {}
            Role::User => {
                for line in msg.content.lines() {
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
                out.push('\n');
            }
            Role::Assistant => {
                if !msg.content.is_empty() {
                    out.push_str(&msg.content);
                    out.push('\n');
                }
                for call in &msg.tool_calls {
                    let summary = kc_core::agent::summarize(&call.name, &call.arguments);
                    out.push_str(&format!("**{}**({})\n", call.name, summary));
                    // Find the matching tool result
                    let result = messages.iter().find_map(|m| {
                        if m.role == Role::Tool && m.tool_call_id.as_deref() == Some(&call.id) {
                            Some(&m.content)
                        } else {
                            None
                        }
                    });
                    if let Some(result) = result {
                        let lines: Vec<&str> = result.lines().take(20).collect();
                        out.push_str("```\n");
                        for l in &lines {
                            out.push_str(l);
                            out.push('\n');
                        }
                        out.push_str("```\n");
                    }
                    out.push('\n');
                }
            }
            Role::Tool => {
                // Standalone tool messages not attached to an assistant turn — skip them
                // (they are consumed inline above).
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kc_providers::{Message, Role, ToolCall};
    use serde_json::json;

    #[test]
    fn rule_and_where() {
        assert_eq!(
            split_rule("Shell(cargo test:*)"),
            ("Shell(cargo test:*)", None)
        );
        assert_eq!(
            split_rule("Shell(cargo test:*) local"),
            ("Shell(cargo test:*)", Some("local"))
        );
        assert!(source_of(Some("nowhere")).is_err());
    }

    #[test]
    fn export_markdown_basic() {
        let messages = vec![
            Message {
                role: Role::System,
                content: "You are a helpful assistant.".into(),
                reasoning: None,
                tool_calls: vec![],
                tool_call_id: None,
                images: Vec::new(),
            },
            Message {
                role: Role::User,
                content: "Hello, what is 2+2?".into(),
                reasoning: None,
                tool_calls: vec![],
                tool_call_id: None,
                images: Vec::new(),
            },
            Message {
                role: Role::Assistant,
                content: "Let me calculate.".into(),
                reasoning: None,
                tool_calls: vec![ToolCall {
                    id: "call_1".into(),
                    name: "shell".into(),
                    arguments: json!({"command": "echo $((2+2))"}),
                }],
                tool_call_id: None,
                images: Vec::new(),
            },
            Message {
                role: Role::Tool,
                content: "4\n".into(),
                reasoning: None,
                tool_calls: vec![],
                tool_call_id: Some("call_1".into()),
                images: Vec::new(),
            },
            Message {
                role: Role::Assistant,
                content: "The answer is 4.".into(),
                reasoning: None,
                tool_calls: vec![],
                tool_call_id: None,
                images: Vec::new(),
            },
        ];
        let md = export_markdown(&messages);
        // System message is skipped
        assert!(md.contains("> Hello, what is 2+2?"));
        // Assistant text
        assert!(md.contains("Let me calculate."));
        // Tool call line
        assert!(md.contains("**shell**(echo $((2+2)))"));
        // Fenced block with result
        assert!(md.contains("```\n4\n```"));
        // Final assistant
        assert!(md.contains("The answer is 4."));
    }

    #[test]
    fn export_markdown_multiline_user() {
        let messages = vec![Message {
            role: Role::User,
            content: "line one\nline two".into(),
            reasoning: None,
            tool_calls: vec![],
            tool_call_id: None,
            images: Vec::new(),
        }];
        let md = export_markdown(&messages);
        assert_eq!(md, "> line one\n> line two\n\n");
    }

    #[test]
    fn export_markdown_tool_result_truncated_to_20_lines() {
        let long_result: String = (1..=30)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let messages = vec![
            Message {
                role: Role::Assistant,
                content: String::new(),
                reasoning: None,
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: json!({"path": "foo.rs"}),
                }],
                tool_call_id: None,
                images: Vec::new(),
            },
            Message {
                role: Role::Tool,
                content: long_result,
                reasoning: None,
                tool_calls: vec![],
                tool_call_id: Some("c1".into()),
                images: Vec::new(),
            },
        ];
        let md = export_markdown(&messages);
        // Should contain lines 1-20 but not 21-30
        assert!(md.contains("line 1"));
        assert!(md.contains("line 20"));
        assert!(!md.contains("line 21"));
    }
}

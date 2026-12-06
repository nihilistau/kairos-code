//! Turning what a model actually emitted into valid tool calls.
//!
//! Local models fumble tool-call formats: arguments with a trailing comma or cut off mid-object, a
//! misspelt argument name, a number sent as a string, or the whole call written into the text instead
//! of the structured field. Each fix is recorded so the scoreboard can count them.

use crate::types::ToolDef;
use serde_json::{Map, Value};

/// A call as the model produced it, before validation.
#[derive(Debug, Clone, PartialEq)]
pub struct RawCall {
    pub name: String,
    pub arguments: RawArgs,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RawArgs {
    /// The argument string from a structured tool call (should be JSON).
    Text(String),
    /// Already parsed (from a call found in text, or an Anthropic `input`).
    Json(Value),
}

/// Validates and repairs one call against the offered tools. `None` when the name matches no tool even
/// after repair (the caller then leaves it as text for the model to see in the next turn).
pub fn repair_call(
    call: RawCall,
    tools: &[ToolDef],
    repairs: &mut Vec<String>,
) -> Option<(String, Value)> {
    let tool = match_tool(&call.name, tools, repairs)?;
    let mut args = match call.arguments {
        RawArgs::Json(v) => v,
        RawArgs::Text(t) => match parse_lenient(&t) {
            Ok((v, fixes)) => {
                for f in fixes {
                    repairs.push(format!("{}: {f}", tool.name));
                }
                v
            }
            Err(_) => {
                repairs.push(format!(
                    "{}: unparseable arguments kept as a string",
                    tool.name
                ));
                Value::String(t)
            }
        },
    };
    fix_args(&tool.name, &mut args, &tool.parameters, repairs);
    Some((tool.name.clone(), args))
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn match_tool<'a>(
    name: &str,
    tools: &'a [ToolDef],
    repairs: &mut Vec<String>,
) -> Option<&'a ToolDef> {
    if let Some(t) = tools.iter().find(|t| t.name == name) {
        return Some(t);
    }
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    let i = closest(name, &names)?;
    repairs.push(format!("tool name {name:?} -> {:?}", tools[i].name));
    Some(&tools[i])
}

/// Index of the candidate that equals `want` ignoring case and separators, or is within edit distance
/// 2 of it with no tie.
fn closest(want: &str, candidates: &[&str]) -> Option<usize> {
    let w = norm(want);
    if let Some(i) = candidates.iter().position(|c| norm(c) == w) {
        return Some(i);
    }
    let mut best: Option<(usize, usize)> = None;
    let mut tie = false;
    for (i, c) in candidates.iter().enumerate() {
        let d = edit_distance(&w, &norm(c));
        if d <= 2 {
            match best {
                Some((bd, _)) if d == bd => tie = true,
                Some((bd, _)) if d > bd => {}
                _ => {
                    best = Some((d, i));
                    tie = false;
                }
            }
        }
    }
    if tie { None } else { best.map(|(_, i)| i) }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let sub = prev[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Parses JSON, repairing the usual damage. Returns the value and what was fixed.
pub fn parse_lenient(raw: &str) -> Result<(Value, Vec<&'static str>), serde_json::Error> {
    let mut fixes = Vec::new();
    let mut s = raw.trim().to_owned();
    if s.is_empty() {
        return Ok((
            Value::Object(Map::new()),
            vec!["empty arguments read as {}"],
        ));
    }
    if let Ok(v) = serde_json::from_str::<Value>(&s) {
        return Ok(unwrap_double_encoded(v, &mut fixes));
    }
    if let Some(inner) = strip_fences(&s) {
        s = inner;
        fixes.push("removed code fences");
    }
    if let Some(start) = s.find(['{', '['])
        && start > 0
    {
        s.drain(..start);
        fixes.push("dropped text before the arguments");
    }
    if !s.contains('"') && s.contains('\'') {
        s = s.replace('\'', "\"");
        fixes.push("single quotes -> double quotes");
    }
    let (balanced, mut more) = rebalance(&s);
    fixes.append(&mut more);
    match serde_json::from_str::<Value>(&balanced) {
        Ok(v) => Ok(unwrap_double_encoded(v, &mut fixes)),
        Err(e) => {
            // Last resort: Python literals.
            let py = replace_bare_words(&balanced);
            match serde_json::from_str::<Value>(&py) {
                Ok(v) if py != balanced => {
                    fixes.push("Python literals -> JSON");
                    Ok(unwrap_double_encoded(v, &mut fixes))
                }
                _ => Err(e),
            }
        }
    }
}

fn unwrap_double_encoded(v: Value, fixes: &mut Vec<&'static str>) -> (Value, Vec<&'static str>) {
    if let Value::String(s) = &v
        && let Ok(inner @ Value::Object(_)) = serde_json::from_str::<Value>(s)
    {
        fixes.push("arguments were a JSON string; decoded");
        return (inner, std::mem::take(fixes));
    }
    (v, std::mem::take(fixes))
}

fn strip_fences(s: &str) -> Option<String> {
    let t = s.trim();
    let rest = t.strip_prefix("```")?;
    let rest = rest.split_once('\n').map_or(rest, |(_, r)| r);
    let rest = rest.trim_end();
    Some(rest.strip_suffix("```").unwrap_or(rest).trim().to_owned())
}

/// Walks the text once: drops trailing commas, cuts anything after the top-level value closes, and
/// closes a string or brackets left open (output cut off).
fn rebalance(s: &str) -> (String, Vec<&'static str>) {
    let mut fixes = Vec::new();
    let mut out = String::with_capacity(s.len() + 8);
    let mut stack: Vec<char> = Vec::new();
    let (mut in_str, mut esc) = (false, false);
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => in_str = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                // Trailing comma before a closer.
                let trimmed = out.trim_end().len();
                if out[..trimmed].ends_with(',') {
                    out.truncate(trimmed - 1);
                    if !fixes.contains(&"removed trailing comma") {
                        fixes.push("removed trailing comma");
                    }
                }
                if stack.last() == Some(&c) {
                    stack.pop();
                }
                out.push(c);
                if stack.is_empty() {
                    if chars[i + 1..].iter().any(|c| !c.is_whitespace()) {
                        fixes.push("dropped text after the arguments");
                    }
                    return (out, fixes);
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        out.push(c);
        i += 1;
    }
    if in_str {
        if esc {
            out.pop();
        }
        out.push('"');
        fixes.push("closed an unterminated string");
    }
    if !stack.is_empty() {
        let trimmed = out.trim_end().len();
        out.truncate(trimmed);
        if out.ends_with(',') {
            out.pop();
        }
        // A key with no value (`{"a": 1, "b"`) can't be completed; drop it.
        if out.ends_with(':') {
            out.push_str("null");
        }
        while let Some(c) = stack.pop() {
            out.push(c);
        }
        fixes.push("closed brackets left open");
    }
    (out, fixes)
}

fn replace_bare_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let (mut in_str, mut esc) = (false, false);
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        out.push_str(match word.as_str() {
            "True" => "true",
            "False" => "false",
            "None" => "null",
            w => w,
        });
        word.clear();
    };
    for c in s.chars() {
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c.is_alphabetic() {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            if c == '"' {
                in_str = true;
            }
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Checks arguments against the tool's schema: wraps a bare value for a one-argument tool, renames
/// misspelt keys, and coerces strings that should be numbers or booleans.
fn fix_args(tool: &str, args: &mut Value, schema: &Value, repairs: &mut Vec<String>) {
    let props = schema.get("properties").and_then(Value::as_object);
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(props) = props else { return };

    if !args.is_object() {
        if required.len() == 1 && !args.is_null() {
            let key = required[0].to_owned();
            *args = Value::Object(Map::from_iter([(key.clone(), args.take())]));
            repairs.push(format!("{tool}: bare value wrapped as {key:?}"));
        } else {
            return;
        }
    }
    let obj = args.as_object_mut().expect("object");

    // Pass 1: close spellings (case, separators, a typo or two).
    let unknown: Vec<String> = obj
        .keys()
        .filter(|k| !props.contains_key(*k))
        .cloned()
        .collect();
    for key in &unknown {
        let free: Vec<&str> = props
            .keys()
            .map(String::as_str)
            .filter(|p| !obj.contains_key(*p))
            .collect();
        if let Some(i) = closest(key, &free) {
            let t = free[i].to_owned();
            let v = obj.remove(key).expect("present");
            repairs.push(format!("{tool}: argument {key:?} -> {t:?}"));
            obj.insert(t, v);
        }
    }
    // Pass 2: a key that contains exactly one missing property's name (`file_path` -> `path`), or one
    // unknown key left and one required key missing.
    let unknown: Vec<String> = obj
        .keys()
        .filter(|k| !props.contains_key(*k))
        .cloned()
        .collect();
    let missing: Vec<String> = props
        .keys()
        .filter(|p| !obj.contains_key(*p))
        .cloned()
        .collect();
    let missing_required: Vec<&str> = required
        .iter()
        .copied()
        .filter(|r| !obj.contains_key(*r))
        .collect();
    for key in &unknown {
        let nk = norm(key);
        let contained: Vec<&String> = missing
            .iter()
            .filter(|m| !obj.contains_key(*m) && nk.contains(&norm(m)))
            .collect();
        let target = if contained.len() == 1 {
            Some(contained[0].clone())
        } else if unknown.len() == 1 && missing_required.len() == 1 {
            Some(missing_required[0].to_owned())
        } else {
            None
        };
        if let Some(t) = target {
            let v = obj.remove(key).expect("present");
            repairs.push(format!("{tool}: argument {key:?} -> {t:?}"));
            obj.insert(t, v);
        }
    }

    for (key, value) in obj.iter_mut() {
        let Some(ty) = props
            .get(key)
            .and_then(|p| p.get("type"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let coerced = match (ty, &*value) {
            ("integer", Value::String(s)) => s.trim().parse::<i64>().ok().map(Value::from),
            ("number", Value::String(s)) => s.trim().parse::<f64>().ok().map(Value::from),
            ("boolean", Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            ("string", Value::Number(n)) => Some(Value::String(n.to_string())),
            ("array" | "object", Value::String(s)) => serde_json::from_str::<Value>(s)
                .ok()
                .filter(|v| (ty == "array" && v.is_array()) || (ty == "object" && v.is_object())),
            _ => None,
        };
        if let Some(c) = coerced {
            repairs.push(format!("{tool}: argument {key:?} coerced to {ty}"));
            *value = c;
        }
    }
}

/// Finds tool calls written into the text instead of the structured field: `<tool_call>` blocks (JSON or
/// Qwen's `<function=..><parameter=..>` form), fenced JSON, or a bare JSON object naming a tool.
/// Returns the calls and the text with them removed.
pub fn calls_in_text(text: &str, tools: &[ToolDef]) -> (Vec<RawCall>, String) {
    let mut calls = Vec::new();
    let mut rest = String::new();
    let mut cursor = 0;
    let is_tool = |name: &str| {
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        closest(name, &names).is_some()
    };

    while let Some(off) = text[cursor..].find("<tool_call>") {
        let start = cursor + off;
        let body_start = start + "<tool_call>".len();
        let (body_end, next) = match text[body_start..].find("</tool_call>") {
            Some(e) => (body_start + e, body_start + e + "</tool_call>".len()),
            None => (text.len(), text.len()),
        };
        let body = &text[body_start..body_end];
        if let Some(call) = call_from_xml(body)
            .or_else(|| call_from_json(body))
            .filter(|c| is_tool(&c.name))
        {
            rest.push_str(&text[cursor..start]);
            calls.push(call);
        } else {
            rest.push_str(&text[cursor..next]);
        }
        cursor = next;
    }
    rest.push_str(&text[cursor..]);

    if calls.is_empty() {
        // Fenced blocks, then the whole text as one object.
        let mut out = String::new();
        let mut cur = 0;
        while let Some(off) = rest[cur..].find("```") {
            let start = cur + off;
            let Some(end_off) = rest[start + 3..].find("```") else {
                break;
            };
            let end = start + 3 + end_off + 3;
            let block = &rest[start..end];
            match strip_fences(block)
                .and_then(|b| call_from_json(&b))
                .filter(|c| is_tool(&c.name))
            {
                Some(call) => {
                    out.push_str(&rest[cur..start]);
                    calls.push(call);
                }
                None => out.push_str(&rest[cur..end]),
            }
            cur = end;
        }
        out.push_str(&rest[cur..]);
        rest = out;
        if calls.is_empty()
            && let Some(call) = call_from_json(rest.trim()).filter(|c| is_tool(&c.name))
        {
            calls.push(call);
            rest.clear();
        }
    }
    (calls, rest.trim().to_owned())
}

fn call_from_json(s: &str) -> Option<RawCall> {
    let s = s.trim();
    if !s.starts_with('{') {
        return None;
    }
    let (v, _) = parse_lenient(s).ok()?;
    let obj = v.as_object()?;
    let obj = obj
        .get("function")
        .and_then(Value::as_object)
        .unwrap_or(obj);
    let name = obj.get("name")?.as_str()?.to_owned();
    let args = ["arguments", "parameters", "input", "args"]
        .iter()
        .find_map(|k| obj.get(*k))
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let arguments = match args {
        Value::String(t) => RawArgs::Text(t),
        v => RawArgs::Json(v),
    };
    Some(RawCall { name, arguments })
}

/// `<function=NAME><parameter=KEY>VALUE</parameter>...</function>`
fn call_from_xml(s: &str) -> Option<RawCall> {
    let start = s.find("<function=")? + "<function=".len();
    let name_end = start + s[start..].find('>')?;
    let name = s[start..name_end].trim().to_owned();
    let mut args = Map::new();
    let mut cur = name_end;
    while let Some(off) = s[cur..].find("<parameter=") {
        let k0 = cur + off + "<parameter=".len();
        let k1 = k0 + s[k0..].find('>')?;
        let key = s[k0..k1].trim().to_owned();
        let v0 = k1 + 1;
        let v1 = s[v0..]
            .find("</parameter>")
            .map(|e| v0 + e)
            .or_else(|| s[v0..].find("<parameter=").map(|e| v0 + e))
            .or_else(|| s[v0..].find("</function>").map(|e| v0 + e))
            .unwrap_or(s.len());
        let raw = s[v0..v1].strip_prefix('\n').unwrap_or(&s[v0..v1]);
        let raw = raw.strip_suffix('\n').unwrap_or(raw);
        let value = match serde_json::from_str::<Value>(raw) {
            Ok(v @ (Value::Number(_) | Value::Bool(_) | Value::Object(_) | Value::Array(_))) => v,
            _ => Value::String(raw.to_owned()),
        };
        args.insert(key, value);
        cur = v1;
    }
    Some(RawCall {
        name,
        arguments: RawArgs::Json(Value::Object(args)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tools() -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: json!({"type": "object", "properties": {
                    "path": {"type": "string"}, "offset": {"type": "integer"}, "limit": {"type": "integer"}
                }, "required": ["path"]}),
            },
            ToolDef {
                name: "shell".into(),
                description: "Run a command".into(),
                parameters: json!({"type": "object", "properties": {
                    "command": {"type": "string"}, "timeout_s": {"type": "number"}, "background": {"type": "boolean"}
                }, "required": ["command"]}),
            },
        ]
    }

    fn fix(name: &str, args: &str) -> (Option<(String, Value)>, Vec<String>) {
        let mut r = Vec::new();
        let out = repair_call(
            RawCall {
                name: name.into(),
                arguments: RawArgs::Text(args.into()),
            },
            &tools(),
            &mut r,
        );
        (out, r)
    }

    #[test]
    fn clean_call_needs_no_repair() {
        let (out, r) = fix("read_file", r#"{"path": "src/main.rs"}"#);
        assert_eq!(out.unwrap().1, json!({"path": "src/main.rs"}));
        assert!(r.is_empty(), "{r:?}");
    }

    #[test]
    fn trailing_comma_and_cut_off_object() {
        let (out, r) = fix("read_file", r#"{"path": "a.rs", "limit": 10,}"#);
        assert_eq!(out.unwrap().1, json!({"path": "a.rs", "limit": 10}));
        assert_eq!(r.len(), 1);
        let (out, r) = fix("shell", r#"{"command": "cargo test -p kc"#);
        assert_eq!(out.unwrap().1, json!({"command": "cargo test -p kc"}));
        assert_eq!(r.len(), 2, "{r:?}");
    }

    #[test]
    fn fences_text_and_python_literals() {
        let (out, _) = fix(
            "shell",
            "```json\n{\"command\": \"ls\", \"background\": False}\n```",
        );
        assert_eq!(
            out.unwrap().1,
            json!({"command": "ls", "background": false})
        );
        let (out, _) = fix("shell", "Here you go: {'command': 'ls'} done");
        assert_eq!(out.unwrap().1, json!({"command": "ls"}));
    }

    #[test]
    fn names_and_types_are_fixed() {
        let (out, r) = fix("ReadFile", r#"{"file_path": "x", "Offset": "5"}"#);
        let (name, args) = out.unwrap();
        assert_eq!(name, "read_file");
        assert_eq!(args, json!({"path": "x", "offset": 5}));
        assert_eq!(r.len(), 4, "{r:?}"); // name, file_path, Offset, "5"
    }

    #[test]
    fn bare_value_and_double_encoding() {
        let (out, _) = fix("shell", r#""ls -la""#);
        assert_eq!(out.unwrap().1, json!({"command": "ls -la"}));
        let (out, _) = fix("shell", r#""{\"command\": \"pwd\"}""#);
        assert_eq!(out.unwrap().1, json!({"command": "pwd"}));
    }

    #[test]
    fn unknown_tool_is_rejected() {
        assert!(fix("delete_everything", "{}").0.is_none());
    }

    #[test]
    fn calls_written_into_text() {
        let text = "I'll read it.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\"}}\n</tool_call>";
        let (calls, rest) = calls_in_text(text, &tools());
        assert_eq!(calls.len(), 1);
        assert_eq!(rest, "I'll read it.");

        let qwen = "<tool_call>\n<function=shell>\n<parameter=command>\ncargo build\n</parameter>\n<parameter=timeout_s>\n60\n</parameter>\n</function>\n</tool_call>";
        let (calls, rest) = calls_in_text(qwen, &tools());
        assert_eq!(
            calls[0].arguments,
            RawArgs::Json(json!({"command": "cargo build", "timeout_s": 60}))
        );
        assert!(rest.is_empty());

        let fenced = "Running:\n```json\n{\"name\": \"shell\", \"arguments\": {\"command\": \"ls\"}}\n```\nthen check.";
        let (calls, rest) = calls_in_text(fenced, &tools());
        assert_eq!(calls[0].name, "shell");
        assert_eq!(rest, "Running:\n\nthen check.");

        let (calls, _) = calls_in_text("Use ```rust\nfn main() {}\n``` here", &tools());
        assert!(calls.is_empty());
    }
}

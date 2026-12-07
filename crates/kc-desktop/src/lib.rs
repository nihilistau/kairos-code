//! Windows computer use: the UI Automation tree as text, actions on its elements, launching apps, and
//! screenshots read by a vision model.
//!
//! The tree comes first. It names every control with its state (`[on]`, `= "text"`, `[selected]`), costs a
//! few hundred tokens, and lets actions go through UI Automation patterns (invoke, toggle, select,
//! set value) instead of pixel clicks. Screenshots are for what the tree can't say; they go to a vision
//! profile with a question and come back as text, so images never sit in the main conversation.
//!
//! Every tool is checked per app: `Screen(app)` to look, `Desktop(app)` to act (see kc-core's
//! permissions). The UI Automation objects live on one worker thread; tools send it jobs.

use kc_providers::Usage;
use kc_tools::Tool;
use std::sync::Arc;

#[cfg(windows)]
mod tools;
#[cfg(windows)]
mod win;

/// A model that can read screenshots, for `desktop_look`.
pub struct Vision {
    pub backend: Arc<kc_providers::Backend>,
    /// The profile's name, for the tool's output.
    pub name: String,
    pub max_tokens: u32,
}

impl Vision {
    /// Asks the model `prompt` about one PNG. Returns its answer and what the request cost, so the tool
    /// can report it to the agent's totals (see `kc_tools::SideUsage`). Blocks on the async runtime, so
    /// call it from a tool (tools run on blocking threads).
    pub fn ask(&self, prompt: String, png: &[u8]) -> Result<(String, Usage), String> {
        use base64::Engine as _;
        use kc_providers::{ChatRequest, Image, Message, ReasoningControl};
        let mut msg = Message::user(prompt);
        msg.images.push(Image {
            media_type: "image/png".into(),
            data: base64::engine::general_purpose::STANDARD.encode(png),
        });
        let req = ChatRequest {
            messages: vec![msg],
            max_tokens: Some(self.max_tokens),
            reasoning: ReasoningControl::default(),
            ..ChatRequest::default()
        };
        let backend = self.backend.clone();
        let rt = tokio::runtime::Handle::try_current()
            .map_err(|_| "the vision model needs the async runtime".to_string())?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let done = rt
            .block_on(async move { backend.chat(&req, &mut |_| {}, &cancel).await })
            .map_err(|err| format!("vision model {}: {err}", self.name))?;
        let answer = done.message.content.trim();
        if answer.is_empty() {
            return Err(format!("vision model {} gave no answer", self.name));
        }
        Ok((answer.to_owned(), done.usage))
    }
}

/// An image file's bytes (PNG or JPEG) as a PNG no larger than `max_side` on either side, with its size.
pub fn fit_png(bytes: &[u8], max_side: u32) -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("not a readable image: {e}"))?;
    let img = if img.width().max(img.height()) > max_side {
        img.resize(max_side, max_side, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("encoding the image: {e}"))?;
    Ok((png, img.width(), img.height()))
}

/// The desktop tools, or none where computer use isn't supported (anything but Windows).
pub fn tools(vision: Option<Arc<Vision>>) -> Vec<Arc<dyn Tool>> {
    #[cfg(windows)]
    {
        tools::all(vision)
    }
    #[cfg(not(windows))]
    {
        let _ = vision;
        Vec::new()
    }
}

pub fn supported() -> bool {
    cfg!(windows)
}

/// `ctrl+shift+s`, `enter`, `alt+f4`, `ctrl+a` in the notation UI Automation's keyboard takes:
/// `{ctrl}{shift}s`, `{ENTER}`, `{alt}{F4}`, `{ctrl}a` (a held modifier applies to the key after it).
/// Several chords: separate them with spaces.
pub fn key_notation(keys: &str) -> Result<String, String> {
    const MODS: &[&str] = &["ctrl", "control", "alt", "shift", "win", "lwin"];
    /// Named keys the keyboard knows (besides F1-F24).
    const NAMED: &[&str] = &[
        "ENTER",
        "RETURN",
        "TAB",
        "ESC",
        "ESCAPE",
        "SPACE",
        "BACKSPACE",
        "BACK",
        "DELETE",
        "DEL",
        "INSERT",
        "INS",
        "HOME",
        "END",
        "PAGEUP",
        "PGUP",
        "PAGEDOWN",
        "PGDN",
        "LEFT",
        "RIGHT",
        "UP",
        "DOWN",
        "CAPSLOCK",
        "PAUSE",
        "PRINTSCREEN",
    ];
    let mut out = String::new();
    for chord in keys.split_whitespace() {
        // `+` is the separator, so a `+` key is `+` alone or the last of `ctrl++`.
        let (key, mods): (&str, Vec<&str>) = if chord == "+" {
            ("+", Vec::new())
        } else if let Some(rest) = chord.strip_suffix("++") {
            ("+", rest.split('+').collect())
        } else {
            let mut parts: Vec<&str> = chord.split('+').collect();
            let key = parts.pop().unwrap_or_default();
            (key, parts)
        };
        if key.is_empty() || mods.iter().any(|m| m.is_empty()) {
            return Err(format!(
                "{chord:?} isn't a key: write keys like ctrl+s, enter, alt+f4, +"
            ));
        }
        // Words for symbols, which models reach for.
        let key = match key.to_ascii_lowercase().as_str() {
            "plus" | "add" => "+",
            "minus" | "subtract" => "-",
            "multiply" | "times" => "*",
            "divide" => "/",
            "equals" | "equal" => "=",
            "period" | "dot" => ".",
            "comma" => ",",
            _ => key,
        };
        for m in &mods {
            let m = m.to_ascii_lowercase();
            if !MODS.contains(&m.as_str()) {
                return Err(format!("{m:?} is not a modifier (ctrl, alt, shift, win)"));
            }
            let m = if m == "win" { "lwin" } else { &m };
            out.push_str(&format!("{{{m}}}"));
        }
        let k = if key.chars().count() == 1 {
            match key {
                "{" | "}" | "(" | ")" => format!("{{{key}}}"),
                // A capital letter would be typed with shift, which the chord didn't ask for.
                k if !mods.is_empty() => k.to_lowercase(),
                k => k.to_owned(),
            }
        } else {
            let up = key.to_ascii_uppercase();
            let f_key = up
                .strip_prefix('F')
                .and_then(|n| n.parse::<u8>().ok())
                .is_some_and(|n| (1..=24).contains(&n));
            if !f_key && !NAMED.contains(&up.as_str()) {
                return Err(format!(
                    "unknown key {key:?}: use a single character, f1-f24, or one of {}",
                    NAMED.join(", ").to_lowercase()
                ));
            }
            format!("{{{up}}}")
        };
        out.push_str(&k);
    }
    if out.is_empty() {
        return Err("no keys given".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_the_automation_notation() {
        assert_eq!(key_notation("ctrl+s").unwrap(), "{ctrl}s");
        assert_eq!(key_notation("Ctrl+Shift+S").unwrap(), "{ctrl}{shift}s");
        assert_eq!(key_notation("enter").unwrap(), "{ENTER}");
        assert_eq!(key_notation("alt+f4").unwrap(), "{alt}{F4}");
        assert_eq!(key_notation("win+r").unwrap(), "{lwin}r");
        assert_eq!(key_notation("ctrl+a delete").unwrap(), "{ctrl}a{DELETE}");
        assert_eq!(key_notation("(").unwrap(), "{(}");
        assert_eq!(key_notation("1 2 + 3 0 =").unwrap(), "12+30=");
        assert_eq!(key_notation("ctrl++").unwrap(), "{ctrl}+");
        assert_eq!(key_notation("plus equals").unwrap(), "+=");
        assert_eq!(key_notation("f12 pgdn").unwrap(), "{F12}{PGDN}");
        assert!(
            key_notation("numpadadd")
                .unwrap_err()
                .contains("unknown key")
        );
        assert!(key_notation("ctrl+").is_err());
        assert!(key_notation("hyper+x").is_err());
        assert!(key_notation("  ").is_err());
    }
}

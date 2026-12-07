use crate::{Access, Ctx, Tool, ToolResult, arg_str};
use serde_json::{Value, json};
use std::time::Duration;

const MAX_OUTPUT: usize = 30_000;

pub struct Fetch;

impl Tool for Fetch {
    fn name(&self) -> &'static str {
        "fetch"
    }
    fn description(&self) -> &'static str {
        "Fetch a URL (http or https) and return the response body as text. HTML is converted to readable plain text."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "url": {"type": "string", "description": "http or https URL"}
        }, "required": ["url"]})
    }
    fn access(&self) -> Access {
        Access::Fetch
    }
    fn subject(&self, args: &Value) -> Option<String> {
        let url = args.get("url").and_then(Value::as_str)?;
        url_host(url)
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let url = arg_str(args, "url")?;
        // Checks the scheme and that there is a host; the request goes to the URL itself.
        url_host(url).ok_or_else(|| format!("not an http(s) URL: {url}"))?;
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("could not build HTTP client: {e}"))?;
        let resp = client
            .get(url)
            .send()
            .map_err(|e| format!("fetch {url}: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("fetch {url}: HTTP {status}"));
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let body = resp
            .text()
            .map_err(|e| format!("reading response from {url}: {e}"))?;
        let text = if content_type.contains("html") || content_type.contains("xml") {
            html_to_text(&body)
        } else {
            body
        };
        Ok(crate::clip(text.trim(), MAX_OUTPUT))
    }
}

/// Extracts the host from a URL (for permission subject).
pub fn url_host(url: &str) -> Option<String> {
    let lower = url.to_lowercase();
    let (scheme, rest) = lower.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host_port = rest.split('/').next()?;
    let host = host_port.split('@').next_back()?.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}

/// Converts HTML to readable plain text: drops script/style, strips tags, collapses whitespace,
/// decodes common entities.
fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.chars().peekable();
    let mut in_tag = false;
    let mut in_script = false;
    let mut in_style = false;
    let mut last_was_space = false;

    while let Some(c) = chars.next() {
        if in_tag {
            if c == '>' {
                in_tag = false;
            }
        } else if in_script || in_style {
            // Inside script/style content, looking for the closing tag.
            if c == '<' {
                // Read the tag name to check if it's the closing tag.
                let mut tag = String::new();
                for c in chars.by_ref() {
                    if c == '>' {
                        break;
                    }
                    tag.push(c.to_ascii_lowercase());
                }
                let tag_trimmed = tag.trim();
                // Check if we're closing the script/style tag.
                if in_script && tag_trimmed.starts_with("/script") {
                    in_script = false;
                } else if in_style && tag_trimmed.starts_with("/style") {
                    in_style = false;
                }
            }
            // Otherwise discard everything inside script/style.
        } else {
            match c {
                '<' => {
                    // Read the whole tag to check if it's <script> or <style>.
                    let mut tag = String::new();
                    let mut is_opening = false;
                    for c in chars.by_ref() {
                        if c == '>' {
                            break;
                        }
                        tag.push(c.to_ascii_lowercase());
                        if !is_opening && !c.is_whitespace() {
                            is_opening = true;
                        }
                    }
                    let tag_trimmed = tag.trim();
                    if tag_trimmed.starts_with("script") {
                        in_script = true;
                    } else if tag_trimmed.starts_with("style") {
                        in_style = true;
                    }
                }
                '\n' | '\r' | '\t' | ' ' => {
                    if !last_was_space {
                        out.push(' ');
                        last_was_space = true;
                    }
                }
                '&' => {
                    // An entity is `&name;` or `&#n;`; a bare & (as in "AT&T") stays as it is and
                    // consumes nothing, so a tag right after it is still recognised.
                    let mut ahead = chars.clone();
                    let mut entity = String::from("&");
                    let mut closed = false;
                    for c in ahead.by_ref().take(10) {
                        entity.push(c);
                        if c == ';' {
                            closed = true;
                            break;
                        }
                        if !(c.is_ascii_alphanumeric() || c == '#') {
                            break;
                        }
                    }
                    match decode_entity(&entity).filter(|_| closed) {
                        Some(d) => {
                            out.push_str(&d);
                            chars = ahead;
                        }
                        None => out.push('&'),
                    }
                    last_was_space = false;
                }
                _ => {
                    out.push(c);
                    last_was_space = false;
                }
            }
        }
    }

    out.trim().to_owned()
}

/// Decodes the common named entities and numeric ones (`&#39;`, `&#x27;`).
fn decode_entity(entity: &str) -> Option<String> {
    let num = entity
        .strip_prefix("&#")
        .and_then(|n| n.strip_suffix(';'))
        .and_then(|n| match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => n.parse().ok(),
        });
    if let Some(n) = num {
        return char::from_u32(n).map(String::from);
    }
    let s = match entity {
        "&amp;" | "&AMP;" => "&",
        "&lt;" | "&LT;" => "<",
        "&gt;" | "&GT;" => ">",
        "&quot;" | "&QUOT;" => "\"",
        "&apos;" | "&APOS;" => "'",
        "&nbsp;" | "&NBSP;" => " ",
        "&copy;" | "&COPY;" => "©",
        "&reg;" | "&REG;" => "®",
        "&trade;" | "&TRADE;" => "™",
        "&mdash;" | "&MDASH;" => "—",
        "&ndash;" | "&NDASH;" => "–",
        "&hellip;" | "&HELLIP;" => "…",
        "&ldquo;" | "&LDQUO;" => "\u{201c}",
        "&rdquo;" | "&RDQUO;" => "\u{201d}",
        "&lsquo;" | "&LSQUO;" => "\u{2018}",
        "&rsquo;" | "&RSQUO;" => "\u{2019}",
        "&bull;" | "&BULL;" => "•",
        "&middot;" | "&MIDDOT;" => "·",
        _ => return None,
    };
    Some(s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_host_extraction() {
        assert_eq!(url_host("https://docs.rs/std"), Some("docs.rs".into()));
        assert_eq!(url_host("http://example.com"), Some("example.com".into()));
        assert_eq!(
            url_host("https://user:pass@host.com:8080/path"),
            Some("host.com".into())
        );
        assert_eq!(url_host("HTTP://EXAMPLE.COM"), Some("example.com".into()));
        assert_eq!(url_host("ftp://example.com"), None);
        assert_eq!(url_host("not a url"), None);
    }

    #[test]
    fn html_to_text_basic() {
        let html = "<p>Hello <b>world</b></p>";
        assert_eq!(html_to_text(html), "Hello world");
    }

    #[test]
    fn html_to_text_drops_script_and_style() {
        let html = r#"<html>
<head>
<style>body { color: red; }</style>
<script>console.log("hi");</script>
</head>
<body><p>Visible text</p></body>
</html>"#;
        assert_eq!(html_to_text(html), "Visible text");
    }

    #[test]
    fn html_to_text_collapses_whitespace() {
        let html = "<p>  hello \n\n  world  </p>";
        assert_eq!(html_to_text(html), "hello world");
    }

    #[test]
    fn html_to_text_decodes_entities() {
        let html = "<p>a &amp; b &lt; c &gt; d</p>";
        assert_eq!(html_to_text(html), "a & b < c > d");
    }

    #[test]
    fn a_bare_ampersand_is_kept_and_eats_nothing() {
        assert_eq!(
            html_to_text("AT&T <b>rocks</b> &#39;x&#x27; &bogus;"),
            "AT&T rocks 'x' &bogus;"
        );
    }

    #[test]
    #[ignore = "needs the network"]
    fn fetches_a_page_over_https() {
        let out = Fetch
            .run(&json!({"url": "https://example.com/"}), &Ctx::new("."))
            .unwrap();
        assert!(out.contains("Example Domain"), "{out}");
    }

    #[test]
    fn html_to_text_nested_tags() {
        let html = "<div><span>Nested <em>tags</em> here</span></div>";
        assert_eq!(html_to_text(html), "Nested tags here");
    }

    #[test]
    fn html_to_text_attributes() {
        let html = r#"<a href="https://example.com" class="link">Click</a>"#;
        assert_eq!(html_to_text(html), "Click");
    }
}

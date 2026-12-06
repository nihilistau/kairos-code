//! Shared by the subcommands: loading a profile into a backend, and printing agent events.

use kc_config::profile::{self, Profile};
use kc_core::agent::Event;
use kc_providers::{Backend, ReasoningControl, StreamEvent};
use std::io::{IsTerminal, Write};

#[derive(clap::Args, Clone)]
pub struct ModelArgs {
    /// Profile name (looked up in profiles/) or path to a profile TOML.
    #[arg(
        short = 'P',
        long,
        default_value = "qwen4-35b-local",
        env = "KC_PROFILE"
    )]
    pub profile: String,
    /// Turn thinking on (overrides the profile).
    #[arg(long, conflicts_with = "no_think")]
    pub think: bool,
    /// Turn thinking off (overrides the profile).
    #[arg(long)]
    pub no_think: bool,
    /// Reasoning-token budget (overrides the profile).
    #[arg(long)]
    pub budget: Option<u32>,
    /// Maximum output tokens per request (overrides the profile).
    #[arg(long)]
    pub max_tokens: Option<u32>,
}

impl ModelArgs {
    pub fn load(&self) -> Result<(Profile, Backend), Box<dyn std::error::Error>> {
        let p = Profile::load(&profile::find(&self.profile)?)?;
        let b = Backend::from_profile(&p)?;
        Ok((p, b))
    }

    pub fn reasoning(&self, p: &Profile) -> ReasoningControl {
        ReasoningControl {
            enabled: if self.think {
                true
            } else if self.no_think {
                false
            } else {
                p.reasoning.thinking
            },
            budget: self.budget.or(p.reasoning.budget),
        }
    }
}

/// Prints agent events: text to stdout, everything else compactly to stderr.
pub struct Printer {
    pub show_reasoning: bool,
    color: bool,
    in_reasoning: bool,
    at_line_start: bool,
}

impl Printer {
    pub fn new(show_reasoning: bool) -> Self {
        Self {
            show_reasoning,
            color: std::io::stderr().is_terminal(),
            in_reasoning: false,
            at_line_start: true,
        }
    }

    fn dim(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[2m{s}\x1b[0m")
        } else {
            s.to_owned()
        }
    }

    fn end_reasoning(&mut self) {
        if self.in_reasoning {
            if self.color {
                eprint!("\x1b[0m");
            }
            eprintln!();
            self.in_reasoning = false;
        }
    }

    fn newline(&mut self) {
        if !self.at_line_start {
            println!();
            self.at_line_start = true;
        }
    }

    pub fn event(&mut self, e: Event) {
        match e {
            Event::Model(StreamEvent::Reasoning(r)) if self.show_reasoning => {
                if !self.in_reasoning && self.color {
                    eprint!("\x1b[2m");
                }
                self.in_reasoning = true;
                eprint!("{r}");
            }
            Event::Model(StreamEvent::Text(t)) => {
                self.end_reasoning();
                print!("{t}");
                self.at_line_start = t.ends_with('\n');
                let _ = std::io::stdout().flush();
            }
            Event::Model(StreamEvent::ReasoningCapped) => {
                self.end_reasoning();
                eprintln!(
                    "{}",
                    self.dim("[reasoning budget reached; asking for the answer]")
                );
            }
            Event::ToolStart { name, summary } => {
                self.end_reasoning();
                self.newline();
                eprintln!("{}", self.dim(&format!("> {name}: {summary}")));
            }
            Event::ToolEnd {
                ok: false, preview, ..
            } => {
                let first = preview.lines().next().unwrap_or("").to_owned();
                eprintln!("{}", self.dim(&format!("  x {first}")));
            }
            Event::Refused { name, reason } => {
                self.end_reasoning();
                self.newline();
                eprintln!("{}", self.dim(&format!("> {name}: refused ({reason})")));
            }
            Event::Warning(w) => {
                self.end_reasoning();
                self.newline();
                eprintln!("warning: {w}");
            }
            Event::TurnEnd { .. } => {
                self.end_reasoning();
            }
            _ => {}
        }
    }
}

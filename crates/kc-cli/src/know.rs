//! `kc skills`, `kc memory` and `kc notes`: what the agent will see, from the command line.

use kc_core::knowledge::{Knowledge, add_note, skill_roots};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct SkillsArgs {
    /// Project folder (default: current folder).
    #[arg(long)]
    cwd: Option<PathBuf>,
}

#[derive(clap::Args)]
pub struct MemoryArgs {
    /// A memory file to print (e.g. MEMORY.md); with none, lists both folders.
    name: Option<String>,
    /// Look in the user folder (~/.kairos-code/memory) instead of the project's.
    #[arg(long)]
    user: bool,
    /// Project folder (default: current folder).
    #[arg(long)]
    cwd: Option<PathBuf>,
}

#[derive(clap::Args)]
pub struct NotesArgs {
    /// Text to add as a new entry; with none, prints the notebook.
    text: Vec<String>,
    /// Project folder (default: current folder).
    #[arg(long)]
    cwd: Option<PathBuf>,
}

fn load(cwd: &Option<PathBuf>) -> Result<(PathBuf, Knowledge), Box<dyn std::error::Error>> {
    let root = crate::run::root_of(cwd)?;
    let user = kc_config::settings::Settings::user_dir();
    let k = Knowledge::load(&root, user.as_deref());
    Ok((root, k))
}

pub fn skills(a: SkillsArgs) -> Result<(), Box<dyn std::error::Error>> {
    let (root, k) = load(&a.cwd)?;
    print!("{}", skills_view(&root, &k));
    Ok(())
}

pub fn skills_view(root: &Path, k: &Knowledge) -> String {
    let user = kc_config::settings::Settings::user_dir();
    let mut out = String::new();
    if k.skills.is_empty() {
        out.push_str("No skills. Put a folder with a SKILL.md in one of:\n");
    } else {
        for s in &k.skills {
            out.push_str(&format!(
                "{:<20} {:<8} {}\n{:<29} {}\n",
                s.name,
                s.source,
                s.description,
                "",
                s.dir.display()
            ));
        }
        out.push_str("\nLooked in:\n");
    }
    for (dir, source) in skill_roots(root, user.as_deref()) {
        out.push_str(&format!("  {source:<8} {}\n", dir.display()));
    }
    out
}

pub fn memory(a: MemoryArgs) -> Result<(), Box<dyn std::error::Error>> {
    let (_, k) = load(&a.cwd)?;
    match &a.name {
        Some(name) => {
            let dir = if a.user {
                k.user_memory.clone().ok_or("no user memory folder")?
            } else {
                k.project_memory.clone()
            };
            let mut path = dir.join(name);
            if path.extension().is_none() {
                path.set_extension("md");
            }
            print!(
                "{}",
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?
            );
        }
        None => print!("{}", memory_view(&k)),
    }
    Ok(())
}

pub fn memory_view(k: &Knowledge) -> String {
    let mut out = String::new();
    for (label, dir) in k.memory_dirs() {
        out.push_str(&format!("{label}: {}\n", dir.display()));
        let mut files: Vec<(String, u64)> = walk(&dir);
        files.sort();
        if files.is_empty() {
            out.push_str("  (empty)\n");
        }
        for (f, len) in files {
            out.push_str(&format!("  {f} ({len} bytes)\n"));
        }
    }
    out
}

fn walk(dir: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(r) = p.strip_prefix(dir) {
                let len = e.metadata().map_or(0, |m| m.len());
                out.push((r.to_string_lossy().replace('\\', "/"), len));
            }
        }
    }
    out
}

pub fn notes(a: NotesArgs) -> Result<(), Box<dyn std::error::Error>> {
    let (_, k) = load(&a.cwd)?;
    let text = a.text.join(" ");
    if text.trim().is_empty() {
        match std::fs::read_to_string(&k.notes) {
            Ok(t) => print!("{t}"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                println!("{} is empty", k.notes.display());
            }
            Err(e) => return Err(format!("{}: {e}", k.notes.display()).into()),
        }
    } else {
        add_note(&k.notes, "user", &text)?;
        println!("added to {}", k.notes.display());
    }
    Ok(())
}

//! Blender and Godot bridges: the agent drives both through their command lines, headless, and checks its
//! own work. Blender runs bpy scripts (`blender_run`) and renders previews (`blender_render`); Godot checks
//! GDScript (`godot_check`), runs a project headless and reports its errors (`godot_run`), and saves a frame
//! (`godot_capture`). Renders and frames go to a vision profile with a question (`question`, or
//! `image_look` for any image), so the agent sees what it made without images in its own context.
//!
//! Every run executes the agent's code in the app, so the tools ask like shell commands do unless a
//! `Blender` or `Godot` rule allows them.

use kc_desktop::Vision;
use kc_tools::Tool;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod blender;
mod godot;
mod look;

/// The longest side of an image sent to the vision model.
const MAX_SIDE: u32 = 1280;
/// Tool output kept for the model.
const MAX_OUTPUT: usize = 20_000;

/// Where the apps are; `None` for one that isn't installed.
#[derive(Debug, Clone, Default)]
pub struct Apps {
    pub blender: Option<PathBuf>,
    pub godot: Option<PathBuf>,
}

impl Apps {
    /// `KC_BLENDER` / `KC_GODOT`, then `PATH`, then the usual install folders (on Windows,
    /// `Program Files\Blender Foundation\Blender <version>` and `Program Files\Godot` on any drive; the newest
    /// version wins).
    pub fn find() -> Self {
        Self {
            blender: find_blender(),
            godot: find_godot(),
        }
    }
}

/// The tools for the apps that were found, plus `image_look`.
pub fn tools(apps: &Apps, vision: Option<Arc<Vision>>) -> Vec<Arc<dyn Tool>> {
    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    if let Some(exe) = &apps.blender {
        out.extend(blender::tools(exe.clone(), vision.clone()));
    }
    if let Some(exe) = &apps.godot {
        out.extend(godot::tools(exe.clone(), vision.clone()));
    }
    out.push(Arc::new(look::Look { vision }));
    out
}

fn env_exe(var: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os(var)?);
    p.is_file().then_some(p)
}

fn on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        names.iter().find_map(|n| {
            let exe = dir.join(if cfg!(windows) {
                format!("{n}.exe")
            } else {
                (*n).to_owned()
            });
            exe.is_file().then_some(exe)
        })
    })
}

/// `Program Files` on every drive that has one.
fn program_dirs() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    ('C'..='Z')
        .map(|d| PathBuf::from(format!("{d}:\\Program Files")))
        .filter(|p| p.is_dir())
        .collect()
}

/// The numbers in a name, for comparing versions: `Blender 5.2` → [5, 2].
fn version_of(name: &str) -> Vec<u32> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse().ok())
        .collect()
}

fn newest(found: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    found.into_iter().max_by_key(|p| {
        let name = p
            .parent()
            .and_then(Path::file_name)
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        let file = p.file_name().unwrap_or_default().to_string_lossy();
        (version_of(&name), version_of(&file))
    })
}

fn children(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn find_blender() -> Option<PathBuf> {
    env_exe("KC_BLENDER")
        .or_else(|| on_path(&["blender"]))
        .or_else(|| {
            newest(program_dirs().iter().flat_map(|pf| {
                children(&pf.join("Blender Foundation"))
                    .into_iter()
                    .map(|d| d.join("blender.exe"))
                    .filter(|e| e.is_file())
            }))
        })
}

/// On Windows the `_console` build is the one that writes to stdout; prefer it when it sits next to the
/// one found.
fn console_build(exe: PathBuf) -> PathBuf {
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    if cfg!(windows)
        && !name.contains("_console")
        && let Some(stem) = name.strip_suffix(".exe")
    {
        let console = exe.with_file_name(format!("{stem}_console.exe"));
        if console.is_file() {
            return console;
        }
    }
    exe
}

fn find_godot() -> Option<PathBuf> {
    let exe = env_exe("KC_GODOT")
        .or_else(|| on_path(&["godot", "godot4"]))
        .or_else(|| {
            newest(program_dirs().iter().flat_map(|pf| {
                let root = pf.join("Godot");
                let mut dirs = vec![root.clone()];
                dirs.extend(children(&root).into_iter().filter(|p| p.is_dir()));
                dirs.into_iter().flat_map(|d| {
                    children(&d).into_iter().filter(|p| {
                        let n = p.file_name().unwrap_or_default().to_string_lossy();
                        n.starts_with("Godot") && n.ends_with("_console.exe")
                    })
                })
            }))
        })?;
    Some(console_build(exe))
}

/// A path argument resolved against the project root.
fn resolve(root: &Path, p: &str) -> PathBuf {
    kc_tools::normalize(&root.join(p.trim()))
}

/// What a run printed, trimmed to what the model needs, with how it ended.
fn ending(done: &kc_tools::Captured, timeout_s: u64) -> String {
    match done.status {
        None => format!("killed after {timeout_s}s timeout"),
        Some(s) => format!(
            "exit {}, {:.1}s",
            s.code().map_or("signal".into(), |c| c.to_string()),
            done.secs
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_version_wins() {
        let p = |s: &str| PathBuf::from(s);
        let found = [
            p("C:/PF/Blender Foundation/Blender 4.10/blender.exe"),
            p("C:/PF/Blender Foundation/Blender 5.2/blender.exe"),
            p("C:/PF/Blender Foundation/Blender 5.1/blender.exe"),
        ];
        assert_eq!(newest(found.clone()), Some(found[1].clone()));
        let godot = [
            p("D:/PF/Godot/Godot_v4.6.1-stable_win64_console.exe"),
            p("D:/PF/Godot/Godot_v4.7.2-stable_win64_console.exe"),
        ];
        assert_eq!(newest(godot.clone()), Some(godot[1].clone()));
    }
}

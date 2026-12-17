//! `kc mcp` and `kc serve`: Kairos Code as a service that others hand tasks to.

use crate::common::{McpArgs, ModelArgs};
use crate::run::{PermArgs, build_agent, root_of};
use kc_core::agent::DEFAULT_TURNS;
use kc_core::runlog::RunLog;
use kc_server::tasks::{Built, Factory, TaskSpec, Tasks};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(clap::Args, Clone)]
pub struct TaskArgs {
    /// Project folder for tasks that don't name one (default: current folder).
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    #[command(flatten)]
    pub model: ModelArgs,
    #[command(flatten)]
    pub perms: PermArgs,
    #[command(flatten)]
    pub mcp: McpArgs,
    #[command(flatten)]
    pub desktop: crate::common::DesktopArgs,
    /// Model requests a task may make, unless it asks for fewer.
    #[arg(long, default_value_t = DEFAULT_TURNS)]
    pub max_turns: u32,
    /// Tasks that run at once; the rest wait. Local tasks share the GPU, so 1 unless every profile is cloud.
    #[arg(long, default_value_t = 1)]
    pub parallel: usize,
}

#[derive(clap::Args)]
pub struct ServeArgs {
    #[command(flatten)]
    pub task: TaskArgs,
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:7878")]
    pub listen: std::net::SocketAddr,
    /// Require `Authorization: Bearer <token>` (all but /health).
    #[arg(long, env = "KC_SERVE_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    /// The Kairos gateway the room talks to for Shannon's chat, portrait and world (`/kairos/…`).
    #[arg(long, env = "KC_KAIROS_URL", default_value = "http://127.0.0.1:8830")]
    pub kairos: String,
    /// The built Kairos room (default: `ui/dist` next to kc, then in the source tree).
    #[arg(long)]
    pub ui: Option<PathBuf>,
    /// A project whose plans hang in the room, as `NAME=FOLDER` (repeatable; default: the --cwd project).
    #[arg(long = "project", value_name = "NAME=FOLDER")]
    pub projects: Vec<String>,
}

#[derive(clap::Args)]
pub struct RoomArgs {
    #[command(flatten)]
    pub serve: ServeArgs,
    /// Open the room in the default browser instead of a window of its own.
    #[arg(long)]
    pub browser: bool,
}

impl TaskArgs {
    fn tasks(&self) -> Result<Arc<Tasks>, Box<dyn std::error::Error>> {
        let default_root = root_of(&self.cwd)?;
        let args = self.clone();
        let factory: Factory = Arc::new(move |spec: &TaskSpec| {
            build(&args, &default_root, spec).map_err(|e| e.to_string())
        });
        let dir = kc_config::settings::Settings::user_dir().map(|d| d.join("tasks"));
        Ok(Tasks::new(factory, self.parallel, dir))
    }
}

fn build(
    args: &TaskArgs,
    default_root: &std::path::Path,
    spec: &TaskSpec,
) -> Result<Built, Box<dyn std::error::Error>> {
    let root = match &spec.cwd {
        Some(d) => root_of(&Some(d.clone()))?,
        None => default_root.to_path_buf(),
    };
    let mut model = args.model.clone();
    if let Some(p) = &spec.profile {
        model.profile.clone_from(p);
    }
    let policy = args.perms.policy(&root)?;
    let tools = args.mcp.connect(&root);
    let max_turns = spec
        .max_turns
        .map_or(args.max_turns, |m| m.min(args.max_turns));
    let (p, mut agent) = build_agent(
        &root,
        &model,
        policy,
        max_turns,
        None,
        RunLog::none(),
        None,
        true,
    )?;
    agent.add_tools(&tools);
    agent.add_tools(&args.desktop.tools(&p));
    // Saved like any session, so `kc resume` can pick a task up by hand.
    if let Some(dir) = crate::tui::sessions_dir(&root) {
        let store = kc_core::session::SessionStore::create(&dir, &root, &p.name)?;
        agent.attach_session(store, true);
    }
    Ok(Built {
        agent,
        profile: p.name,
        root,
    })
}

/// MCP over stdio: stdout carries the protocol, so everything else goes to stderr.
pub async fn mcp(a: TaskArgs) -> Result<(), Box<dyn std::error::Error>> {
    let tasks = a.tasks()?;
    eprintln!("kc mcp: serving tasks over stdio");
    kc_mcp::server::serve_stdio(Arc::new(kc_server::McpTasks { tasks })).await?;
    Ok(())
}

pub async fn serve(a: ServeArgs) -> Result<(), Box<dyn std::error::Error>> {
    let tasks = a.task.tasks()?;
    if !a.listen.ip().is_loopback() && a.token.is_none() {
        return Err("listening beyond this machine needs --token (or KC_SERVE_TOKEN)".into());
    }
    eprintln!(
        "kc serve: http://{} (tasks, events, MCP at /mcp){}",
        a.listen,
        if a.token.is_some() {
            ", token required"
        } else {
            ""
        }
    );
    let room = room(&a)?;
    match &room.ui_dir {
        Some(d) => eprintln!(
            "kc serve: the Kairos room at http://{}/room/ ({})",
            a.listen,
            d.display()
        ),
        None => eprintln!("kc serve: the Kairos room isn't built (npm run build in ui/, or --ui)"),
    }
    kc_server::http::serve(tasks, a.listen, a.token, room).await?;
    Ok(())
}

fn room(a: &ServeArgs) -> Result<kc_server::http::Room, Box<dyn std::error::Error>> {
    let mut projects = vec![];
    for p in &a.projects {
        let (name, dir) = p
            .split_once('=')
            .ok_or_else(|| format!("--project wants NAME=FOLDER, got {p:?}"))?;
        projects.push((name.trim().to_string(), PathBuf::from(dir.trim())));
    }
    if projects.is_empty() {
        let root = root_of(&a.task.cwd)?;
        let name = root
            .file_name()
            .map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
        projects.push((name, root));
    }
    let ui_dir = a.ui.clone().or_else(|| {
        let beside = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("ui")));
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
        [beside, Some(source)]
            .into_iter()
            .flatten()
            .find(|d| d.join("index.html").is_file())
            .map(|d| d.canonicalize().unwrap_or(d))
    });
    let kairos = a.kairos.trim();
    Ok(kc_server::http::Room {
        desk: kc_server::desk::Desk {
            projects,
            kc_home: kc_config::settings::Settings::user_dir(),
        },
        kairos_url: (!kairos.is_empty() && kairos != "off").then(|| kairos.to_string()),
        ui_dir,
        models: kc_server::models::Models {
            default: a.task.model.profile.clone(),
            user_dir: kc_config::settings::Settings::user_dir().map(|d| d.join("profiles")),
        },
    })
}

/// `kc room`: serves the room (unless something already listens on `--listen`, taken to be a running
/// `kc serve`) and opens it in a window. Closing the window stops the server it started.
pub fn room_window(a: RoomArgs) -> Result<(), Box<dyn std::error::Error>> {
    let addr = a.serve.listen;
    let host = if addr.ip().is_unspecified() {
        std::net::SocketAddr::from(([127, 0, 0, 1], addr.port()))
    } else {
        addr
    };
    let mut url = format!("http://{host}/room/");
    if let Some(t) = &a.serve.token {
        url.push_str(&format!("?token={t}"));
    }
    let probe = || {
        std::net::TcpStream::connect_timeout(&host, std::time::Duration::from_millis(300)).is_ok()
    };
    let server = if probe() {
        eprintln!("kc room: using what already serves {host} (a running kc serve)");
        None
    } else {
        let serve_args = a.serve;
        let h = std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            if let Err(e) = rt.block_on(serve(serve_args)) {
                eprintln!("kc room: {e}");
                std::process::exit(1);
            }
        });
        let start = std::time::Instant::now();
        while !probe() {
            if h.is_finished() || start.elapsed() > std::time::Duration::from_secs(15) {
                return Err(format!("kc serve didn't come up on {host}").into());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Some(h)
    };
    if a.browser || !kc_room::HAS_WINDOW {
        kc_room::open_in_browser(&url)?;
        eprintln!("kc room: {url}");
        if let Some(h) = server {
            eprintln!("kc room: serving until Ctrl+C");
            let _ = h.join();
        }
        return Ok(());
    }
    kc_room::open(kc_room::Window {
        url,
        title: "Kairos".into(),
        data_dir: kc_config::settings::Settings::user_dir().map(|d| d.join("room-webview")),
    })?;
    // The window is closed; the server thread (if ours) goes with the process.
    Ok(())
}

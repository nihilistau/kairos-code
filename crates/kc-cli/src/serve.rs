//! `kc mcp` and `kc serve`: Kairos Code as a service that others hand tasks to.

use crate::common::{McpArgs, ModelArgs};
use crate::run::{PermArgs, build_agent, root_of};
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
    #[arg(long, default_value_t = 60)]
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
    let (p, mut agent) = build_agent(&root, &model, policy, max_turns, None, RunLog::none(), None)?;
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
    kc_server::http::serve(tasks, a.listen, a.token).await?;
    Ok(())
}

//! Tasks: an agent run started by someone else (Kairos, Claude, a script), followed through its events.
//!
//! A task is one prompt to one agent in a project folder. It runs in the background; the caller reads its
//! events (long-polling or streamed), answers its questions (permission prompts and the agent's own
//! `ask_user` questions) and can cancel it. Tasks run one at a time by default, since local ones share the
//! GPU. Each task's events are also appended to `<dir>/<id>.jsonl`.

use kc_core::agent::{Agent, Answer, Approval, AsyncTool, Event, StopReason, ToolFuture};
use kc_providers::{StreamEvent, ToolDef};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

/// What the caller asks for.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TaskSpec {
    pub prompt: String,
    /// Project folder (default: the server's).
    pub cwd: Option<PathBuf>,
    /// Model profile (default: the server's).
    pub profile: Option<String>,
    /// Model requests allowed.
    pub max_turns: Option<u32>,
}

/// What the factory hands back for a spec.
pub struct Built {
    pub agent: Agent,
    pub profile: String,
    pub root: PathBuf,
}

/// Makes the agent for a task (profile, permissions, MCP tools, session): supplied by the binary.
pub type Factory = Arc<dyn Fn(&TaskSpec) -> Result<Built, String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    /// Waiting for an answer to a question.
    Waiting,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    pub fn finished(self) -> bool {
        matches!(self, Status::Done | Status::Failed | Status::Cancelled)
    }
}

enum Pending {
    Permission {
        reply: oneshot::Sender<Answer>,
        suggestion: Option<String>,
    },
    Question(oneshot::Sender<String>),
}

struct State {
    status: Status,
    profile: String,
    root: PathBuf,
    stop: Option<StopReason>,
    result: Option<String>,
    error: Option<String>,
    turns: u32,
    prompt_tokens: u64,
    cached_tokens: u64,
    completion_tokens: u64,
    tool_calls: u32,
    cost: f64,
    /// Open questions: id -> (event data shown to the caller, how to answer).
    questions: BTreeMap<u64, (Value, Pending)>,
    started: Option<Instant>,
    ended: Option<Instant>,
}

pub struct Task {
    pub id: String,
    pub prompt: String,
    created: u64,
    state: Mutex<State>,
    events: Mutex<Vec<Value>>,
    seq: watch::Sender<u64>,
    next_question: AtomicU64,
    cancel: CancellationToken,
    log: Option<PathBuf>,
    /// Messages for the running agent; it reads them before its next request.
    steer: Arc<Mutex<Vec<String>>>,
}

impl Task {
    fn push(&self, kind: &str, data: Value) {
        let mut events = self.events.lock().expect("events lock");
        let seq = events.len() as u64 + 1;
        let mut e = json!({"seq": seq, "time": now_ms(), "type": kind});
        if let (Some(o), Value::Object(d)) = (e.as_object_mut(), data) {
            o.extend(d);
        }
        if let Some(p) = &self.log {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
            {
                let _ = writeln!(f, "{e}");
            }
        }
        events.push(e);
        drop(events);
        self.seq.send_replace(seq);
    }

    fn set_status(&self, s: Status) {
        let mut st = self.state.lock().expect("state lock");
        if !st.status.finished() {
            st.status = s;
        }
    }

    /// Registers a question and returns its id.
    fn ask(&self, data: Value, pending: Pending) -> u64 {
        let id = self.next_question.fetch_add(1, Ordering::Relaxed);
        let mut shown = data;
        shown["question_id"] = json!(id);
        self.state
            .lock()
            .expect("state lock")
            .questions
            .insert(id, (shown.clone(), pending));
        self.set_status(Status::Waiting);
        self.push("question", shown);
        id
    }

    /// Status, numbers, open questions and (when finished) the result.
    pub fn info(&self) -> Value {
        let st = self.state.lock().expect("state lock");
        let elapsed = match (st.started, st.ended) {
            (Some(s), Some(e)) => e.duration_since(s).as_secs_f64(),
            (Some(s), None) => s.elapsed().as_secs_f64(),
            _ => 0.0,
        };
        json!({
            "id": self.id,
            "status": st.status,
            "prompt": kc_tools::clip(&self.prompt, 300),
            "cwd": st.root.display().to_string(),
            "profile": st.profile,
            "created": self.created,
            "elapsed_s": (elapsed * 10.0).round() / 10.0,
            "turns": st.turns,
            "tokens": {"prompt": st.prompt_tokens, "cached": st.cached_tokens, "completion": st.completion_tokens},
            "tool_calls": st.tool_calls,
            "cost": st.cost,
            "stop": st.stop,
            "result": st.result,
            "error": st.error,
            "questions": st.questions.values().map(|(v, _)| v.clone()).collect::<Vec<_>>(),
            "events": self.events.lock().expect("events lock").len(),
        })
    }

    /// Events after `since`; if there are none and the task is still going, waits up to `wait` for some.
    pub async fn events(&self, since: u64, limit: usize, wait: Duration) -> Value {
        let mut rx = self.seq.subscribe();
        if *rx.borrow() <= since && !self.status().finished() {
            let _ = tokio::time::timeout(wait, rx.wait_for(|s| *s > since)).await;
        }
        let events = self.events.lock().expect("events lock");
        let out: Vec<Value> = events
            .iter()
            .skip(since as usize)
            .take(limit.max(1))
            .cloned()
            .collect();
        let next = since + out.len() as u64;
        json!({
            "events": out,
            "next": next,
            "more": (next as usize) < events.len(),
            "status": self.status(),
        })
    }

    pub fn status(&self) -> Status {
        self.state.lock().expect("state lock").status
    }

    /// The newest event number; changes wake `changed()` waiters.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.seq.subscribe()
    }

    /// Answers an open question. For a permission: "allow", "always" or "deny" (with an optional note); for
    /// an `ask_user` question: the text.
    pub fn answer(&self, question: u64, answer: &str, note: Option<String>) -> Result<(), String> {
        let word = answer.trim().to_ascii_lowercase();
        let pending = {
            let mut st = self.state.lock().expect("state lock");
            let (_, p) = st
                .questions
                .get(&question)
                .ok_or_else(|| format!("no open question {question}"))?;
            if matches!(p, Pending::Permission { .. })
                && !["allow", "yes", "y", "once", "always", "deny", "no", "n"]
                    .contains(&word.as_str())
            {
                return Err(format!(
                    "answer a permission question with allow, always or deny (got {answer:?})"
                ));
            }
            let (_, p) = st.questions.remove(&question).expect("checked above");
            if st.questions.is_empty() && st.status == Status::Waiting {
                st.status = Status::Running;
            }
            p
        };
        let sent = match pending {
            Pending::Permission { reply, suggestion } => {
                let a = match word.as_str() {
                    "always" => match suggestion {
                        Some(rule) => Answer::Always(rule),
                        None => Answer::Once,
                    },
                    "deny" | "no" | "n" => Answer::Deny(note.clone()),
                    _ => Answer::Once,
                };
                reply.send(a).is_ok()
            }
            Pending::Question(reply) => reply.send(answer.to_owned()).is_ok(),
        };
        self.push(
            "answered",
            json!({"question_id": question, "answer": answer, "note": note}),
        );
        if sent {
            Ok(())
        } else {
            Err("the task no longer waits for that answer".into())
        }
    }

    /// Says something more to an agent that is still working; it reads it before its next step.
    pub fn tell(&self, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("nothing to say".into());
        }
        if self.status().finished() {
            return Err("the task has finished; start a new one".into());
        }
        self.steer.lock().expect("steer lock").push(text.to_owned());
        self.push("user", json!({"text": text}));
        Ok(())
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

/// All tasks this server has started.
pub struct Tasks {
    factory: Factory,
    tasks: Mutex<HashMap<String, Arc<Task>>>,
    order: Mutex<Vec<String>>,
    slots: Arc<Semaphore>,
    dir: Option<PathBuf>,
}

impl Tasks {
    /// `parallel`: how many tasks run at once (the rest queue). `dir`: where event logs go.
    pub fn new(factory: Factory, parallel: usize, dir: Option<PathBuf>) -> Arc<Self> {
        if let Some(d) = &dir {
            let _ = std::fs::create_dir_all(d);
        }
        Arc::new(Self {
            factory,
            tasks: Mutex::default(),
            order: Mutex::default(),
            slots: Arc::new(Semaphore::new(parallel.max(1))),
            dir,
        })
    }

    pub fn get(&self, id: &str) -> Result<Arc<Task>, String> {
        let tasks = self.tasks.lock().expect("tasks lock");
        if let Some(t) = tasks.get(id) {
            return Ok(t.clone());
        }
        // An id prefix is enough when it's unique.
        let mut hits = tasks.values().filter(|t| t.id.starts_with(id));
        match (hits.next(), hits.next()) {
            (Some(t), None) if !id.is_empty() => Ok(t.clone()),
            _ => Err(format!("no task {id:?}")),
        }
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Value> {
        let order = self.order.lock().expect("order lock").clone();
        order
            .iter()
            .rev()
            .filter_map(|id| self.get(id).ok())
            .map(|t| t.info())
            .collect()
    }

    /// Builds the agent and starts it in the background.
    pub async fn start(self: &Arc<Self>, spec: TaskSpec) -> Result<Arc<Task>, String> {
        if spec.prompt.trim().is_empty() {
            return Err("the prompt is empty".into());
        }
        let factory = self.factory.clone();
        let s2 = spec.clone();
        let built = tokio::task::spawn_blocking(move || factory(&s2))
            .await
            .map_err(|e| e.to_string())??;
        let id = new_id();
        let task = Arc::new(Task {
            id: id.clone(),
            prompt: spec.prompt.trim().to_owned(),
            created: now_ms(),
            state: Mutex::new(State {
                status: Status::Queued,
                profile: built.profile.clone(),
                root: built.root.clone(),
                stop: None,
                result: None,
                error: None,
                turns: 0,
                prompt_tokens: 0,
                cached_tokens: 0,
                completion_tokens: 0,
                tool_calls: 0,
                cost: 0.0,
                questions: BTreeMap::new(),
                started: None,
                ended: None,
            }),
            events: Mutex::default(),
            seq: watch::channel(0).0,
            next_question: AtomicU64::new(1),
            cancel: CancellationToken::new(),
            log: self.dir.as_ref().map(|d| d.join(format!("{id}.jsonl"))),
            steer: built.agent.steering(),
        });
        task.push(
            "created",
            json!({"prompt": task.prompt, "profile": built.profile, "cwd": built.root.display().to_string()}),
        );
        self.tasks
            .lock()
            .expect("tasks lock")
            .insert(id.clone(), task.clone());
        self.order.lock().expect("order lock").push(id);
        tokio::spawn(run(task.clone(), built.agent, self.slots.clone()));
        Ok(task)
    }
}

async fn run(task: Arc<Task>, mut agent: Agent, slots: Arc<Semaphore>) {
    let permit = tokio::select! {
        p = slots.acquire_owned() => p.ok(),
        () = task.cancel.cancelled() => None,
    };
    if permit.is_none() {
        finish(&task, Status::Cancelled, None, None, None);
        return;
    }
    {
        let mut st = task.state.lock().expect("state lock");
        st.started = Some(Instant::now());
    }
    task.set_status(Status::Running);
    task.push("started", json!({}));

    // Permission prompts become questions for the caller.
    let (atx, mut arx) = mpsc::unbounded_channel::<Approval>();
    agent.set_approver(atx);
    let t2 = task.clone();
    let approvals = tokio::spawn(async move {
        while let Some(a) = arx.recv().await {
            t2.ask(
                json!({"kind": "permission", "tool": a.tool, "summary": a.summary, "reason": a.reason,
                       "suggestion": a.suggestion,
                       "text": format!("Allow {}? ({})", a.summary, a.reason)}),
                Pending::Permission {
                    reply: a.reply,
                    suggestion: a.suggestion,
                },
            );
        }
    });
    agent.add_async_tool(Arc::new(AskUser { task: task.clone() }));

    let t3 = task.clone();
    let mut on = move |e: Event| on_event(&t3, e);
    let res = agent.run(&task.prompt, &mut on, &task.cancel).await;
    drop(agent);
    approvals.abort();
    drop(permit);
    match res {
        Ok(stop) => {
            let status = if stop == StopReason::Cancelled {
                Status::Cancelled
            } else {
                Status::Done
            };
            let result = task
                .events
                .lock()
                .expect("events lock")
                .iter()
                .rev()
                .find(|e| e["type"] == "text")
                .and_then(|e| e["text"].as_str().map(str::to_owned));
            finish(&task, status, Some(stop), result, None);
        }
        Err(e) => finish(&task, Status::Failed, None, None, Some(e.to_string())),
    }
}

fn finish(
    task: &Task,
    status: Status,
    stop: Option<StopReason>,
    result: Option<String>,
    error: Option<String>,
) {
    {
        let mut st = task.state.lock().expect("state lock");
        st.status = status;
        st.stop = stop;
        st.result.clone_from(&result);
        st.error.clone_from(&error);
        st.ended = Some(Instant::now());
        // Nobody will answer these now.
        st.questions.clear();
    }
    task.push(
        "finished",
        json!({"status": status, "stop": stop, "result": result, "error": error}),
    );
}

fn on_event(task: &Task, e: Event) {
    match e {
        Event::TurnEnd { turn, completion } => {
            {
                let mut st = task.state.lock().expect("state lock");
                st.turns = turn;
                st.prompt_tokens += completion.usage.prompt_tokens;
                st.cached_tokens += completion.usage.cached_tokens;
                st.completion_tokens += completion.usage.completion_tokens;
                st.cost += completion.usage.cost.unwrap_or(0.0);
            }
            let text = completion.message.content.trim();
            if !text.is_empty() {
                task.push("text", json!({"turn": turn, "text": text}));
            }
            task.push(
                "turn",
                json!({"turn": turn, "prompt_tokens": completion.usage.prompt_tokens,
                       "cached_tokens": completion.usage.cached_tokens,
                       "completion_tokens": completion.usage.completion_tokens}),
            );
        }
        Event::ToolStart { name, summary, .. } => {
            task.state.lock().expect("state lock").tool_calls += 1;
            task.push("tool", json!({"name": name, "summary": summary}));
        }
        Event::ToolEnd { name, ok, preview } => task.push(
            "tool_end",
            json!({"name": name, "ok": ok, "preview": kc_tools::clip(&preview, 400)}),
        ),
        Event::Refused {
            name,
            summary,
            reason,
        } => {
            task.push(
                "refused",
                json!({"name": name, "summary": summary, "reason": reason}),
            );
        }
        Event::Warning(m) => task.push("warning", json!({"message": m})),
        Event::Info(m) => task.push("info", json!({"message": m})),
        Event::Steered(m) => task.push("steered", json!({"message": m})),
        Event::Compacted { before, after, .. } => {
            task.push("compacted", json!({"before": before, "after": after}));
        }
        Event::Model(StreamEvent::ReasoningCapped) => {
            task.push("info", json!({"message": "reasoning budget reached"}));
        }
        Event::Compacting | Event::Model(_) => {}
    }
}

/// Lets the agent ask whoever started the task.
struct AskUser {
    task: Arc<Task>,
}

impl AsyncTool for AskUser {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "ask_user".into(),
            description: "Ask the person who gave you this task a question and wait for the answer. Only for \
                          what you can't reasonably decide yourself; otherwise make a choice and say so."
                .into(),
            parameters: json!({"type": "object", "properties": {
                "question": {"type": "string"}
            }, "required": ["question"]}),
        }
    }

    fn call(&self, args: Value, cancel: CancellationToken) -> ToolFuture {
        let task = self.task.clone();
        Box::pin(async move {
            let q = args["question"].as_str().unwrap_or("").trim().to_owned();
            if q.is_empty() {
                return Err("question is empty".into());
            }
            let (tx, rx) = oneshot::channel();
            task.ask(
                json!({"kind": "question", "text": q}),
                Pending::Question(tx),
            );
            tokio::select! {
                a = rx => a.map(|a| format!("The user answered: {a}")).map_err(|_| "no answer".to_owned()),
                () = cancel.cancelled() => Err("cancelled".into()),
            }
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Short, sortable: time in base 36 plus a counter.
fn new_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("t{}{}", base36(now_ms() / 1000), base36(n))
}

fn base36(mut n: u64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut s = Vec::new();
    while n > 0 {
        s.push(D[(n % 36) as usize]);
        n /= 36;
    }
    s.reverse();
    String::from_utf8(s).expect("ascii")
}

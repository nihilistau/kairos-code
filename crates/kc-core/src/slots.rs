//! Sharing one llama-server slot between agents.
//!
//! The local server has a single fast slot, so agents on it take turns: one request at a time, in the order
//! they ask. When the slot changes hands, the KV cache of the agent that had it is saved to a file
//! (llama-server's slot save, needs `--slot-save-path`) and the incoming agent's saved cache, if any, is
//! restored, so neither has to re-prefill its history. If the server can't save slots, parking turns
//! itself off and agents simply re-prefill.

use kc_providers::Backend;
use kc_providers::openai::SlotAction;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard};

#[derive(Debug, Default)]
struct State {
    /// Whose KV is in the slot now.
    owner: Option<String>,
    /// Agents whose KV is saved to a file.
    parked: HashSet<String>,
    /// Agents that have finished: their KV is never needed again, so it isn't saved.
    retired: HashSet<String>,
    parking: bool,
    /// Why parking turned itself off, until an agent has been told (once per manager).
    notice: Option<String>,
    stats: SwapStats,
}

/// What swapping cost, summed.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SwapStats {
    pub handovers: u32,
    pub saves: u32,
    /// Handovers from a finished agent, whose KV was dropped instead of saved.
    pub skipped: u32,
    pub restores: u32,
    pub save_ms: f64,
    pub restore_ms: f64,
    pub failures: u32,
}

pub struct SlotManager {
    /// The server's root URL.
    pub server: String,
    /// Prefix for slot files, so concurrent runs don't collide.
    tag: String,
    state: Arc<Mutex<State>>,
}

/// Held for the length of one request.
pub struct SlotGuard {
    _g: OwnedMutexGuard<State>,
    /// The agent's KV wasn't in the slot and couldn't be restored: its next request re-prefills, so a
    /// low cache hit is expected.
    pub cold: bool,
    /// Parking just turned itself off, and why: worth a warning, since every handover from now on
    /// re-prefills the incoming agent's whole history.
    pub notice: Option<String>,
}

impl SlotManager {
    pub fn new(server: String, tag: &str, parking: bool) -> Self {
        Self {
            server,
            tag: tag
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect(),
            state: Arc::new(Mutex::new(State {
                parking,
                ..State::default()
            })),
        }
    }

    fn file(&self, who: &str) -> String {
        let who: String = who
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        format!("kc-{}-{who}.bin", self.tag)
    }

    /// Waits for the slot and makes it `who`'s: parks the current owner's KV and restores `who`'s.
    pub async fn acquire(&self, who: &str, backend: &Backend) -> SlotGuard {
        let mut g = self.state.clone().lock_owned().await;
        if g.owner.as_deref() == Some(who) {
            return SlotGuard {
                _g: g,
                cold: false,
                notice: None,
            };
        }
        g.stats.handovers += 1;
        if let Some(prev) = g.owner.clone()
            && g.parking
            && g.retired.contains(&prev)
        {
            g.stats.skipped += 1;
        } else if let Some(prev) = g.owner.clone()
            && g.parking
        {
            match backend
                .slot_action(0, SlotAction::Save, &self.file(&prev))
                .await
            {
                Ok(ms) => {
                    g.stats.saves += 1;
                    g.stats.save_ms += ms;
                    g.parked.insert(prev);
                }
                Err(e) => {
                    // Most likely no --slot-save-path, or its folder doesn't exist: stop trying, and say so.
                    g.stats.failures += 1;
                    g.parking = false;
                    g.notice = Some(format!(
                        "slot parking is off: saving {prev}'s KV on {} failed ({e}); agents sharing the slot \
                         will re-prefill their history at every handover. Check the server's --slot-save-path \
                         and that its folder exists.",
                        self.server
                    ));
                }
            }
        }
        let mut cold = true;
        if g.parking && g.parked.contains(who) {
            match backend
                .slot_action(0, SlotAction::Restore, &self.file(who))
                .await
            {
                Ok(ms) => {
                    g.stats.restores += 1;
                    g.stats.restore_ms += ms;
                    cold = false;
                }
                Err(_) => g.stats.failures += 1,
            }
        }
        g.owner = Some(who.to_owned());
        let notice = g.notice.take();
        SlotGuard {
            _g: g,
            cold,
            notice,
        }
    }

    /// `who` has finished: its KV won't be restored, so the next handover drops it instead of saving it.
    pub async fn retire(&self, who: &str) {
        let mut g = self.state.lock().await;
        g.parked.remove(who);
        g.retired.insert(who.to_owned());
    }

    pub async fn stats(&self) -> SwapStats {
        self.state.lock().await.stats.clone()
    }

    pub async fn parking(&self) -> bool {
        self.state.lock().await.parking
    }
}

/// One manager per server, shared by every agent that talks to it.
#[derive(Default)]
pub struct SlotRegistry {
    managers: std::sync::Mutex<Vec<Arc<SlotManager>>>,
    pub tag: String,
    /// Try slot save/restore (off when the server is known to lack `--slot-save-path`).
    pub parking: bool,
}

impl SlotRegistry {
    pub fn new(tag: &str, parking: bool) -> Self {
        Self {
            managers: Default::default(),
            tag: tag.to_owned(),
            parking,
        }
    }

    /// The manager for `backend`'s server, or None if the backend has no slots to share.
    pub fn for_backend(&self, backend: &Backend) -> Option<Arc<SlotManager>> {
        let server = backend.slot_server()?;
        let mut m = self.managers.lock().expect("slot registry lock");
        if let Some(found) = m.iter().find(|s| s.server == server) {
            return Some(found.clone());
        }
        let s = Arc::new(SlotManager::new(server, &self.tag, self.parking));
        m.push(s.clone());
        Some(s)
    }

    pub fn all(&self) -> Vec<Arc<SlotManager>> {
        self.managers.lock().expect("slot registry lock").clone()
    }
}

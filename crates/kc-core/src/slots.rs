//! Sharing one llama-server slot between agents.
//!
//! The local server has a single fast slot, so agents on it take turns: one request at a time, in the order
//! they ask. When the slot changes hands, the KV cache of the agent that had it is saved to a file
//! (llama-server's slot save, needs `--slot-save-path`) and the incoming agent's saved cache, if any, is
//! restored, so neither has to re-prefill its history. If the server can't save slots, parking turns
//! itself off and agents simply re-prefill.
//!
//! A server started with `--parallel N` has N slots: up to N agents' requests run at once, each on its
//! own slot (`id_slot`), and an agent goes back to the slot that still holds its KV when it is free.

use kc_providers::Backend;
use kc_providers::openai::SlotAction;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct State {
    /// Whose KV is in each slot now.
    owner: Vec<Option<String>>,
    /// Slots with a request (or a handover) in flight.
    busy: Vec<bool>,
    /// When each slot was last handed out, for picking the least recently used one.
    used: Vec<u64>,
    clock: u64,
    /// Agents whose KV is saved to a file.
    parked: HashSet<String>,
    /// Agents whose KV is being saved right now: they wait for the file before they can be restored.
    saving: HashSet<String>,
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
    freed: Arc<Notify>,
}

/// Held for the length of one request.
pub struct SlotGuard {
    state: Arc<Mutex<State>>,
    freed: Arc<Notify>,
    /// Which of the server's slots the request runs on; `None` when the server has only one, so requests
    /// stay as they were.
    pub slot: Option<u32>,
    index: usize,
    /// The agent's KV wasn't in the slot and couldn't be restored: its next request re-prefills, so a
    /// low cache hit is expected.
    pub cold: bool,
    /// Parking just turned itself off, and why: worth a warning, since every handover from now on
    /// re-prefills the incoming agent's whole history.
    pub notice: Option<String>,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.state.lock() {
            g.busy[self.index] = false;
        }
        self.freed.notify_waiters();
    }
}

impl SlotManager {
    pub fn new(server: String, tag: &str, parking: bool) -> Self {
        Self::with_slots(server, tag, parking, 1)
    }

    /// A manager for a server running `slots` slots (llama-server `--parallel`).
    pub fn with_slots(server: String, tag: &str, parking: bool, slots: u32) -> Self {
        let n = slots.max(1) as usize;
        Self {
            server,
            tag: tag
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect(),
            state: Arc::new(Mutex::new(State {
                owner: vec![None; n],
                busy: vec![false; n],
                used: vec![0; n],
                parking,
                ..State::default()
            })),
            freed: Arc::new(Notify::new()),
        }
    }

    pub fn slots(&self) -> usize {
        self.state.lock().expect("slot state lock").owner.len()
    }

    fn file(&self, who: &str) -> String {
        let who: String = who
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        format!("kc-{}-{who}.bin", self.tag)
    }

    /// Picks a slot for `who` and marks it busy, or None if `who` has to wait. The agent's own slot if its
    /// KV is still in one; else an empty slot, then one whose owner has finished, then the least recently
    /// used. Returns the slot and the owner to park, if any.
    fn pick(g: &mut State, who: &str) -> Option<(usize, Option<String>)> {
        if g.saving.contains(who) {
            return None;
        }
        let n = g.owner.len();
        let k = if let Some(k) = (0..n).find(|&k| g.owner[k].as_deref() == Some(who)) {
            if g.busy[k] {
                return None;
            }
            k
        } else {
            let free = (0..n).filter(|&k| !g.busy[k]);
            free.min_by_key(|&k| {
                let rank = match &g.owner[k] {
                    None => 0,
                    Some(o) if g.retired.contains(o) => 1,
                    Some(_) => 2,
                };
                (rank, g.used[k])
            })?
        };
        g.busy[k] = true;
        g.clock += 1;
        g.used[k] = g.clock;
        let prev = g.owner[k].clone().filter(|o| o != who);
        Some((k, prev))
    }

    /// Waits for a slot and makes it `who`'s: parks the KV it holds and restores `who`'s.
    pub async fn acquire(&self, who: &str, backend: &Backend) -> SlotGuard {
        let (k, prev, same) = loop {
            let waiter = self.freed.notified();
            tokio::pin!(waiter);
            waiter.as_mut().enable();
            {
                let mut g = self.state.lock().expect("slot state lock");
                if let Some((k, prev)) = Self::pick(&mut g, who) {
                    let same = g.owner[k].as_deref() == Some(who);
                    if !same {
                        g.stats.handovers += 1;
                        g.owner[k] = Some(who.to_owned());
                        if let Some(p) = &prev
                            && g.parking
                            && !g.retired.contains(p)
                        {
                            g.saving.insert(p.clone());
                        }
                    }
                    break (k, prev, same);
                }
            }
            waiter.await;
        };
        let slot = (self.slots() > 1).then_some(k as u32);
        let mut guard = SlotGuard {
            state: self.state.clone(),
            freed: self.freed.clone(),
            slot,
            index: k,
            cold: false,
            notice: None,
        };
        if same {
            return guard;
        }
        let (parking, retired) = {
            let g = self.state.lock().expect("slot state lock");
            let retired = prev.as_ref().is_some_and(|p| g.retired.contains(p));
            (g.parking, retired)
        };
        if let Some(p) = &prev
            && parking
        {
            if retired {
                self.state.lock().expect("slot state lock").stats.skipped += 1;
            } else {
                let r = backend
                    .slot_action(k as u32, SlotAction::Save, &self.file(p))
                    .await;
                let mut g = self.state.lock().expect("slot state lock");
                g.saving.remove(p);
                match r {
                    Ok(ms) => {
                        g.stats.saves += 1;
                        g.stats.save_ms += ms;
                        g.parked.insert(p.clone());
                    }
                    Err(e) => {
                        // Most likely no --slot-save-path, or its folder doesn't exist: stop trying, and say so.
                        g.stats.failures += 1;
                        g.parking = false;
                        g.notice = Some(format!(
                            "slot parking is off: saving {p}'s KV on {} failed ({e}); agents sharing the slot \
                             will re-prefill their history at every handover. Check the server's --slot-save-path \
                             and that its folder exists.",
                            self.server
                        ));
                    }
                }
                drop(g);
                // Someone may be waiting for this file.
                self.freed.notify_waiters();
            }
        }
        let restore = {
            let g = self.state.lock().expect("slot state lock");
            g.parking && g.parked.contains(who)
        };
        guard.cold = true;
        if restore {
            let r = backend
                .slot_action(k as u32, SlotAction::Restore, &self.file(who))
                .await;
            let mut g = self.state.lock().expect("slot state lock");
            match r {
                Ok(ms) => {
                    g.stats.restores += 1;
                    g.stats.restore_ms += ms;
                    guard.cold = false;
                }
                Err(_) => g.stats.failures += 1,
            }
        }
        guard.notice = self.state.lock().expect("slot state lock").notice.take();
        guard
    }

    /// `who` has finished: its KV won't be restored, so the next handover drops it instead of saving it.
    pub async fn retire(&self, who: &str) {
        let mut g = self.state.lock().expect("slot state lock");
        g.parked.remove(who);
        g.retired.insert(who.to_owned());
    }

    pub async fn stats(&self) -> SwapStats {
        self.state.lock().expect("slot state lock").stats.clone()
    }

    pub async fn parking(&self) -> bool {
        self.state.lock().expect("slot state lock").parking
    }
}

/// One manager per server, shared by every agent that talks to it.
#[derive(Default)]
pub struct SlotRegistry {
    managers: std::sync::Mutex<Vec<Arc<SlotManager>>>,
    pub tag: String,
    /// Try slot save/restore (off when the server is known to lack `--slot-save-path`).
    pub parking: bool,
    /// Slots each local server runs (the profile's `slots`).
    pub slots: u32,
}

impl SlotRegistry {
    pub fn new(tag: &str, parking: bool) -> Self {
        Self {
            managers: Default::default(),
            tag: tag.to_owned(),
            parking,
            slots: 1,
        }
    }

    /// The servers run `n` slots each.
    pub fn with_slots(mut self, n: u32) -> Self {
        self.slots = n.max(1);
        self
    }

    /// The manager for `backend`'s server, or None if the backend has no slots to share.
    pub fn for_backend(&self, backend: &Backend) -> Option<Arc<SlotManager>> {
        let server = backend.slot_server()?;
        let mut m = self.managers.lock().expect("slot registry lock");
        if let Some(found) = m.iter().find(|s| s.server == server) {
            return Some(found.clone());
        }
        let s = Arc::new(SlotManager::with_slots(
            server,
            &self.tag,
            self.parking,
            self.slots,
        ));
        m.push(s.clone());
        Some(s)
    }

    pub fn all(&self) -> Vec<Arc<SlotManager>> {
        self.managers.lock().expect("slot registry lock").clone()
    }
}

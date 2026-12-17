//! The connection to the phone's accessibility service, which sends the screen's elements.
//! Adapted from iphone-cli (https://github.com/HyunSeob/iphone-cli), MIT License,
//! Copyright (c) 2026 HyunSeob; the licence is in docs/licenses/iphone-cli.txt.
//!
//! One DTX connection to `…axAuditDaemon.remoteAXService`. What the phone does (iOS 27.0.1,
//! as iphone-cli measured it):
//! - `clientNeedsAccessibility:` (true) asks for a dump of the whole screen. The answer comes
//!   in two passes: the first about 1.1 s after the request on a still screen (up to several
//!   seconds while something animates), the second about 0.5 s later.
//! - The 1.1 s is a quiet period that every new request restarts, so: one request, then wait.
//! - Some apps make the phone send dumps unasked (Calculator on every key). Those lag behind
//!   what triggered them, so a dump that comes sooner than an answer can is not taken as one.
//!
//! iDevBench runs this on the phone's services thread: the reader is a local task there.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{anyhow, Result};
use idevice::{
    dvt::{message::AuxValue, remote_server::RemoteServerClient},
    rsd::RsdHandshake,
    tcp::handle::AdapterHandle,
};
use tokio::sync::{mpsc, watch};

use super::{
    archive::Ka,
    dump::{Answer, Dump, DumpKind, ObjKey, Payload},
    request,
};

pub const SERVICE: &str = "com.apple.accessibility.axAuditDaemon.remoteAXService";
/// The phone never answers a request sooner than this (about 1.1 s typical).
pub const ANSWER_AT_LEAST: Duration = Duration::from_millis(700);
/// The longest one reading may take.
pub const READ_TIMEOUT: Duration = Duration::from_secs(14);
/// How long to wait for the second pass (identifiers, hints) after the first.
pub const SECOND_PASS_WAIT: Duration = Duration::from_millis(2500);
const SUBSCRIBE: &str = "clientNeedsAccessibility:";
const PUSH: &str = "processDataFromRemoteDevice:";
const ASK: &str = "processDataFromHost:";

#[derive(Default)]
struct AxState {
    /// Number of first-pass dumps received so far.
    seq: u64,
    initial: Option<Arc<Dump>>,
    /// When the latest first-pass dump arrived.
    initial_at: Option<Instant>,
    /// When the last request went out, and whether its answer is still due.
    asked_at: Option<Instant>,
    answer_due: bool,
    /// The first pass accepted as the answer to the last request.
    reply: Option<(Instant, u64, Arc<Dump>)>,
    /// When the phone last sent a first-pass dump nobody asked for.
    unasked_at: Option<Instant>,
    /// Payloads the parser gave up on.
    unparsed: u64,
    /// `seq` of the reading that `full` belongs to.
    full_seq: u64,
    /// First pass merged with the second pass (identifiers, hints).
    full: Option<Arc<Dump>>,
    /// Dumps that arrived without any element (seen during animations, and from a locked phone).
    empty: u64,
    closed: bool,
    /// Answers to `ask`, newest last, until the asker takes them.
    answers: VecDeque<(Instant, Answer)>,
    /// The newest first-pass and second-pass dumps as the phone sent them (for bug reports and
    /// test recordings).
    raw: (Option<Arc<Vec<u8>>>, Option<Arc<Vec<u8>>>),
}

enum Cmd {
    Subscribe,
    Ask(Vec<u8>),
}

pub struct AxSub {
    cmd: mpsc::UnboundedSender<Cmd>,
    state: Arc<Mutex<AxState>>,
    changed: watch::Receiver<u64>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for AxSub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl AxSub {
    /// Connects and asks for a first reading. Must run inside a `LocalSet`.
    pub async fn open(adapter: &mut AdapterHandle, rsd: &RsdHandshake) -> Result<Self> {
        let port = rsd.services.get(SERVICE).ok_or_else(|| anyhow!("this iPhone has no screen-reading service ({SERVICE})"))?.port;
        let stream = adapter.connect(port).await?;
        let mut dtx = RemoteServerClient::new(stream);
        subscribe(&mut dtx).await?;
        let opened = Instant::now();
        let state = Arc::new(Mutex::new(AxState { asked_at: Some(opened), answer_due: true, ..Default::default() }));
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (changed_tx, changed_rx) = watch::channel(0u64);
        let task_state = state.clone();
        let task = tokio::task::spawn_local(async move {
            let mut ticks = 0u64;
            loop {
                tokio::select! {
                    cmd = cmd_rx.recv() => match cmd {
                        Some(Cmd::Subscribe) => {
                            if subscribe(&mut dtx).await.is_err() {
                                break;
                            }
                        }
                        Some(Cmd::Ask(bytes)) => {
                            if dtx.call_method(0, Some(ASK), Some(vec![AuxValue::Array(bytes)]), false).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    },
                    msg = dtx.read_message(0) => {
                        let Ok(msg) = msg else { break };
                        let is_push = matches!(&msg.data, Some(plist::Value::String(s)) if s == PUSH);
                        if !is_push {
                            continue;
                        }
                        let Some(AuxValue::Array(bytes)) = msg.aux.and_then(|a| a.values.into_iter().next()) else {
                            continue;
                        };
                        let arrived = Instant::now();
                        // Off the runtime's thread: a payload that takes long to unfold must not
                        // stall the tunnel.
                        let raw = Arc::new(bytes);
                        let parse = raw.clone();
                        let parsed = tokio::task::spawn_blocking(move || Payload::parse(&parse)).await;
                        let dump = match parsed {
                            Ok(Ok(Payload::Dump(dump))) => {
                                let mut s = task_state.lock().unwrap();
                                match dump.kind {
                                    DumpKind::Initial => s.raw.0 = Some(raw),
                                    DumpKind::Additional => s.raw.1 = Some(raw),
                                    DumpKind::Other(_) => {}
                                }
                                drop(s);
                                dump
                            }
                            Ok(Ok(Payload::Notification(_))) => continue,
                            Ok(Ok(Payload::Answer(a))) => {
                                let mut s = task_state.lock().unwrap();
                                s.answers.push_back((arrived, a));
                                while s.answers.len() > 32 {
                                    s.answers.pop_front();
                                }
                                drop(s);
                                ticks += 1;
                                let _ = changed_tx.send(ticks);
                                continue;
                            }
                            Ok(Err(e)) => {
                                tracing::warn!("accessibility payload not understood: {e:#}");
                                task_state.lock().unwrap().unparsed += 1;
                                ticks += 1;
                                let _ = changed_tx.send(ticks);
                                continue;
                            }
                            Err(_) => {
                                task_state.lock().unwrap().unparsed += 1;
                                continue;
                            }
                        };
                        if accept(&task_state, dump, arrived) {
                            ticks += 1;
                            let _ = changed_tx.send(ticks);
                        }
                    }
                }
            }
            task_state.lock().unwrap().closed = true;
            ticks += 1;
            let _ = changed_tx.send(ticks);
        });
        Ok(Self { cmd: cmd_tx, state, changed: changed_rx, task })
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }

    /// Asks for a new reading, or joins the one whose answer is still due. Returns when it was
    /// asked for.
    pub fn request(&self) -> Result<Instant> {
        let mut s = self.state.lock().unwrap();
        if s.closed {
            return Err(anyhow!("the screen-reading connection closed"));
        }
        if let Some(at) = s.asked_at.filter(|_| s.answer_due) {
            return Ok(at);
        }
        self.cmd.send(Cmd::Subscribe).map_err(|_| anyhow!("the screen-reading connection closed"))?;
        let now = Instant::now();
        s.reply = None;
        s.asked_at = Some(now);
        s.answer_due = true;
        Ok(now)
    }

    /// Forgets the answer to the last request, so a reading after an input is a new one.
    pub fn invalidate(&self) {
        self.state.lock().unwrap().reply = None;
    }

    /// Waits for a first-pass dump that arrived at or after `earliest`.
    pub async fn wait_arrived(&mut self, earliest: Instant, timeout: Duration) -> Option<(u64, Arc<Dump>)> {
        let deadline = Instant::now().checked_add(timeout)?;
        loop {
            {
                let s = self.state.lock().unwrap();
                if let Some((at, seq, dump)) = &s.reply {
                    if *at >= earliest {
                        return Some((*seq, dump.clone()));
                    }
                }
                if s.closed || !s.answer_due {
                    return None;
                }
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            match tokio::time::timeout(left, self.changed.changed()).await {
                Ok(Ok(())) => {}
                _ => return None,
            }
        }
    }

    /// Asks for one attribute of one element. The phone answers in tens of milliseconds and,
    /// unlike a dump, does not wait for the screen to be still. `Some(Ka::Null)`: the element
    /// has no such attribute (or is gone); `None`: no answer within `timeout`.
    pub async fn ask(&mut self, key: ObjKey, attribute: i64, timeout: Duration) -> Option<Ka> {
        let asked = Instant::now();
        self.cmd.send(Cmd::Ask(request::attribute(key, attribute))).ok()?;
        let deadline = asked + timeout;
        loop {
            {
                let mut s = self.state.lock().unwrap();
                let hit = s.answers.iter().position(|(at, a)| *at >= asked && a.attribute == attribute && a.key == Some(key));
                if let Some(i) = hit {
                    return s.answers.remove(i).map(|(_, a)| a.value);
                }
                if s.closed {
                    return None;
                }
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            match tokio::time::timeout(left, self.changed.changed()).await {
                Ok(Ok(())) => {}
                _ => return None,
            }
        }
    }

    /// The newest first-pass and second-pass dumps as the phone sent them.
    pub fn raw(&self) -> (Option<Arc<Vec<u8>>>, Option<Arc<Vec<u8>>>) {
        self.state.lock().unwrap().raw.clone()
    }

    pub fn seq(&self) -> u64 {
        self.state.lock().unwrap().seq
    }

    /// Empty dumps and payloads not understood so far.
    pub fn counts(&self) -> (u64, u64) {
        let s = self.state.lock().unwrap();
        (s.empty, s.unparsed)
    }

    /// The latest first-pass dump with its sequence number and age.
    pub fn latest(&self) -> Option<(u64, Arc<Dump>, Duration)> {
        let s = self.state.lock().unwrap();
        Some((s.seq, s.initial.clone()?, s.initial_at?.elapsed()))
    }

    /// True when the phone sent a dump nobody asked for at or after `since` (the screen moved).
    pub fn unasked_since(&self, since: Instant) -> bool {
        self.state.lock().unwrap().unasked_at.is_some_and(|t| t >= since)
    }

    /// Waits for the second pass of reading `seq`.
    pub async fn wait_full(&mut self, seq: u64, timeout: Duration) -> Option<Arc<Dump>> {
        let deadline = Instant::now() + timeout;
        loop {
            {
                let s = self.state.lock().unwrap();
                if s.full_seq == seq {
                    if let Some(d) = s.full.clone() {
                        return Some(d);
                    }
                }
                // A newer reading replaced this one; its second pass will not come.
                if s.seq > seq || s.closed {
                    return None;
                }
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            match tokio::time::timeout(left, self.changed.changed()).await {
                Ok(Ok(())) => {}
                _ => return None,
            }
        }
    }
}

async fn subscribe(dtx: &mut RemoteServerClient<Box<dyn idevice::ReadWrite>>) -> Result<()> {
    dtx.call_method(0, Some(SUBSCRIBE), Some(vec![AuxValue::archived_value(true)]), false)
        .await
        .map_err(|e| anyhow!("{SUBSCRIBE} failed: {e:?}"))
}

/// Stores a dump; true when a waiter should wake up.
fn accept(state: &Arc<Mutex<AxState>>, dump: Dump, arrived: Instant) -> bool {
    if dump.elements.is_empty() || dump.applications.is_empty() {
        if !matches!(dump.kind, DumpKind::Initial) {
            return false;
        }
        let mut s = state.lock().unwrap();
        if s.answer_due && s.asked_at.is_some_and(|asked| arrived >= asked + ANSWER_AT_LEAST) {
            s.empty += 1;
            s.answer_due = false;
            return true;
        }
        return false;
    }
    match dump.kind {
        DumpKind::Initial => {
            let mut s = state.lock().unwrap();
            s.seq += 1;
            let dump = Arc::new(dump);
            s.initial = Some(dump.clone());
            s.initial_at = Some(arrived);
            // A dump that comes while none is due, or sooner than an answer can, was sent unasked.
            if s.answer_due && s.asked_at.is_some_and(|at| arrived >= at + ANSWER_AT_LEAST) {
                s.reply = Some((arrived, s.seq, dump));
                s.answer_due = false;
            } else {
                s.unasked_at = Some(arrived);
            }
            true
        }
        DumpKind::Additional => {
            let (seq, initial) = {
                let s = state.lock().unwrap();
                match s.initial.clone() {
                    Some(i) => (s.seq, i),
                    None => return false,
                }
            };
            // The second pass belongs to the newest first pass only if it describes the same elements.
            if !initial.same_elements(&dump) {
                return false;
            }
            let mut merged = (*initial).clone();
            merged.absorb(&dump);
            let mut s = state.lock().unwrap();
            if s.seq != seq {
                return false;
            }
            s.full = Some(Arc::new(merged));
            s.full_seq = seq;
            true
        }
        DumpKind::Other(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(kind: DumpKind, empty: bool) -> Dump {
        let key = ObjKey { pid: 1, object_id: 1 };
        let keys: Vec<_> = (!empty).then_some(key).into_iter().collect();
        Dump { kind, applications: keys.clone(), elements: keys.iter().map(|k| (*k, Default::default())).collect(), order: keys }
    }

    fn state(asked: Instant) -> Arc<Mutex<AxState>> {
        Arc::new(Mutex::new(AxState { asked_at: Some(asked), answer_due: true, ..Default::default() }))
    }

    #[test]
    fn a_dump_sooner_than_an_answer_can_come_is_not_the_answer() {
        let asked = Instant::now();
        let s = state(asked);
        assert!(accept(&s, dump(DumpKind::Initial, false), asked + Duration::from_millis(100)));
        assert!(s.lock().unwrap().reply.is_none() && s.lock().unwrap().unasked_at.is_some());
        assert!(accept(&s, dump(DumpKind::Initial, false), asked + Duration::from_millis(1100)));
        let g = s.lock().unwrap();
        assert_eq!((g.reply.as_ref().map(|r| r.1), g.answer_due, g.seq), (Some(2), false, 2));
    }

    #[test]
    fn the_second_pass_joins_its_first_pass_and_empty_answers_count() {
        let asked = Instant::now();
        let s = state(asked);
        assert!(!accept(&s, dump(DumpKind::Additional, false), asked + Duration::from_secs(1)), "no first pass yet");
        assert!(accept(&s, dump(DumpKind::Initial, false), asked + Duration::from_secs(1)));
        assert!(accept(&s, dump(DumpKind::Additional, false), asked + Duration::from_millis(1500)));
        assert_eq!(s.lock().unwrap().full_seq, 1);
        let s = state(asked);
        assert!(accept(&s, dump(DumpKind::Initial, true), asked + Duration::from_secs(1)));
        let g = s.lock().unwrap();
        assert_eq!((g.empty, g.answer_due, g.seq), (1, false, 0));
    }
}

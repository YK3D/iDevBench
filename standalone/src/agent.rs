//! What AI agents and other programs do with the iPhone: an activity log the app shows live,
//! Pause, and the person's own input going first.
//!
//! Agents reach the app through MCP (`/mcp`, one log entry per tool call) or through the HTTP API
//! directly (one entry per request to a route a tool uses). The app's own window marks its requests
//! with `x-idevbench-client: app` (its screen WebSocket with `?client=app`); those are the person's
//! and are neither logged nor held back. The mark is a label, not a lock: any program on this PC
//! can already do what the app does.

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// Entries kept (in memory only).
pub const KEEP: usize = 500;
/// How long the person's last touch or key in the Mirroring view holds agents' touches back.
pub const USER_GRACE: Duration = Duration::from_secs(2);
/// Header the app's own window sends (value `app`).
pub const CLIENT_HEADER: &str = "x-idevbench-client";
/// Header on the requests the MCP layer makes for a tool (value `mcp`): logged once, as the tool.
pub const VIA_HEADER: &str = "x-idevbench-via";

pub const PAUSED: &str = "The person paused the agent in iDevBench. Wait until they resume it; don't retry on your own.";
pub const USER_ACTIVE: &str =
    "The person at the computer is using the iPhone right now, so nothing was sent. Wait a few seconds, read the screen again, then continue.";

/// One thing an agent or another program did, or a note from the app.
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Entry {
    pub id: u64,
    /// Milliseconds since 1970.
    pub at: u64,
    /// `agent` (MCP), `api` (another program) or `app` (a note: paused, reconnected…).
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub caption: String,
    /// The arguments, with typed text, clipboard contents and images left out.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub args: Value,
    /// `done`, `not_sent`, `unknown`, `ok` (a read or a setting that worked), `error` or `note`.
    pub outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    /// `{"screen": bool, "app": bool}` when the answer says what changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<Value>,
    /// Where touches went, as fractions of the phone's own (upright) screen: one point for a tap,
    /// two for a swipe.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[f64; 2]>,
}

#[derive(Default)]
struct User {
    last: Option<Instant>,
    down: bool,
}

pub struct Agent {
    paused: AtomicBool,
    next: AtomicU64,
    journal: Mutex<VecDeque<Entry>>,
    tx: broadcast::Sender<Arc<String>>,
    user: Mutex<User>,
}

impl Default for Agent {
    fn default() -> Self {
        Self { paused: AtomicBool::new(false), next: AtomicU64::new(1), journal: Mutex::default(), tx: broadcast::channel(256).0, user: Mutex::default() }
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Agent {
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// Pauses or resumes agents; a change is noted in the log.
    pub fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::SeqCst) != paused {
            self.note(if paused { "Paused by you: agents can't read or touch the iPhone." } else { "Resumed by you." });
            self.send(json!({"type": "state", "paused": paused}));
        }
    }

    pub fn state(&self) -> Value {
        json!({"paused": self.paused()})
    }

    fn send(&self, v: Value) {
        let _ = self.tx.send(Arc::new(v.to_string()));
    }

    /// Adds an entry (numbered and timed here) and tells the app's window.
    pub fn record(&self, mut e: Entry) {
        e.id = self.next.fetch_add(1, Ordering::SeqCst);
        e.at = now_ms();
        {
            let mut j = self.journal.lock().unwrap();
            j.push_back(e.clone());
            while j.len() > KEEP {
                j.pop_front();
            }
        }
        self.send(json!({"type": "entry", "entry": e}));
    }

    /// A note from the app itself (paused, mirroring lost or back).
    pub fn note(&self, text: impl Into<String>) {
        self.record(Entry { source: "app", caption: text.into(), outcome: "note", ..Default::default() });
    }

    /// The newest `limit` entries, oldest first.
    pub fn entries(&self, limit: usize) -> Vec<Entry> {
        let j = self.journal.lock().unwrap();
        j.iter().skip(j.len().saturating_sub(limit)).cloned().collect()
    }

    pub fn clear(&self) {
        self.journal.lock().unwrap().clear();
        self.send(json!({"type": "cleared"}));
    }

    /// Live updates, and the state and newest entries to start from.
    pub fn subscribe(&self) -> (broadcast::Receiver<Arc<String>>, Value) {
        let rx = self.tx.subscribe();
        (rx, json!({"type": "hello", "paused": self.paused(), "entries": self.entries(100)}))
    }

    /// The person touched or typed in the Mirroring view: `down` is Some for a finger going down
    /// (true) or up (false), None for a tap, key or button.
    pub fn user_input(&self, down: Option<bool>) {
        let mut u = self.user.lock().unwrap();
        u.last = Some(Instant::now());
        if let Some(d) = down {
            u.down = d;
        }
    }

    /// Tests: the person stopped using the screen long ago.
    #[cfg(test)]
    pub fn forget_user(&self) {
        *self.user.lock().unwrap() = User::default();
    }

    /// Whether the person is using the iPhone's screen right now.
    pub fn user_active(&self) -> bool {
        let u = self.user.lock().unwrap();
        u.down || u.last.is_some_and(|t| t.elapsed() < USER_GRACE)
    }
}

// ---------------------------------------------------------------- what goes into an entry

/// The arguments as logged: text that was typed or put on the clipboard becomes its length, and
/// images are left out.
pub fn redact(args: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    for (k, v) in args {
        let v = match (k.as_str(), v) {
            ("text", Value::String(s)) => {
                let n = s.chars().count();
                Value::String(format!("‹{n} character{}›", if n == 1 { "" } else { "s" }))
            }
            ("image" | "data" | "png" | "jpeg", Value::String(_)) => Value::String("‹image›".into()),
            _ => v.clone(),
        };
        out.insert(k.clone(), v);
    }
    if out.is_empty() { Value::Null } else { Value::Object(out) }
}

/// A value as a caption shows it: text in quotes (cut at 60 characters), a selector by what it
/// names, numbers as they are.
fn shown(v: &Value) -> Option<String> {
    const MAX: usize = 60;
    let quote = |s: &str| {
        if s.starts_with('‹') {
            return s.to_string(); // already a placeholder for left-out text
        }
        let cut: String = s.chars().take(MAX).collect();
        format!("“{cut}{}”", if s.chars().count() > MAX { "…" } else { "" })
    };
    match v {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(quote(s)),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Object(o) => {
            let named = ["label", "label_contains", "label_regex", "value", "value_contains", "id", "identifier", "id_contains", "role"]
                .iter()
                .find_map(|k| o.get(*k).and_then(Value::as_str));
            Some(quote(&named.map(String::from).unwrap_or_else(|| Value::Object(o.clone()).to_string())))
        }
        Value::Array(a) => Some(format!("{} items", a.len())),
    }
}

/// Fills a caption template from the (redacted) arguments. `{key}` is the value; `{key|text}`
/// falls back to `text` when it is missing; `[…]` is left out when a value inside it is missing.
/// Without a template, the tool's name.
pub fn caption(template: Option<&str>, tool: &str, args: &Value) -> String {
    let Some(t) = template else { return tool.replace('_', " ") };
    // The text with its values filled in, and whether any value was missing (left out).
    let fill = |part: &str| -> (String, bool) {
        let (mut out, mut missing) = (String::new(), false);
        let mut rest = part;
        while let Some(a) = rest.find('{') {
            let Some(b) = rest[a..].find('}').map(|b| a + b) else { break };
            out.push_str(&rest[..a]);
            let inner = &rest[a + 1..b];
            let (key, default) = match inner.split_once('|') {
                Some((k, d)) => (k, Some(d)),
                None => (inner, None),
            };
            match shown(&args[key]).or(default.map(String::from)) {
                Some(v) => out.push_str(&v),
                None => missing = true,
            }
            rest = &rest[b + 1..];
        }
        out.push_str(rest);
        (out, missing)
    };
    let mut out = String::new();
    let mut rest = t;
    while let Some(a) = rest.find('[') {
        let Some(b) = rest[a..].find(']').map(|b| a + b) else { break };
        out.push_str(&fill(&rest[..a]).0);
        if let (text, false) = fill(&rest[a + 1..b]) {
            out.push_str(&text);
        }
        rest = &rest[b + 1..];
    }
    out.push_str(&fill(rest).0);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What an answer says about an action: its outcome, and the code of one that didn't work.
pub fn outcome_of(ok: bool, answer: &Value) -> (&'static str, Option<String>) {
    let code = answer["code"].as_str().map(String::from);
    let outcome = match answer["outcome"].as_str() {
        Some("done") => "done",
        Some("not_sent") => "not_sent",
        Some("unknown") => "unknown",
        Some("pending") => "unknown",
        _ if ok => "ok",
        _ => "error",
    };
    (outcome, code)
}

/// Where touches went: from the answer (the element tapped) or the arguments (a tap or swipe at a
/// point). Fractions of the phone's own screen.
pub fn points(args: &Value, answer: &Value) -> Vec<[f64; 2]> {
    let at = |v: &Value, x: &str, y: &str| Some([v[x].as_f64()?, v[y].as_f64()?]);
    if let Some(p) = at(&answer["element"], "x", "y").or_else(|| at(&answer["field"], "x", "y")) {
        return vec![p];
    }
    if let (Some(a), Some(b)) = (at(args, "x1", "y1"), at(args, "x2", "y2")) {
        return vec![a, b];
    }
    at(args, "x", "y").into_iter().collect()
}

/// An MCP tool call as a log entry. `answer` is the tool's JSON result, or for an error
/// `{"detail": …}` with what else the error said.
pub fn tool_entry(tool: &Value, args: &Map<String, Value>, ok: bool, answer: &Value, took: Duration) -> Entry {
    let name = tool["name"].as_str().unwrap_or("tool");
    let logged = redact(args);
    let (outcome, code) = outcome_of(ok, answer);
    let changed = match (answer.get("screen_changed"), answer.get("app_changed")) {
        (Some(s), Some(a)) if !s.is_null() => Some(json!({"screen": s, "app": a})),
        _ => None,
    };
    Entry {
        source: "agent",
        tool: Some(name.to_string()),
        caption: caption(tool["caption"].as_str(), name, &logged),
        points: if outcome == "done" { points(&logged, answer) } else { vec![] },
        args: logged,
        outcome,
        code,
        detail: (!ok).then(|| answer["detail"].as_str().unwrap_or("").chars().take(300).collect()),
        ms: Some(took.as_millis() as u64),
        changed,
        ..Default::default()
    }
}

/// An MCP error text (`detail`, then optionally a line of JSON with more) as a value.
pub fn error_answer(text: &str) -> Value {
    if let Some((detail, more)) = text.split_once('\n') {
        if let Ok(Value::Object(mut m)) = serde_json::from_str::<Value>(more) {
            m.insert("detail".into(), Value::String(detail.to_string()));
            return Value::Object(m);
        }
    }
    json!({"detail": text})
}

// ---------------------------------------------------------------- which requests are an agent's

/// How a request to the local API is treated when it doesn't come from the app's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Not something a tool does (or always allowed: status, the guide, this log).
    Free,
    /// A tool's request: refused while paused.
    Tool,
    /// A touch, typing or opening an app: also held back while the person uses the screen.
    Touch,
}

const TOUCH: [&str; 6] = ["/api/screen/input", "/api/ui/tap", "/api/ui/type", "/api/ui/scroll", "/api/apps/launch", "/api/apps/terminate"];

/// Whether `path` fits a tool's path, where `{name}` stands for one segment and a query is ignored.
fn path_fits(template: &str, path: &str) -> bool {
    let template = template.split('?').next().unwrap_or("");
    let (a, b): (Vec<_>, Vec<_>) = (template.split('/').collect(), path.split('/').collect());
    a.len() == b.len() && a.iter().zip(&b).all(|(t, p)| (t.starts_with('{') && t.ends_with('}') && !p.is_empty()) || t == p)
}

/// The steps (method, path, fixed body) of the tools in `spec` that aren't always allowed.
fn steps(spec: &Value) -> impl Iterator<Item = (&Value, &str, &str, &Value)> {
    let always = move |t: &Value| spec["toolsets"][t["toolset"].as_str().unwrap_or("")]["always"].as_bool().unwrap_or(false);
    spec["tools"].as_array().into_iter().flatten().filter(move |t| !always(t)).flat_map(|t| {
        t["call"].as_array().into_iter().flatten().filter_map(move |s| Some((t, s[0].as_str()?, s.get(1)?.as_str()?, s.get(2).unwrap_or(&Value::Null))))
    })
}

pub fn gate(spec: &Value, method: &str, path: &str) -> Gate {
    if !steps(spec).any(|(_, m, p, _)| m == method && path_fits(p, path)) {
        return Gate::Free;
    }
    if method == "POST" && TOUCH.contains(&path) { Gate::Touch } else { Gate::Tool }
}

/// The tool a request is the (first) step of, for its caption. Tools that share a route are told
/// apart by the fixed `t` of their body (`/api/screen/input`).
pub fn tool_for<'a>(spec: &'a Value, method: &str, path: &str, body: &Value) -> Option<&'a Value> {
    spec["tools"].as_array()?.iter().find(|t| {
        let Some(s) = t["call"].get(0) else { return false };
        let fixed_t = s.get(2).and_then(|b| b.get("t"));
        s[0] == method && s[1].as_str().is_some_and(|p| path_fits(p, path)) && fixed_t.is_none_or(|ft| body.get("t") == Some(ft))
    })
}

/// A request from another program (not MCP, not the app) as a log entry.
pub fn api_entry(spec: &Value, method: &str, path: &str, args: &Value, status: u16, answer: &Value, took: Duration) -> Entry {
    let tool = tool_for(spec, method, path, args);
    let logged = match args {
        Value::Object(m) => redact(m),
        _ => Value::Null,
    };
    let ok = (200..300).contains(&status);
    let (outcome, code) = outcome_of(ok, answer);
    let name = tool.and_then(|t| t["name"].as_str());
    Entry {
        source: "api",
        tool: name.map(String::from),
        caption: match tool {
            Some(t) => caption(t["caption"].as_str(), name.unwrap_or(""), &logged),
            None => format!("{method} {path}"),
        },
        points: if outcome == "done" { points(&logged, answer) } else { vec![] },
        args: logged,
        outcome,
        code,
        detail: (!ok).then(|| answer["detail"].as_str().map(String::from).unwrap_or_else(|| format!("HTTP {status}")).chars().take(300).collect()),
        ms: Some(took.as_millis() as u64),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Value {
        serde_json::from_str(include_str!("../../ui/mcp-tools.json")).unwrap()
    }

    #[test]
    fn captions_name_what_was_done_without_typed_text() {
        let args = |v: Value| redact(v.as_object().unwrap());
        assert_eq!(caption(Some("Tap {selector}"), "ui_tap", &args(json!({"selector": "General"}))), "Tap “General”");
        assert_eq!(caption(Some("Tap {selector}"), "ui_tap", &args(json!({"selector": {"label_contains": "Wi", "role": "button"}}))), "Tap “Wi”");
        assert_eq!(
            caption(Some("Type {text}[ into {selector}]"), "ui_type", &args(json!({"text": "secret 🔑"}))),
            "Type ‹8 characters›",
            "typed text is left out; a missing selector drops its part"
        );
        assert_eq!(caption(Some("Type {text}[ into {selector}]"), "ui_type", &args(json!({"text": "a", "selector": "Search"}))), "Type ‹1 character› into “Search”");
        assert_eq!(caption(Some("Drive {name|a route}"), "location_drive_route", &Value::Null), "Drive a route");
        assert_eq!(caption(Some("Set the location to {lat}, {lon}"), "location_set", &json!({"lat": 48.8584, "lon": 2.2945})), "Set the location to 48.8584, 2.2945");
        assert_eq!(caption(Some("Open {app}"), "apps_launch", &Value::Null), "Open", "a missing value is dropped, not shown as a placeholder");
        assert_eq!(caption(None, "screen_tap", &Value::Null), "screen tap");
        let long = "x".repeat(80);
        assert_eq!(caption(Some("Look for {selector}"), "ui_find", &json!({"selector": long})), format!("Look for “{}…”", "x".repeat(60)));
        assert_eq!(redact(json!({"image": "iVBOR…", "text": "hi"}).as_object().unwrap()), json!({"image": "‹image›", "text": "‹2 characters›"}));
    }

    #[test]
    fn every_tool_has_a_caption() {
        let s = spec();
        for t in s["tools"].as_array().unwrap() {
            let c = t["caption"].as_str().unwrap_or_else(|| panic!("{} has no caption", t["name"]));
            assert!(!caption(Some(c), "", &Value::Null).is_empty(), "{}", t["name"]);
        }
    }

    #[test]
    fn requests_map_to_tools_and_gates() {
        let s = spec();
        assert_eq!(gate(&s, "POST", "/api/ui/tap"), Gate::Touch);
        assert_eq!(gate(&s, "POST", "/api/screen/input"), Gate::Touch);
        assert_eq!(gate(&s, "GET", "/api/ui/tree"), Gate::Tool, "reads are an agent's too: refused while paused");
        assert_eq!(gate(&s, "POST", "/api/player/play"), Gate::Tool, "a path template");
        assert_eq!(gate(&s, "GET", "/api/clipboard"), Gate::Tool, "the tool's query is ignored");
        assert_eq!(gate(&s, "GET", "/api/status"), Gate::Free, "always allowed");
        assert_eq!(gate(&s, "GET", "/api/agent"), Gate::Free);
        assert_eq!(gate(&s, "PUT", "/api/store"), Gate::Free, "the method counts");
        assert_eq!(gate(&s, "POST", "/api/screen/save"), Gate::Free, "not a tool's");
        let name = |m, p, b: Value| tool_for(&s, m, p, &b).map(|t| t["name"].as_str().unwrap().to_string());
        assert_eq!(name("POST", "/api/screen/input", json!({"t": "swipe"})).as_deref(), Some("screen_swipe"));
        assert_eq!(name("POST", "/api/screen/input", json!({"t": "tap"})).as_deref(), Some("screen_tap"));
        assert_eq!(name("POST", "/api/ui/tap", json!({})).as_deref(), Some("ui_tap"));
        assert_eq!(name("POST", "/api/route/build", json!({})).as_deref(), Some("location_drive_route"));
        assert_eq!(name("GET", "/api/nothing", json!({})), None);
    }

    #[test]
    fn tool_calls_become_entries() {
        let s = spec();
        let tool = s["tools"].as_array().unwrap().iter().find(|t| t["name"] == "ui_tap").unwrap();
        let args = json!({"selector": "General"});
        let answer = json!({"outcome": "done", "element": {"x": 0.5, "y": 0.4}, "screen_changed": true, "app_changed": false});
        let e = tool_entry(tool, args.as_object().unwrap(), true, &answer, Duration::from_millis(900));
        assert_eq!((e.source, e.caption.as_str(), e.outcome, e.ms, e.points.clone()), ("agent", "Tap “General”", "done", Some(900), vec![[0.5, 0.4]]));
        assert_eq!(e.changed, Some(json!({"screen": true, "app": false})));
        let err = error_answer("No element matches.\n{\"outcome\":\"not_sent\",\"code\":\"not_found\"}");
        let e = tool_entry(tool, args.as_object().unwrap(), false, &err, Duration::ZERO);
        assert_eq!((e.outcome, e.code.as_deref(), e.detail.as_deref()), ("not_sent", Some("not_found"), Some("No element matches.")));
        assert!(e.points.is_empty(), "nothing touched");
        let swipe = s["tools"].as_array().unwrap().iter().find(|t| t["name"] == "screen_swipe").unwrap();
        let a = json!({"x1": 0.5, "y1": 0.8, "x2": 0.5, "y2": 0.2});
        let e = tool_entry(swipe, a.as_object().unwrap(), true, &json!({"ok": true, "outcome": "done"}), Duration::ZERO);
        assert_eq!(e.points, vec![[0.5, 0.8], [0.5, 0.2]]);
        assert_eq!(error_answer("plain"), json!({"detail": "plain"}));
        let e = api_entry(&s, "POST", "/api/screen/input", &json!({"t": "text", "text": "hello"}), 200, &json!({"ok": true, "outcome": "done"}), Duration::ZERO);
        assert_eq!((e.source, e.tool.as_deref(), e.caption.as_str()), ("api", Some("screen_type"), "Type ‹5 characters›"));
        assert_eq!(e.args, json!({"t": "text", "text": "‹5 characters›"}));
    }

    #[tokio::test]
    async fn the_log_keeps_the_newest_and_tells_listeners() {
        let a = Agent::default();
        let (mut rx, hello) = a.subscribe();
        assert_eq!(hello["paused"], false);
        a.record(Entry { source: "api", caption: "first".into(), outcome: "ok", ..Default::default() });
        assert!(rx.recv().await.unwrap().contains("\"type\":\"entry\""));
        a.clear();
        for i in 0..(KEEP + 5) {
            a.record(Entry { source: "api", caption: format!("{i}"), outcome: "ok", ..Default::default() });
        }
        let all = a.entries(usize::MAX);
        assert_eq!((all.len(), all[0].caption.as_str(), all.last().unwrap().caption.clone()), (KEEP, "5", format!("{}", KEEP + 4)));
        assert_eq!(a.entries(2).len(), 2);
        a.set_paused(true);
        a.set_paused(true); // no change, no second note
        assert!(a.paused());
        assert_eq!(a.entries(1)[0].caption, "Paused by you: agents can't read or touch the iPhone.");
        assert_eq!(a.entries(2)[0].caption, format!("{}", KEEP + 4));
        a.clear();
        assert!(a.entries(10).is_empty());
    }

    #[test]
    fn the_person_goes_first() {
        let a = Agent::default();
        assert!(!a.user_active());
        a.user_input(Some(true));
        assert!(a.user_active());
        a.user_input(Some(false));
        assert!(a.user_active(), "just let go: still within the grace time");
        a.user.lock().unwrap().last = Some(Instant::now() - USER_GRACE);
        assert!(!a.user_active());
        a.user.lock().unwrap().down = true;
        assert!(a.user_active(), "a finger held down for long still counts");
    }
}

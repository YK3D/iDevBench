//! Local HTTP server for the UI: same JSON API as the browser version (server.py), so the
//! front end in ui/ is shared between both apps.

use crate::device::services::{Clip, Job, Services, SimPhone};
use crate::device::{DeviceManager, DriverKind, Via};
use crate::player::{Devices, Player};
use crate::profile::{self, Leg, ProfileSettings, Ramp, Timeline, Waypoint};
use crate::{feature_tests::FeatureTests, geo, gmaps_links, gpx, offline::Offline, routing, store::Store, updater::Updater};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::Mutex as AsyncMutex;

/// Set when this copy was started as a feature test (`--feature-test <pull request>`).
pub static FEATURE_TEST: OnceLock<u64> = OnceLock::new();

#[derive(RustEmbed)]
#[folder = "../ui/"]
struct Ui;

pub struct StoredTimeline {
    pub id: String,
    pub tl: Arc<Timeline>,
    pub name: String,
    pub waypoints: Vec<(f64, f64, String)>,
    pub exportable: bool,
}

pub struct AppState {
    pub devices: Devices,
    pub player: Arc<Player>,
    pub timelines: Mutex<VecDeque<StoredTimeline>>,
    pub store: Store,
    pub updater: Arc<Updater>,
    pub restart: tokio::sync::Notify,
    pub restart_requested: std::sync::atomic::AtomicBool,
    pub offline: Arc<Offline>,
    pub feature_tests: Arc<FeatureTests>,
    pub screen: Arc<crate::screen::Screen>,
    /// Screenshots, apps and the clipboard without mirroring.
    pub services: Arc<Services>,
    /// The simulator's apps and clipboard.
    pub sim_phone: SimPhone,
    /// What agents do: the activity log, Pause, the person going first.
    pub agent: Arc<crate::agent::Agent>,
}

pub type App = Arc<AppState>;

impl AppState {
    pub fn new(store: Store, updater: Updater) -> App {
        let devices: Devices = Arc::new(AsyncMutex::new(DeviceManager::default()));
        let dir = store.dir();
        let agent = Arc::new(crate::agent::Agent::default());
        let screen = Arc::new(crate::screen::Screen::default());
        let log = agent.clone();
        screen.on_note(move |t| log.note(t));
        Arc::new(Self {
            offline: Offline::new(&dir),
            feature_tests: FeatureTests::new(&dir, crate::updater::REPO, Box::new(crate::feature_tests::launch_process)),
            player: Arc::new(Player::new(devices.clone())),
            devices,
            timelines: Mutex::new(VecDeque::new()),
            store,
            updater: Arc::new(updater),
            restart: tokio::sync::Notify::new(),
            restart_requested: std::sync::atomic::AtomicBool::new(false),
            screen,
            services: Arc::default(),
            sim_phone: SimPhone::default(),
            agent,
        })
    }

    fn keep(&self, tl: Timeline, name: String, waypoints: Vec<(f64, f64, String)>, exportable: bool) -> (String, Arc<Timeline>) {
        let id: String = (0..12).map(|_| format!("{:x}", rand::random::<u8>() % 16)).collect();
        let tl = Arc::new(tl);
        let mut q = self.timelines.lock().unwrap();
        q.push_back(StoredTimeline { id: id.clone(), tl: tl.clone(), name, waypoints, exportable });
        while q.len() > 20 {
            q.pop_front();
        }
        (id, tl)
    }

    fn get(&self, id: &str) -> Result<(Arc<Timeline>, String, Vec<(f64, f64, String)>, bool), ApiError> {
        self.timelines
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == id)
            .map(|t| (t.tl.clone(), t.name.clone(), t.waypoints.clone(), t.exportable))
            .ok_or(ApiError(404, "That route is no longer in memory. Build it again.".into(), None))
    }
}

// ---------------------------------------------------------------- errors
#[derive(Debug)]
pub struct ApiError(pub u16, pub String, pub Option<Value>);

impl ApiError {
    /// An error with more than a message (`detail` must be in `body`).
    fn with_body(status: u16, body: Value) -> Self {
        ApiError(status, body["detail"].as_str().unwrap_or_default().to_string(), Some(body))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = self.2.unwrap_or_else(|| json!({"detail": self.1}));
        (StatusCode::from_u16(self.0).unwrap_or(StatusCode::BAD_REQUEST), Json(body)).into_response()
    }
}
fn bad(e: impl Into<String>) -> ApiError {
    ApiError(400, e.into(), None)
}
fn dev(e: impl Into<String>) -> ApiError {
    ApiError(409, e.into(), None)
}
fn upstream(e: impl Into<String>) -> ApiError {
    ApiError(502, e.into(), None)
}
type R = Result<Json<Value>, ApiError>;

// ---------------------------------------------------------------- router
pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/static/{*path}", get(static_file))
        .route("/api/status", get(status))
        .route("/api/devices", get(devices))
        .route("/api/connect", post(connect))
        .route("/api/disconnect", post(disconnect))
        .route("/api/device/reveal-developer-mode", post(reveal))
        .route("/api/device/mount", post(mount))
        .route("/api/device/wifi", post(enable_wifi))
        .route("/api/mirrors", post(mirror_add))
        .route("/api/mirrors/{udid}", delete(mirror_remove))
        .route("/api/location/set", post(set_location))
        .route("/api/location/clear", post(clear_location))
        .route("/api/parse-coords", post(parse_coords))
        .route("/api/geocode", get(geocode))
        .route("/api/route/build", post(build_route))
        .route("/api/gpx/import", post(gpx_import))
        .route("/api/gpx/timeline", post(gpx_timeline))
        .route("/api/gpx/export/{tid}", get(gpx_export))
        .route("/api/player/load/{tid}", post(player_load))
        .route("/api/player/{action}", post(player_action))
        .route("/api/player-seek", post(player_seek))
        .route("/api/player-options", post(player_options))
        .route("/api/joystick", post(joystick))
        .route("/api/update", get(update_status))
        .route("/api/update/check", post(update_check))
        .route("/api/update/install", post(update_install))
        .route("/api/tunneld/start", post(tunneld))
        .route("/api/links/parse", post(parse_link))
        .route("/api/google/status", get(google_status))
        .route("/api/google/tile-session", post(google_tile_session))
        .route("/api/google/copyright", get(google_copyright))
        .route("/api/store", get(store_get).put(store_put))
        .route("/api/app/quit", post(app_quit))
        .route("/ofm/{*path}", get(ofm))
        .route("/api/offline", get(offline_status))
        .route("/api/offline/estimate", post(offline_estimate))
        .route("/api/offline/download", post(offline_download))
        .route("/api/offline/cancel", post(offline_cancel))
        .route("/api/offline/{id}", delete(offline_delete))
        .route("/api/feature-tests", get(ft_list))
        .route("/api/feature-tests/unlock", post(ft_unlock))
        .route("/api/feature-tests/lock", post(ft_lock))
        .route("/api/feature-tests/open", post(ft_open))
        .route("/api/feature-tests/progress", get(ft_progress))
        .route("/api/screen", get(screen_status))
        .route("/api/screen/start", post(screen_start))
        .route("/api/screen/stop", post(screen_stop))
        .route("/api/screen/input", post(screen_input))
        .route("/api/screen/screenshot", get(screen_screenshot))
        .route("/api/screen/ws", get(screen_ws))
        // Recordings can be long; they come from the app's own page.
        .route("/api/screen/save", post(screen_save).layer(DefaultBodyLimit::max(2 << 30)))
        .route("/api/screen/perf", get(screen_perf))
        .route("/api/doctor", get(doctor))
        .route("/api/ui/tree", get(ui_tree))
        .route("/api/ui/find", post(ui_find))
        .route("/api/ui/tap", post(ui_tap))
        .route("/api/ui/type", post(ui_type))
        .route("/api/ui/scroll", post(ui_scroll))
        .route("/api/ui/wait_for", post(ui_wait_for))
        .route("/api/apps", get(apps_list))
        .route("/api/apps/launch", post(apps_launch))
        .route("/api/apps/terminate", post(apps_terminate))
        .route("/api/clipboard", get(clipboard_get).post(clipboard_set))
        .route("/api/pick-folder", post(pick_folder))
        .route("/api/agent", get(agent_log))
        .route("/api/agent/pause", post(agent_pause))
        .route("/api/agent/clear", post(agent_clear))
        .route("/api/agent/ws", get(agent_ws))
        .route("/api/ui/capture", post(ui_capture))
        .route("/api/mcp/setup", get(mcp_setup))
        .route("/api/mcp/claude-desktop", post(mcp_claude_desktop))
        .route("/mcp", post(mcp).get(|| async { (StatusCode::METHOD_NOT_ALLOWED, "Send MCP messages with POST.") }))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(axum::middleware::from_fn_with_state(app.clone(), agent_gate))
        .layer(axum::middleware::from_fn(local_only))
        .with_state(app)
}

/// Only answer the app's own window: blocks other websites (cross-site requests) and
/// DNS-rebinding pages from using the local API.
async fn local_only(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let ok = {
        let h = req.headers();
        let get = |n: header::HeaderName| h.get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let host = get(header::HOST);
        let origin = get(header::ORIGIN);
        let host_ok = ["127.0.0.1", "localhost"]
            .iter()
            .any(|n| host == *n || host.strip_prefix(n).is_some_and(|r| r.starts_with(':')));
        host_ok && (origin.is_empty() || origin == format!("http://{host}"))
    };
    if !ok {
        return (StatusCode::FORBIDDEN, "forbidden").into_response();
    }
    next.run(req).await
}

/// Requests from agents and other programs (not the app's own window): refused while the person
/// has paused agents, touches held back while the person uses the screen, and the ones that don't
/// come through MCP (which logs each tool call itself) logged. See `agent.rs`.
async fn agent_gate(State(app): State<App>, req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    use crate::agent::{Gate, CLIENT_HEADER, VIA_HEADER};
    let header_is = |h: &axum::http::HeaderMap, name: &str, value: &str| h.get(name).is_some_and(|v| v == value);
    let (from_app, via_mcp) = (header_is(req.headers(), CLIENT_HEADER, "app"), header_is(req.headers(), VIA_HEADER, "mcp"));
    if from_app {
        return next.run(req).await;
    }
    let (method, path) = (req.method().as_str().to_string(), req.uri().path().to_string());
    let gate = crate::agent::gate(mcp_spec(), &method, &path);
    if gate == Gate::Free {
        return next.run(req).await;
    }
    let started = std::time::Instant::now();
    let refused = if app.agent.paused() {
        Some(("paused", crate::agent::PAUSED))
    } else if gate == Gate::Touch && app.agent.user_active() {
        Some(("user_active", crate::agent::USER_ACTIVE))
    } else {
        None
    };
    if via_mcp {
        return match refused {
            Some((code, msg)) => not_sent(code, msg, vec![]).into_response(),
            None => next.run(req).await,
        };
    }
    // Another program: what it asked (small JSON bodies, or the query) and what came of it.
    const LOGGED: usize = 64 << 10;
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 << 20).await else {
        return bad("The request is too large.").into_response();
    };
    let args = if bytes.len() <= LOGGED && !bytes.is_empty() {
        serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)
    } else {
        parts.uri.query().map(|q| Value::Object(url::form_urlencoded::parse(q.as_bytes()).map(|(k, v)| (k.into_owned(), Value::String(v.into_owned()))).collect())).unwrap_or(Value::Null)
    };
    let (status, res, answer) = match refused {
        Some((code, msg)) => {
            let body = json!({"detail": msg, "outcome": "not_sent", "code": code});
            (409, ApiError::with_body(409, body.clone()).into_response(), body)
        }
        None => {
            let res = next.run(axum::extract::Request::from_parts(parts, Body::from(bytes))).await;
            let json_answer = res.headers().get(header::CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
            let status = res.status().as_u16();
            if json_answer {
                let (rp, rb) = res.into_parts();
                let rbytes = axum::body::to_bytes(rb, 64 << 20).await.unwrap_or_default();
                let answer = if rbytes.len() <= LOGGED { serde_json::from_slice(&rbytes).unwrap_or(Value::Null) } else { Value::Null };
                (status, Response::from_parts(rp, Body::from(rbytes)), answer)
            } else {
                (status, res, Value::Null)
            }
        }
    };
    app.agent.record(crate::agent::api_entry(mcp_spec(), &method, &path, &args, status, &answer, started.elapsed()));
    res
}

// ---------------------------------------------------------------- agent activity
#[derive(Deserialize, Default)]
struct AgentQ {
    limit: Option<usize>,
}

/// The activity log (oldest first) and whether agents are paused.
async fn agent_log(State(app): State<App>, Query(q): Query<AgentQ>) -> R {
    let limit = q.limit.unwrap_or(30).clamp(1, crate::agent::KEEP);
    Ok(Json(json!({"paused": app.agent.paused(), "entries": app.agent.entries(limit)})))
}

#[derive(Deserialize)]
struct PauseIn {
    paused: bool,
}

/// Pauses agents (they can't read or touch the iPhone) or lets them go on.
async fn agent_pause(State(app): State<App>, Json(b): Json<PauseIn>) -> R {
    app.agent.set_paused(b.paused);
    Ok(Json(app.agent.state()))
}

async fn agent_clear(State(app): State<App>) -> R {
    app.agent.clear();
    Ok(Json(json!({"ok": true})))
}

/// The activity log live: `hello` (state and newest entries), then `entry`, `state` and `cleared`.
async fn agent_ws(State(app): State<App>, ws: axum::extract::ws::WebSocketUpgrade) -> Response {
    use axum::extract::ws::Message;
    ws.on_upgrade(move |mut socket| async move {
        let (mut rx, hello) = app.agent.subscribe();
        if socket.send(Message::Text(hello.to_string().into())).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Ok(text) => if socket.send(Message::Text(text.as_str().into())).await.is_err() { break },
                    // Fell behind: start over from the current state.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let (again, hello) = app.agent.subscribe();
                        rx = again;
                        if socket.send(Message::Text(hello.to_string().into())).await.is_err() { break }
                    }
                    Err(_) => break,
                },
                m = socket.recv() => match m {
                    Some(Ok(_)) => {}
                    _ => break,
                },
            }
        }
    })
}

// ---------------------------------------------------------------- screen mirroring
async fn screen_status(State(app): State<App>) -> R {
    Ok(Json(json!(app.screen.status())))
}

#[derive(Deserialize)]
struct ScreenStartIn {
    driver: Option<String>,
    udid: Option<String>,
    #[serde(default = "yes")]
    audio: bool,
}
fn yes() -> bool {
    true
}

async fn screen_start(State(app): State<App>, Json(b): Json<ScreenStartIn>) -> R {
    let (kind, connected) = {
        let d = app.devices.lock().await;
        (d.kind, d.info().map(|i| i.udid))
    };
    let kind = match b.driver.as_deref() {
        Some(k) => DriverKind::parse(k).ok_or(bad("unknown driver"))?,
        None => kind,
    };
    let udid = b.udid.filter(|s| !s.is_empty()).or(connected);
    let s = app.screen.start(kind == DriverKind::Mock, udid, b.audio).await.map_err(dev)?;
    Ok(Json(json!(s)))
}

async fn screen_stop(State(app): State<App>) -> R {
    app.screen.stop();
    Ok(Json(json!(app.screen.status())))
}

async fn screen_input(State(app): State<App>, Json(b): Json<Value>) -> R {
    let input = crate::screen::parse_input(&b).map_err(bad)?;
    Ok(Json(match app.screen.input(input).await.map_err(dev)? {
        Some(note) => json!({"ok": true, "outcome": "done", "note": note}),
        None => json!({"ok": true, "outcome": "done"}),
    }))
}

/// Takes the picture through the mirroring session when one runs, else through the phone's
/// developer services (no mirroring needed).
async fn screen_screenshot(State(app): State<App>) -> Result<Response, ApiError> {
    let png = if app.screen.status().state == "on" {
        app.screen.screenshot().await.map_err(dev)?
    } else {
        let (simulated, udid) = phone(&app).await;
        if simulated {
            return Err(dev("The simulator has no screen to capture."));
        }
        app.services.screenshot(udid).await.map_err(dev)?
    };
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response())
}

/// Whether requests go to the simulator, and the phone to use otherwise (the connected one, or
/// the first one found).
async fn phone(app: &App) -> (bool, Option<String>) {
    let (kind, udid) = {
        let d = app.devices.lock().await;
        (d.kind, d.info().map(|i| i.udid))
    };
    let s = app.screen.status();
    (kind == DriverKind::Mock || (s.simulated && s.state == "on"), udid)
}

// ---------------------------------------------------------------- the screen as elements

/// Reads the screen: the simulator's, or the phone's through its accessibility service (no
/// mirroring needed). Also answers which way the screen is turned, when that is known (it comes
/// from mirroring).
async fn ui_screen(app: &App, fresh: bool, full: bool, offscreen: bool) -> Result<(crate::ax::tree::Screen, Option<u16>, bool), ApiError> {
    let (simulated, udid) = phone(app).await;
    if simulated {
        return Ok((app.sim_phone.screen(), Some(0), true));
    }
    let screen = app.services.ui(udid, fresh, full, offscreen).await.map_err(dev)?;
    let s = app.screen.status();
    let rotation = (s.state == "on").then_some(s.rotation);
    Ok((screen, rotation, false))
}

fn selector_of(b: &Value, key: &str) -> Result<crate::ax::selector::Selector, ApiError> {
    let v = b.get(key).filter(|v| !v.is_null()).ok_or_else(|| bad(format!("'{key}' is missing: the element's label, or a selector such as `label~=Wi role=button`")))?;
    crate::ax::selector::Selector::from_value(v).map_err(|e| bad(format!("{e:#}")))
}

/// An action that went nowhere: nothing reached the phone.
fn not_sent(code: &str, message: impl Into<String>, candidates: Vec<Value>) -> ApiError {
    let message = message.into();
    let mut body = json!({"detail": message, "outcome": "not_sent", "code": code});
    if !candidates.is_empty() {
        body["candidates"] = json!(candidates);
    }
    ApiError::with_body(409, body)
}

#[derive(Deserialize, Default)]
struct UiTreeQ {
    all: Option<String>,
    offscreen: Option<String>,
    full: Option<String>,
}

fn flag(v: &Option<String>) -> bool {
    matches!(v.as_deref(), Some("1" | "true"))
}

/// The screen's elements: role, label, value, frame and where to touch each (`x`, `y`).
async fn ui_tree(State(app): State<App>, Query(q): Query<UiTreeQ>) -> R {
    let (mut screen, rotation, _) = ui_screen(&app, true, flag(&q.full), flag(&q.offscreen)).await?;
    if !flag(&q.all) {
        screen.retain_front_app();
    }
    Ok(Json(crate::ui::view(&screen, rotation)))
}

/// Every element a selector matches.
async fn ui_find(State(app): State<App>, Json(b): Json<Value>) -> R {
    let sel = selector_of(&b, "selector")?;
    let (screen, rotation, _) = ui_screen(&app, true, sel.needs_identifier(), false).await?;
    let found: Vec<Value> = sel.find(&screen).into_iter().take(50).map(|e| crate::ui::element_json(&screen, e, rotation)).collect();
    Ok(Json(json!({"count": found.len(), "matches": found})))
}

/// The one element a request names, or why there isn't one.
fn ui_target<'a>(screen: &'a crate::ax::tree::Screen, sel: &crate::ax::selector::Selector, rotation: Option<u16>) -> Result<(&'a crate::ax::tree::Element, (f64, f64)), ApiError> {
    let el = crate::ui::resolve(screen, sel, rotation).map_err(|n| not_sent(n.code, n.message, n.candidates))?;
    if !el.enabled {
        return Err(not_sent("disabled", format!("'{}' is disabled (greyed out), so it wasn't touched.", el.label.as_deref().unwrap_or(&el.id)), vec![crate::ui::element_json(screen, el, rotation)]));
    }
    let point = crate::ui::tap_point(screen, el, rotation).ok_or_else(|| {
        not_sent("no_point", "Can't tell where to touch this element: it is off the screen (scroll it into view with ui_scroll first), has no frame, or the iPhone is turned and mirroring is off.", vec![])
    })?;
    Ok((el, point))
}

/// Sends one input to the phone; an error after it may have gone out is `unknown`.
/// Whether touches and keys reach the iPhone now (screen mirroring on).
fn control(app: &App) -> Result<(), ApiError> {
    match app.screen.status().state {
        "on" => Ok(()),
        "reconnecting" => Err(not_sent("reconnecting", crate::screen::RECONNECTING, vec![])),
        _ => Err(not_sent("no_control", "Touches and keys need screen mirroring on (iOS 27 or newer): use screen_start first.", vec![])),
    }
}

/// `control`, checked before the screen is read for an action, so the answer says what stops
/// it rather than what the reading found. The simulator needs no mirroring.
async fn control_first(app: &App) -> Result<(), ApiError> {
    if phone(app).await.0 {
        return Ok(());
    }
    control(app)
}

async fn ui_send(app: &App, input: crate::screen::Input) -> Result<Option<String>, ApiError> {
    control(app)?;
    app.screen.input(input).await.map_err(|e| {
        ApiError::with_body(
            502,
            json!({"detail": format!("{e} The input may or may not have reached the iPhone: read the screen before trying again."), "outcome": "unknown"}),
        )
    })
}

fn frac(v: f64) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

/// What changed after an action: a fresh reading compared with the one before.
async fn ui_after(app: &App, before: &crate::ax::tree::Screen, read: bool) -> Value {
    tokio::time::sleep(std::time::Duration::from_millis(300)).await; // let the tap land and the screen start moving
    match ui_screen(app, true, false, false).await {
        Ok((mut after, rotation, _)) => {
            let front = |s: &crate::ax::tree::Screen| s.apps.first().map(|a| a.pid);
            let mut v = json!({
                "screen_changed": before.signature() != after.signature(),
                "app_changed": front(before) != front(&after),
            });
            if read {
                after.retain_front_app();
                v["screen"] = crate::ui::view(&after, rotation);
            }
            v
        }
        Err(e) => json!({"screen_changed": null, "app_changed": null, "after_error": e.1}),
    }
}

#[derive(Deserialize)]
struct UiTapIn {
    #[serde(default)]
    long_press_ms: Option<u64>,
    /// Answer the screen as it is after the tap (default true).
    #[serde(default)]
    read: Option<bool>,
}

/// Touches the element a selector names, then reports what changed. `outcome`: `done` (the tap
/// went out), `not_sent` (nothing reached the phone: no such element, several, disabled, no
/// mirroring) or `unknown` (an error while sending: look before trying again).
async fn ui_tap(State(app): State<App>, Json(b): Json<Value>) -> R {
    let sel = selector_of(&b, "selector")?;
    let opts: UiTapIn = serde_json::from_value(b.clone()).map_err(|e| bad(e.to_string()))?;
    control_first(&app).await?;
    let (screen, rotation, simulated) = ui_screen(&app, true, sel.needs_identifier(), false).await?;
    let (el, (x, y)) = ui_target(&screen, &sel, rotation)?;
    let element = crate::ui::element_json(&screen, el, rotation);
    if simulated {
        app.sim_phone.press(el);
    } else {
        let input = match opts.long_press_ms {
            Some(ms) => crate::screen::Input::LongPress { x: frac(x), y: frac(y), ms: ms.clamp(300, 5000) },
            None => crate::screen::Input::Tap { x: frac(x), y: frac(y) },
        };
        ui_send(&app, input).await?;
    }
    let mut out = json!({"outcome": "done", "element": element});
    if let Value::Object(after) = ui_after(&app, &screen, opts.read.unwrap_or(true)).await {
        out.as_object_mut().unwrap().extend(after);
    }
    Ok(Json(out))
}

/// After typing, when the field shows what it showed before (after iphone-cli's
/// `value_unchanged`, MIT).
const VALUE_UNCHANGED: &str = "The field's value didn't change, so the text may not have arrived (typing the same text over it, \
                               or an app that masks or ignores what is typed, also leaves it unchanged). Don't type it again \
                               automatically: read the screen or take a screenshot first.";

#[derive(Deserialize)]
struct UiTypeIn {
    text: String,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    submit: bool,
}

/// Types into a field: the one a selector names (touched first), else the focused one. `clear`
/// selects what is there and deletes it first; `submit` presses Return. Answers what the field
/// holds afterwards (`value`), as the app shows it: apps format, mask and correct text.
async fn ui_type(State(app): State<App>, Json(b): Json<Value>) -> R {
    let opts: UiTypeIn = serde_json::from_value(b.clone()).map_err(|e| bad(e.to_string()))?;
    if opts.text.chars().count() > 2000 {
        return Err(bad("Up to 2000 characters at a time."));
    }
    let sel = match b.get("selector").filter(|v| !v.is_null()) {
        Some(_) => Some(selector_of(&b, "selector")?),
        None => None,
    };
    control_first(&app).await?;
    let (screen, rotation, simulated) = ui_screen(&app, true, sel.as_ref().is_some_and(|s| s.needs_identifier()), false).await?;
    let field = match &sel {
        Some(sel) => {
            let (el, (x, y)) = ui_target(&screen, sel, rotation)?;
            if simulated {
                app.sim_phone.press(el);
            } else {
                ui_send(&app, crate::screen::Input::Tap { x: frac(x), y: frac(y) }).await?;
                tokio::time::sleep(std::time::Duration::from_millis(400)).await; // the keyboard comes up
            }
            Some(el.clone())
        }
        None => match screen.elements.iter().find(|e| e.focused) {
            Some(el) => Some(el.clone()),
            None if simulated => None,
            None => return Err(not_sent("no_field", "No text field is focused. Name the field with selector, or tap it first.", vec![])),
        },
    };
    let before = field.as_ref().and_then(|f| f.value.clone());
    let mut notes = Vec::new();
    if simulated {
        app.sim_phone.type_text(&opts.text);
    } else {
        use crate::screen::Input::{Key, Shortcuts};
        if opts.clear {
            ui_send(&app, Shortcuts(vec![(4, true), (42, false)])).await?; // ⌘A, Delete
        }
        if !opts.text.is_empty() {
            notes.extend(ui_send(&app, crate::screen::Input::Text(opts.text.clone())).await?);
        }
        if opts.submit {
            ui_send(&app, Key { usage: 40, down: None, command: false }).await?; // Return
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let mut out = json!({"outcome": "done"});
    if let Ok((after, rotation, _)) = ui_screen(&app, true, false, false).await {
        let now = field.as_ref().and_then(|f| after.by_id(&f.id)).or_else(|| after.elements.iter().find(|e| e.focused));
        if let Some(el) = now {
            out["value"] = json!(el.value);
            out["field"] = crate::ui::element_json(&after, el, rotation);
            if !simulated && !opts.text.is_empty() && el.value == before {
                out["value_changed"] = json!(false);
                notes.insert(0, VALUE_UNCHANGED.to_string());
            }
        }
    }
    if !notes.is_empty() {
        out["note"] = json!(notes.join(" "));
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct UiScrollIn {
    direction: String,
    #[serde(default)]
    max: Option<u32>,
}

/// Scrolls the screen (or the element `within` names) once, or until the element `until` names
/// shows up. `direction` is where the content goes: `down` shows what is below.
async fn ui_scroll(State(app): State<App>, Json(b): Json<Value>) -> R {
    let opts: UiScrollIn = serde_json::from_value(b.clone()).map_err(|e| bad(e.to_string()))?;
    let (fu, fv, tu, tv) = match opts.direction.as_str() {
        "down" => (0.5, 0.75, 0.5, 0.3),
        "up" => (0.5, 0.3, 0.5, 0.75),
        "right" => (0.8, 0.5, 0.2, 0.5),
        "left" => (0.2, 0.5, 0.8, 0.5),
        _ => return Err(bad("direction must be up, down, left or right")),
    };
    let until = match b.get("until").filter(|v| !v.is_null()) {
        Some(_) => Some(selector_of(&b, "until")?),
        None => None,
    };
    let within = match b.get("within").filter(|v| !v.is_null()) {
        Some(_) => Some(selector_of(&b, "within")?),
        None => None,
    };
    let max = opts.max.unwrap_or(if until.is_some() { 8 } else { 1 }).clamp(1, 30);
    let full = until.as_ref().is_some_and(|s| s.needs_identifier());
    control_first(&app).await?;
    let (mut screen, mut rotation, simulated) = ui_screen(&app, true, full, false).await?;
    let mut scrolls = 0;
    let mut unchanged = 0;
    loop {
        if let Some(u) = &until {
            if let Ok(el) = crate::ui::resolve(&screen, u, rotation) {
                return Ok(Json(json!({"outcome": "done", "found": true, "scrolls": scrolls, "element": crate::ui::element_json(&screen, el, rotation)})));
            }
        }
        if scrolls >= max {
            break;
        }
        if app.agent.paused() {
            if scrolls == 0 {
                return Err(not_sent("paused", crate::agent::PAUSED, vec![]));
            }
            return Ok(Json(json!({"outcome": "done", "found": false, "scrolls": scrolls, "stopped": "paused", "note": format!("Paused by the person after {scrolls} scrolls.")})));
        }
        // The area to swipe in: the container, or the app's whole screen.
        let area = match &within {
            Some(w) => crate::ui::resolve(&screen, w, rotation).map_err(|n| not_sent(n.code, n.message, n.candidates))?,
            None => screen.elements.iter().find(|e| e.role == "application").ok_or_else(|| not_sent("empty", "The screen has no elements to scroll.", vec![]))?,
        };
        let f = area.frame.ok_or_else(|| not_sent("no_point", "The area to scroll has no frame.", vec![]))?;
        let at = |u: f64, v: f64| crate::ui::point_on(&screen, area, (f.x + f.w * u, f.y + f.h * v), rotation);
        let (Some((x1, y1)), Some((x2, y2))) = (at(fu, fv), at(tu, tv)) else {
            return Err(not_sent("no_point", "Can't tell where to swipe (the iPhone is turned and mirroring is off).", vec![]));
        };
        if !simulated {
            ui_send(&app, crate::screen::Input::Swipe { x1: frac(x1), y1: frac(y1), x2: frac(x2), y2: frac(y2), ms: 300 }).await?;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await; // let it coast
        }
        scrolls += 1;
        let before = screen.signature();
        (screen, rotation, _) = ui_screen(&app, true, full, false).await?;
        if !simulated && screen.signature() == before {
            // The phone's description can lag a swipe: look once more before calling it the end.
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            (screen, rotation, _) = ui_screen(&app, true, full, false).await?;
        }
        unchanged = if screen.signature() == before { unchanged + 1 } else { 0 };
        // The end of the list: two swipes in a row that changed nothing (one may not have moved it).
        if unchanged >= 2 {
            return Ok(Json(json!({"outcome": "done", "found": until.is_none(), "scrolls": scrolls, "at_end": true})));
        }
    }
    let found = until.is_none();
    let mut out = json!({"outcome": "done", "found": found, "scrolls": scrolls});
    if unchanged > 0 {
        out["at_end"] = json!(true); // the last swipe changed nothing, even on a second look
    }
    if !found {
        out["note"] = json!(format!("Not found after {scrolls} scrolls."));
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct UiWaitIn {
    #[serde(default)]
    gone: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

/// Waits until an element appears (or, with `gone`, disappears). Each look takes about a second.
async fn ui_wait_for(State(app): State<App>, Json(b): Json<Value>) -> R {
    let sel = selector_of(&b, "selector")?;
    let opts: UiWaitIn = serde_json::from_value(b.clone()).map_err(|e| bad(e.to_string()))?;
    let limit = std::time::Duration::from_millis(opts.timeout_ms.unwrap_or(10_000).clamp(500, 30_000));
    let started = std::time::Instant::now();
    let mut last_error: Option<String> = None;
    loop {
        // A reading that fails (the phone busy, an app still loading) counts as "not yet", and one
        // reading may not outlast the time that is left (it finishes in the background).
        let left = limit.saturating_sub(started.elapsed()).max(std::time::Duration::from_secs(1));
        let read = match tokio::time::timeout(left, ui_screen(&app, true, sel.needs_identifier(), false)).await {
            Ok(read) => read,
            Err(_) => Err(dev("The screen reading didn't finish in time.")),
        };
        let met = match &read {
            Ok((screen, _, _)) => sel.find(screen).is_empty() == opts.gone,
            Err(e) => {
                last_error = Some(e.1.clone());
                false
            }
        };
        if met {
            let (screen, rotation, _) = read.as_ref().ok().unwrap();
            let found = sel.find(screen);
            let mut out = json!({"met": true, "waited_ms": started.elapsed().as_millis() as u64});
            if let Some(el) = found.first() {
                out["element"] = crate::ui::element_json(screen, el, *rotation);
            }
            return Ok(Json(out));
        }
        if app.agent.paused() {
            return Ok(Json(json!({"met": false, "waited_ms": started.elapsed().as_millis() as u64, "stopped": "paused", "note": "Paused by the person."})));
        }
        if started.elapsed() >= limit {
            let what = if opts.gone { "is still there" } else { "did not appear" };
            let mut note = format!("{} {what} within {} s.", sel.describe(), limit.as_secs_f64());
            if let Some(e) = &last_error {
                note.push_str(&format!(" The last reading of the screen failed: {e}"));
            }
            return Ok(Json(json!({"met": false, "waited_ms": started.elapsed().as_millis() as u64, "note": note})));
        }
        match &read {
            Ok((_, _, true)) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
            Ok(_) => {}
        }
    }
}

/// Setup checks for the iPhone, each with what to do when it fails.
async fn doctor(State(app): State<App>) -> R {
    let (simulated, udid) = phone(&app).await;
    let checks = if simulated {
        crate::device::doctor::simulated()
    } else {
        crate::device::doctor::run(udid.as_deref(), &app.services, app.screen.status().state == "on").await
    };
    Ok(Json(json!({"ok": crate::device::doctor::healthy(&checks), "checks": checks})))
}

#[derive(Deserialize, Default)]
struct AppsQ {
    #[serde(default)]
    all: Option<String>,
}

async fn apps_list(State(app): State<App>, Query(q): Query<AppsQ>) -> R {
    let all = matches!(q.all.as_deref(), Some("1" | "true"));
    let (simulated, udid) = phone(&app).await;
    let apps = if simulated { SimPhone::apps() } else { app.services.apps(udid, all).await.map_err(dev)? };
    Ok(Json(json!({"apps": apps})))
}

#[derive(Deserialize)]
struct LaunchIn {
    app: String,
    #[serde(default)]
    arguments: Vec<String>,
    #[serde(default)]
    environment: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    restart: bool,
}

async fn apps_launch(State(app): State<App>, Json(b): Json<LaunchIn>) -> R {
    let (simulated, udid) = phone(&app).await;
    let (bundle_id, pid) = if simulated {
        app.sim_phone.launch(&b.app).map_err(bad)?
    } else {
        let LaunchIn { app: name, arguments, environment, restart } = b;
        app.services.call(udid, |reply| Job::Launch { app: name, arguments, environment, restart, reply }).await.map_err(dev)?
    };
    Ok(Json(json!({"bundle_id": bundle_id, "pid": pid})))
}

#[derive(Deserialize)]
struct TerminateIn {
    app: String,
}

async fn apps_terminate(State(app): State<App>, Json(b): Json<TerminateIn>) -> R {
    let (simulated, udid) = phone(&app).await;
    let (bundle_id, pids) = if simulated {
        app.sim_phone.terminate(&b.app).map_err(bad)?
    } else {
        let name = b.app;
        app.services.call(udid, |reply| Job::Terminate { app: name, reply }).await.map_err(dev)?
    };
    Ok(Json(json!({"bundle_id": bundle_id, "was_running": !pids.is_empty(), "pids": pids})))
}

#[derive(Deserialize, Default)]
struct ClipQ {
    /// `1`: answer with the picture itself when the clipboard holds a PNG or JPEG.
    #[serde(default)]
    image: Option<String>,
}

/// What the phone's clipboard holds: `{"kind": "text", "text"}`, `{"kind": "image", "type",
/// "bytes", "data" (base64)}`, `{"kind": "empty"}`, `{"kind": "app_content"}` (copied in an app;
/// left unread, because reading it can stall the phone's clipboard) or `{"kind": "unknown"}`.
async fn clipboard_get(State(app): State<App>, Query(q): Query<ClipQ>) -> Result<Response, ApiError> {
    use base64::Engine;
    let (simulated, udid) = phone(&app).await;
    let clip = if simulated {
        app.sim_phone.clipboard.lock().unwrap().clone().map_or(Clip::Empty, crate::device::services::text_clip)
    } else {
        app.services.call(udid, Job::ClipboardGet).await.map_err(dev)?
    };
    let v = match clip {
        Clip::Text(text) => json!({"kind": "text", "text": text}),
        Clip::Image(kind, bytes) => {
            let mime = match kind.as_str() {
                "public.png" => Some("image/png"),
                "public.jpeg" => Some("image/jpeg"),
                _ => None,
            };
            let as_image = matches!(q.image.as_deref(), Some("1" | "true"));
            match mime {
                Some(mime) if as_image => {
                    return Ok(([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-store")], bytes).into_response());
                }
                // A TIFF can't be shown to an agent; it gets the description only.
                None if as_image => json!({"kind": "image", "type": kind, "bytes": bytes.len()}),
                _ => json!({"kind": "image", "type": kind, "bytes": bytes.len(), "data": base64::engine::general_purpose::STANDARD.encode(&bytes)}),
            }
        }
        Clip::Empty => json!({"kind": "empty"}),
        Clip::AppContent => json!({"kind": "app_content", "note": "Copied in an app (for example rich text). It is left unread: reading it from a computer can stall the iPhone's clipboard."}),
        Clip::Unknown => json!({"kind": "unknown", "note": "The iPhone's clipboard didn't answer in time. Try again."}),
    };
    Ok(Json(v).into_response())
}

#[derive(Deserialize)]
struct ClipIn {
    #[serde(default)]
    text: Option<String>,
    /// A PNG or JPEG, base64 (a `data:` URL is accepted too).
    #[serde(default)]
    image: Option<String>,
}

async fn clipboard_set(State(app): State<App>, Json(b): Json<ClipIn>) -> R {
    use base64::Engine;
    let clip = match (b.text, b.image) {
        (Some(t), None) => {
            if t.len() > 1 << 20 {
                return Err(bad("The text is too long for the clipboard (1 MB at most)."));
            }
            Clip::Text(t)
        }
        (None, Some(img)) => {
            let raw = img.split_once("base64,").map_or(img.as_str(), |(_, d)| d);
            let bytes = base64::engine::general_purpose::STANDARD.decode(raw.trim()).map_err(|_| bad("The image is not valid base64."))?;
            let kind = if bytes.starts_with(b"\x89PNG") {
                "public.png"
            } else if bytes.starts_with(&[0xFF, 0xD8]) {
                "public.jpeg"
            } else {
                return Err(bad("Send a PNG or JPEG picture."));
            };
            Clip::Image(kind.into(), bytes)
        }
        _ => return Err(bad("Send either text or image.")),
    };
    let (simulated, udid) = phone(&app).await;
    if simulated {
        match clip {
            Clip::Text(t) => *app.sim_phone.clipboard.lock().unwrap() = Some(t),
            _ => return Err(dev("The simulator's clipboard holds text only.")),
        }
    } else {
        app.services.call(udid, |reply| Job::ClipboardSet(clip, reply)).await.map_err(dev)?;
    }
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct SaveQ {
    name: String,
}

/// File names the Mirror tab saves: letters, digits, `-`, `_`, `.`; a picture or video.
fn capture_name_ok(name: &str) -> bool {
    let ext_ok = [".png", ".mp4", ".webm", ".json", ".bin"].iter().any(|e| name.ends_with(e));
    ext_ok && name.len() <= 120 && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Saves a screenshot or recording from the Mirror tab to the folder chosen in Settings
/// (the Downloads folder by default) and returns where it went.
async fn screen_save(State(app): State<App>, Query(q): Query<SaveQ>, body: axum::body::Bytes) -> R {
    let path = save_capture(&app, &q.name, &body).await?;
    Ok(Json(json!({"path": path})))
}

/// Writes a capture into the folder chosen in Settings (Downloads by default), numbering the name
/// if it is taken, and answers where it went.
async fn save_capture(app: &App, name: &str, body: &[u8]) -> Result<String, ApiError> {
    if !capture_name_ok(name) {
        return Err(bad("Unexpected file name."));
    }
    let chosen = app.store.load()["settings"]["capture_folder"].as_str().map(str::trim).unwrap_or("").to_string();
    let dir = if chosen.is_empty() {
        dirs::download_dir().or_else(dirs::home_dir).ok_or(bad("Choose a folder for screenshots and recordings in Settings."))?
    } else {
        std::path::PathBuf::from(chosen)
    };
    tokio::fs::create_dir_all(&dir).await.map_err(|e| bad(format!("Can't use the folder {}: {e}", dir.display())))?;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut path = dir.join(name);
    for n in 1.. {
        if !path.exists() {
            break;
        }
        path = dir.join(format!("{stem}-{n}.{ext}"));
    }
    tokio::fs::write(&path, body).await.map_err(|e| bad(format!("Can't save to {}: {e}", dir.display())))?;
    Ok(path.display().to_string())
}

/// Saves the phone's own data for the screen as it is now (both reading passes), for bug reports
/// and test recordings. It holds the text on the screen.
async fn ui_capture(State(app): State<App>) -> R {
    let (simulated, udid) = phone(&app).await;
    if simulated {
        return Err(dev("The simulator has no screen data to save."));
    }
    let (first, second) = app.services.ui_raw(udid).await.map_err(dev)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut paths = Vec::new();
    for (pass, data) in [("initial", first), ("additional", second)] {
        if let Some(d) = data {
            paths.push(save_capture(&app, &format!("ax-{stamp}-{pass}.bin"), &d).await?);
        }
    }
    if paths.is_empty() {
        return Err(dev("The iPhone sent no screen data. Unlock it and try again."));
    }
    Ok(Json(json!({"paths": paths})))
}

/// The phone's CPU, memory, GPU and battery figures while mirroring (the first call starts measuring).
async fn screen_perf(State(app): State<App>) -> R {
    Ok(Json(app.screen.perf().map_err(dev)?))
}

/// Shows the system's folder picker on this computer; answers `{"path": null}` when cancelled.
async fn pick_folder() -> R {
    #[cfg(windows)]
    {
        // In-process, so the dialog comes up in front of the app window.
        let picked = tokio::task::spawn_blocking(|| rfd::FileDialog::new().set_title("Folder for screenshots and recordings").pick_folder())
            .await
            .map_err(|e| bad(e.to_string()))?;
        Ok(Json(json!({"path": picked.map(|p| p.display().to_string())})))
    }
    #[cfg(not(windows))]
    {
        let mut cmd = if cfg!(target_os = "macos") {
            let mut c = std::process::Command::new("osascript");
            c.args(["-e", "POSIX path of (choose folder with prompt \"Folder for screenshots and recordings\")"]);
            c
        } else {
            let mut c = std::process::Command::new("zenity");
            c.args(["--file-selection", "--directory", "--title=Folder for screenshots and recordings"]);
            c
        };
        let out = tokio::task::spawn_blocking(move || cmd.output())
            .await
            .map_err(|e| bad(e.to_string()))?
            .map_err(|_| bad("This computer has no folder picker the app can use. Type the folder's path instead."))?;
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(Json(json!({"path": (!path.is_empty()).then_some(path)})))
    }
}

// ---------------------------------------------------------------- MCP (AI agents)
/// The tools AI agents get, shared with the browser edition: ui/mcp-tools.json. Each tool is one
/// or more calls to this API; `{key}` in a path comes from the arguments or the previous answer.
fn mcp_spec() -> &'static Value {
    static SPEC: OnceLock<Value> = OnceLock::new();
    SPEC.get_or_init(|| Ui::get("mcp-tools.json").and_then(|f| serde_json::from_slice(&f.data).ok()).unwrap_or(json!({"tools": []})))
}

/// How AI apps reach this app: the /mcp address (from the address the page used) and the program
/// to start for apps that only start programs (`--mcp`, which passes messages to this app).
fn mcp_command(host: &str) -> Value {
    let port = host.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok());
    let mut args = vec!["--mcp".to_string()];
    if let Some(p) = port.filter(|p| *p != 8766 && *p != 8765) {
        args.extend(["--port".into(), p.to_string()]); // a port the bridge wouldn't try by itself
    }
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    json!({"url": format!("http://{host}/mcp"), "command": exe, "args": args, "env": {}})
}

fn host_of(headers: &axum::http::HeaderMap) -> String {
    headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("127.0.0.1:8766").to_string()
}

async fn mcp_setup(headers: axum::http::HeaderMap) -> R {
    let mut v = mcp_command(&host_of(&headers));
    v["claude_desktop"] = json!(claude_desktop_configs().iter().any(|p| p.exists()));
    v["toolsets"] = mcp_choosable_toolsets(mcp_spec());
    Ok(Json(v))
}

/// The groups of tools a user can turn on or off in Settings › AI agents (those with tools in this edition).
fn mcp_choosable_toolsets(spec: &Value) -> Value {
    let sets = spec["toolsets"].as_object().cloned().unwrap_or_default();
    let tools = spec["tools"].as_array().cloned().unwrap_or_default();
    Value::Array(
        sets.iter()
            .filter(|(_, v)| !v["always"].as_bool().unwrap_or(false))
            .filter(|(k, _)| tools.iter().any(|t| t["toolset"] == k.as_str() && mcp_in_edition(t)))
            .map(|(k, v)| json!({"id": k, "title": v["title"]}))
            .collect(),
    )
}

/// Claude Desktop's config files: %APPDATA%\Claude (or the Microsoft Store copy's), ~/Library/Application Support/Claude, ~/.config/Claude.
fn claude_desktop_configs() -> Vec<std::path::PathBuf> {
    const FILE: &str = "claude_desktop_config.json";
    if let Ok(dir) = std::env::var("SPOOFER_CLAUDE_DESKTOP_DIR") {
        return vec![std::path::PathBuf::from(dir).join(FILE)];
    }
    #[cfg_attr(not(windows), allow(unused_mut))] // the Microsoft Store copy is Windows-only
    let mut dirs: Vec<std::path::PathBuf> = dirs::config_dir().map(|d| d.join("Claude")).into_iter().collect();
    #[cfg(windows)]
    if let Some(packages) = dirs::data_local_dir().map(|d| d.join("Packages")) {
        for e in std::fs::read_dir(packages).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with("Claude_") {
                dirs.push(e.path().join("LocalCache").join("Roaming").join("Claude"));
            }
        }
    }
    let existing: Vec<_> = dirs.iter().filter(|d| d.exists()).map(|d| d.join(FILE)).collect();
    if existing.is_empty() { dirs.into_iter().take(1).map(|d| d.join(FILE)).collect() } else { existing }
}

/// Adds this app to Claude Desktop's MCP servers (keeping everything else in its config).
async fn mcp_claude_desktop(headers: axum::http::HeaderMap) -> R {
    let cmd = mcp_command(&host_of(&headers));
    let entry = json!({"command": cmd["command"], "args": cmd["args"]});
    let mut written = Vec::new();
    for path in claude_desktop_configs() {
        let mut cfg: Value = match std::fs::read_to_string(&path) {
            Ok(t) if !t.trim().is_empty() => serde_json::from_str(&t)
                .map_err(|_| bad(format!("Claude Desktop's settings file can't be read, so it was left alone: {}", path.display())))?,
            _ => json!({}),
        };
        if !cfg.is_object() {
            return Err(bad(format!("Claude Desktop's settings file has an unexpected shape, so it was left alone: {}", path.display())));
        }
        if !cfg["mcpServers"].is_object() {
            cfg["mcpServers"] = json!({});
        }
        cfg["mcpServers"]["idevbench"] = entry.clone();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| bad(e.to_string()))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&cfg).unwrap_or_default()).map_err(|e| bad(e.to_string()))?;
        std::fs::rename(&tmp, &path).map_err(|e| bad(e.to_string()))?;
        written.push(path.display().to_string());
    }
    Ok(Json(json!({"paths": written})))
}

/// MCP protocol versions this server speaks, newest first.
const MCP_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Which edition a tool in ui/mcp-tools.json runs in: no `editions` list means both.
fn mcp_in_edition(tool: &Value) -> bool {
    tool["editions"].as_array().is_none_or(|e| e.iter().any(|x| x == "standalone"))
}

/// The tool groups an agent gets: `?toolsets=a,b` on the /mcp address, else *Settings › AI agents*,
/// else all of them. Groups marked `always` (the guide, status, wait) are always included.
fn mcp_toolsets(app: &App, query: Option<&str>) -> Option<Vec<String>> {
    let chosen: Vec<String> = match query {
        Some(q) => q.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        None => app.store.load()["settings"]["mcp_toolsets"].as_array()?.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
    };
    (!chosen.is_empty()).then_some(chosen)
}

fn mcp_listed(spec: &Value, toolsets: Option<&[String]>) -> Vec<Value> {
    let always = |set: &str| spec["toolsets"][set]["always"].as_bool().unwrap_or(false);
    spec["tools"].as_array().into_iter().flatten()
        .filter(|t| mcp_in_edition(t))
        .filter(|t| {
            let set = t["toolset"].as_str().unwrap_or("");
            toolsets.is_none_or(|c| always(set) || c.iter().any(|s| s == set))
        })
        .map(|t| json!({"name": t["name"], "description": t["description"], "inputSchema": t["inputSchema"]}))
        .collect()
}

/// A tool by its name, or by the name it had before the tools were grouped (kept for one release).
fn mcp_find<'a>(spec: &'a Value, name: &str) -> Option<&'a Value> {
    let tools = spec["tools"].as_array()?;
    tools.iter().find(|t| t["name"] == name).or_else(|| tools.iter().find(|t| t["aliases"].as_array().is_some_and(|a| a.iter().any(|x| x == name))))
}

#[derive(Deserialize, Default)]
struct McpQ {
    toolsets: Option<String>,
}

/// Model Context Protocol over HTTP (JSON answers, no sessions): `claude mcp add --transport http idevbench http://127.0.0.1:8766/mcp`.
async fn mcp(State(app): State<App>, Query(q): Query<McpQ>, body: axum::body::Bytes) -> Response {
    let reply = |id: Value, r: Value| Json(json!({"jsonrpc": "2.0", "id": id, "result": r})).into_response();
    let error = |id: Value, code: i64, m: &str| Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": m}})).into_response();
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else { return error(Value::Null, -32700, "Parse error") };
    if !msg.is_object() {
        return error(Value::Null, -32600, "Send one JSON-RPC message at a time");
    }
    let Some(id) = msg.get("id").cloned() else { return StatusCode::ACCEPTED.into_response() }; // a notification
    let spec = mcp_spec();
    match msg["method"].as_str().unwrap_or("") {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or("");
            let version = if MCP_VERSIONS.contains(&asked) { asked } else { MCP_VERSIONS[0] };
            reply(id, json!({"protocolVersion": version, "capabilities": {"tools": {}}, "instructions": spec["instructions"],
                "serverInfo": {"name": "idevbench", "version": crate::updater::current_version().to_string()}}))
        }
        "ping" => reply(id, json!({})),
        "tools/list" => reply(id, json!({"tools": mcp_listed(spec, mcp_toolsets(&app, q.toolsets.as_deref()).as_deref())})),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let Some(tool) = mcp_find(spec, name) else {
                return error(id, -32602, &format!("Unknown tool '{name}'"));
            };
            if !mcp_in_edition(tool) {
                return reply(id, json!({"content": [{"type": "text", "text": "This tool isn't available in this edition of iDevBench."}], "isError": true}));
            }
            let args = msg["params"]["arguments"].as_object().cloned().unwrap_or_default();
            let started = std::time::Instant::now();
            let result = mcp_run(&app, tool, args.clone()).await;
            let answer = match &result {
                Ok(content) => content.first().and_then(|c| c["text"].as_str()).and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null),
                Err(e) => crate::agent::error_answer(e),
            };
            app.agent.record(crate::agent::tool_entry(tool, &args, result.is_ok(), &answer, started.elapsed()));
            match result {
                Ok(content) => {
                    // JSON results also go out as structured content (the text copy is for older clients).
                    let structured = content.first().filter(|c| c["type"] == "text").and_then(|c| serde_json::from_str::<Value>(c["text"].as_str()?).ok()).filter(Value::is_object);
                    let mut r = json!({"content": content});
                    if let Some(s) = structured {
                        r["structuredContent"] = s;
                    }
                    reply(id, r)
                }
                Err(e) => reply(id, json!({"content": [{"type": "text", "text": e}], "isError": true})),
            }
        }
        m => error(id, -32601, &format!("Method not found: {m}")),
    }
}

async fn mcp_run(app: &App, tool: &Value, mut args: serde_json::Map<String, Value>) -> Result<Vec<Value>, String> {
    use base64::Engine;
    use tower::ServiceExt;
    let text = |v: &Value| json!({"type": "text", "text": if let Value::String(s) = v { s.clone() } else { serde_json::to_string_pretty(v).unwrap_or_default() }});
    let steps = tool["call"].as_array().cloned().unwrap_or_default();
    if steps.first().and_then(|s| s[0].as_str()) == Some("GUIDE") {
        let guide = Ui::get("mcp-guide.md").map(|f| String::from_utf8_lossy(&f.data).into_owned()).unwrap_or_default();
        return Ok(vec![text(&Value::String(guide))]);
    }
    if steps.first().and_then(|s| s[0].as_str()) == Some("WAIT") {
        let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(1000).min(10_000);
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        return Ok(vec![text(&json!(format!("Waited {ms} ms.")))]);
    }
    let mut answers: Vec<Value> = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let method = step[0].as_str().unwrap_or("GET");
        let mut path = step[1].as_str().unwrap_or("/").to_string();
        while let (Some(a), Some(b)) = (path.find('{'), path.find('}')) {
            let key = path[a + 1..b].to_string();
            let v = if i == 0 { args.remove(&key) } else { None }.or_else(|| answers.last().and_then(|r| r.get(&key).cloned()));
            let v = match v {
                Some(Value::String(s)) => s,
                Some(v) => v.to_string(),
                None => return Err(format!("'{key}' is missing")),
            };
            path.replace_range(a..=b, &percent_encoding::utf8_percent_encode(&v, percent_encoding::NON_ALPHANUMERIC).to_string());
        }
        // The tool's arguments go to the first call: as the query of a GET, else merged into its body.
        let mut body = step.get(2).and_then(Value::as_object).cloned().unwrap_or_default();
        if i == 0 && method == "GET" && !args.is_empty() {
            let q = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(args.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))))
                .finish();
            path = format!("{path}?{q}");
        } else if i == 0 {
            body.extend(args.clone());
        }
        let req = axum::http::Request::builder()
            .method(method)
            .uri(&path)
            .header(header::HOST, "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json")
            .header(crate::agent::VIA_HEADER, "mcp")
            .body(if method == "GET" { Body::empty() } else { Body::from(Value::Object(body).to_string()) })
            .map_err(|e| e.to_string())?;
        let res = router(app.clone()).oneshot(req).await.map_err(|e| e.to_string())?;
        let (status, kind) = (res.status(), res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string());
        let bytes = axum::body::to_bytes(res.into_body(), 64 << 20).await.map_err(|e| e.to_string())?;
        if kind.starts_with("image/") && status.is_success() {
            return Ok(vec![json!({"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(&bytes), "mimeType": kind})]);
        }
        let v: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
        if !status.is_success() {
            let Some(detail) = v["detail"].as_str() else { return Err(format!("HTTP {}: {}", status.as_u16(), v)) };
            // Errors that say more (an action's outcome, candidates to choose from) pass it on.
            let mut more = v.as_object().cloned().unwrap_or_default();
            more.remove("detail");
            return Err(if more.is_empty() { detail.to_string() } else { format!("{detail}\n{}", Value::Object(more)) });
        }
        answers.push(v);
    }
    let out = match tool["returns"].as_array() {
        Some(r) => {
            let from = &answers[r[0].as_u64().unwrap_or(0) as usize];
            let keys = r[1].as_array().cloned().unwrap_or_default();
            Value::Object(keys.iter().filter_map(|k| k.as_str()).map(|k| (k.to_string(), from[k].clone())).collect())
        }
        None => answers.pop().unwrap_or(Value::Null),
    };
    Ok(vec![text(&out)])
}

#[derive(Deserialize, Default)]
struct ScreenWsQ {
    /// `app` from the app's own window: its input is the person's.
    client: Option<String>,
}

/// Live picture, sound and status for the Mirror tab or another program; input goes the other way.
/// Input from the app's window is the person's (agents wait while they use the screen); input
/// from other programs is held back like an agent's (Pause, the person going first).
async fn screen_ws(State(app): State<App>, Query(q): Query<ScreenWsQ>, ws: axum::extract::ws::WebSocketUpgrade) -> Response {
    use axum::extract::ws::Message;
    use crate::screen::{Input, Out, Phase};
    let from_app = q.client.as_deref() == Some("app");
    ws.on_upgrade(move |mut socket| async move {
        let (mut rx, config, status) = app.screen.subscribe();
        let status = json!({"type": "status", "status": status}).to_string();
        if socket.send(Message::Text(status.into())).await.is_err() {
            return;
        }
        if let Some(c) = config {
            let _ = socket.send(Message::Binary(c.to_vec().into())).await;
        }
        let _ = app.screen.input(crate::screen::Input::KeyFrame).await;
        // Inputs run one after another on their own task, so a long one (Siri, typing) doesn't
        // hold up the picture; their errors come back here.
        let (input_tx, mut input_rx) = tokio::sync::mpsc::unbounded_channel::<crate::screen::Input>();
        let (err_tx, mut err_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let worker = {
            let app = app.clone();
            tokio::spawn(async move {
                let mut held = None;
                loop {
                    let Some(mut i) = held.take() else {
                        match input_rx.recv().await {
                            Some(i) => { held = Some(i); continue; }
                            None => break,
                        }
                    };
                    // Finger moves that piled up while the phone was busy: only the newest matters.
                    while crate::screen::is_move(&i) {
                        match input_rx.try_recv() {
                            Ok(next) if crate::screen::is_move(&next) => i = next,
                            Ok(next) => { held = Some(next); break; }
                            Err(_) => break,
                        }
                    }
                    if let Err(e) = app.screen.input(i).await {
                        let _ = err_tx.send(e);
                    }
                }
            })
        };
        // Frames only make sense from a keyframe on: skip until one arrives (also after falling behind).
        let mut need_key = true;
        loop {
            tokio::select! {
                Some(e) = err_rx.recv() => {
                    if socket.send(Message::Text(json!({"type": "error", "detail": e}).to_string().into())).await.is_err() { break; }
                }
                out = rx.recv() => {
                    let msg = match out {
                        Ok(Out::Text(t)) => Message::Text(t.as_str().into()),
                        Ok(Out::Bin(b)) => {
                            if b[0] == 2 {
                                if need_key && b[1] == 0 { continue; }
                                need_key = false;
                            }
                            Message::Binary(b.to_vec().into())
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            need_key = true;
                            let _ = app.screen.input(crate::screen::Input::KeyFrame).await;
                            continue;
                        }
                        Err(_) => break,
                    };
                    if socket.send(msg).await.is_err() { break; }
                }
                msg = socket.recv() => match msg {
                    Some(Ok(Message::Text(t))) => {
                        let refused = |i: &Input| {
                            if from_app || matches!(i, Input::KeyFrame) {
                                None
                            } else if app.agent.paused() {
                                Some(crate::agent::PAUSED)
                            } else if app.agent.user_active() && !matches!(i, Input::Refresh) {
                                Some(crate::agent::USER_ACTIVE)
                            } else {
                                None
                            }
                        };
                        match serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()).and_then(|v| crate::screen::parse_input(&v)) {
                            Ok(i) if refused(&i).is_some() => {
                                let detail = refused(&i).unwrap_or_default();
                                if socket.send(Message::Text(json!({"type": "error", "detail": detail}).to_string().into())).await.is_err() { break; }
                            }
                            Ok(i) => {
                                if from_app && !matches!(i, Input::KeyFrame | Input::Refresh) {
                                    app.agent.user_input(match &i {
                                        Input::Touch { phase: Phase::Down, .. } => Some(true),
                                        Input::Touch { phase: Phase::Up, .. } => Some(false),
                                        _ => None,
                                    });
                                }
                                let _ = input_tx.send(i);
                            }
                            Err(e) => { let _ = socket.send(Message::Text(json!({"type": "error", "detail": e}).to_string().into())).await; }
                        }
                    }
                    Some(Ok(_)) => {}
                    _ => break,
                }
            }
        }
        worker.abort();
    })
}

// ---------------------------------------------------------------- offline maps
/// OpenFreeMap through the local cache (the page rewrites its map requests to /ofm/...).
async fn ofm(State(app): State<App>, uri: axum::http::Uri) -> Response {
    let path = uri.path().strip_prefix("/ofm/").unwrap_or("").to_string();
    let a = app.offline.proxy(&path).await;
    Response::builder()
        .status(a.status)
        .header(header::CONTENT_TYPE, a.content_type)
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(a.body))
        .unwrap()
}

async fn offline_status(State(app): State<App>) -> R {
    Ok(Json(app.offline.status()))
}

#[derive(Deserialize)]
struct EstimateIn {
    bounds: crate::offline::Bounds,
    min_zoom: Option<u8>,
    max_zoom: u8,
}

async fn offline_estimate(Json(b): Json<EstimateIn>) -> R {
    Offline::estimate(b.bounds, b.min_zoom.unwrap_or(0), b.max_zoom).map(Json).map_err(bad)
}

async fn offline_download(State(app): State<App>, Json(b): Json<crate::offline::DownloadIn>) -> R {
    app.offline.start(b).map(Json).map_err(bad)
}

async fn offline_cancel(State(app): State<App>) -> R {
    app.offline.cancel();
    Ok(Json(app.offline.status()))
}

async fn offline_delete(State(app): State<App>, Path(id): Path<String>) -> R {
    let off = app.offline.clone();
    tokio::task::spawn_blocking(move || off.delete_area(&id)).await.map_err(|e| ApiError(500, e.to_string(), None))?.map_err(|e| ApiError(404, e, None))?;
    Ok(Json(app.offline.status()))
}

// ---------------------------------------------------------------- feature tests
fn ft_error(e: String) -> ApiError {
    let code = if e == "Wrong password." {
        403
    } else if e.starts_with("No feature-test builds") || e.starts_with("That feature test") {
        404
    } else if e.starts_with("Unlock") || e.starts_with("Enter") || e.starts_with("Feature-test builds are Windows") {
        400
    } else {
        502
    };
    ApiError(code, e, None)
}

async fn ft_list(State(app): State<App>) -> R {
    app.feature_tests.list().await.map(Json).map_err(ft_error)
}

#[derive(Deserialize)]
struct UnlockIn {
    password: String,
    #[serde(default)]
    remember: bool,
}

async fn ft_unlock(State(app): State<App>, Json(b): Json<UnlockIn>) -> R {
    app.feature_tests.unlock(&b.password, b.remember).await.map(Json).map_err(ft_error)
}

async fn ft_progress(State(app): State<App>) -> R {
    Ok(Json(app.feature_tests.progress()))
}

async fn ft_lock(State(app): State<App>) -> R {
    app.feature_tests.lock();
    Ok(Json(json!({"locked": true})))
}

#[derive(Deserialize)]
struct FtOpenIn {
    pr: u64,
}

async fn ft_open(State(app): State<App>, Json(b): Json<FtOpenIn>) -> R {
    app.feature_tests.open_build(b.pr).await.map(Json).map_err(ft_error)
}

/// Lets a newer copy of the app close an older one that still holds the port.
async fn app_quit() -> R {
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        std::process::exit(0);
    });
    Ok(Json(json!({"ok": true})))
}

async fn index() -> Response {
    static_response("index.html")
}

async fn static_file(Path(path): Path<String>) -> Response {
    static_response(&path)
}

fn static_response(path: &str) -> Response {
    match Ui::get(path) {
        Some(f) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            Response::builder()
                .header(header::CONTENT_TYPE, mime.as_ref())
                .header(header::CACHE_CONTROL, "no-cache")
                .body(Body::from(f.data.into_owned()))
                .unwrap()
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

// ---------------------------------------------------------------- device
async fn status(State(app): State<App>) -> R {
    let d = app.devices.lock().await;
    Ok(Json(json!({
        "version": crate::updater::current_version(),
        "app": "standalone",
        "feature_test": FEATURE_TEST.get(),
        "driver": d.kind.key(),
        "drivers": [{"key": "pmd3", "label": "Direct", "live": true}, {"key": "mock", "label": "Simulator (no iPhone)", "live": true}],
        "features": {"cli_driver": false, "tunnel_helper": false, "multi_device": true, "wifi": true, "phone_clipboard": true, "agent_activity": true},
        "agent": app.agent.state(),
        "device": d.info(),
        "live": true,
        "player": app.player.status(),
        "update": app.updater.status(),
        "mirrors": d.mirrors_json(),
    })))
}

#[derive(Deserialize)]
struct DriverQ {
    driver: Option<String>,
}

async fn devices(State(app): State<App>, Query(q): Query<DriverQ>) -> R {
    let kind = DriverKind::parse(q.driver.as_deref().unwrap_or("pmd3")).ok_or(bad("unknown driver"))?;
    let list = app.devices.lock().await.list_devices(kind).await.map_err(dev)?;
    Ok(Json(json!({"devices": list})))
}

#[derive(Deserialize)]
struct ConnectIn {
    driver: Option<String>,
    udid: Option<String>,
    connection: Option<String>,
}

async fn connect(State(app): State<App>, Json(b): Json<ConnectIn>) -> R {
    let kind = DriverKind::parse(b.driver.as_deref().unwrap_or("pmd3")).ok_or(bad("unknown driver"))?;
    let via = Via::parse(b.connection.as_deref()).ok_or(bad("unknown connection"))?;
    app.player.stop().await;
    // Connecting again starts the developer services over too.
    app.services.reset();
    let info = app.devices.lock().await.connect(kind, b.udid.filter(|s| !s.is_empty()), via).await.map_err(dev)?;
    Ok(Json(json!({"device": info})))
}

#[derive(Deserialize)]
struct MirrorIn {
    udid: String,
    connection: Option<String>,
}

/// Another iPhone follows the main one: same position, same route, from now on.
async fn mirror_add(State(app): State<App>, Json(b): Json<MirrorIn>) -> R {
    let via = Via::parse(b.connection.as_deref()).ok_or(bad("unknown connection"))?;
    let kind = {
        let d = app.devices.lock().await;
        if let Some(why) = d.mirror_refusal(&b.udid) {
            return Err(dev(why));
        }
        d.kind
    };
    let (info, backend) = crate::device::connect_mirror(kind, b.udid, via).await.map_err(dev)?;
    let mut d = app.devices.lock().await;
    let m = d.attach_mirror(info, backend).await.map_err(dev)?;
    Ok(Json(json!({"mirror": m, "mirrors": d.mirrors_json()})))
}

#[derive(Deserialize)]
struct ClearQ {
    clear: Option<bool>,
}

/// Stops following; by default the phone goes back to its real location.
async fn mirror_remove(State(app): State<App>, Path(udid): Path<String>, Query(q): Query<ClearQ>) -> R {
    let mut d = app.devices.lock().await;
    if !d.remove_mirror(&udid, q.clear.unwrap_or(true)).await {
        return Err(ApiError(404, "That iPhone doesn't follow the main one.".into(), None));
    }
    Ok(Json(json!({"mirrors": d.mirrors_json()})))
}

#[derive(Deserialize)]
struct UdidIn {
    udid: Option<String>,
}

async fn enable_wifi(State(app): State<App>, Json(b): Json<UdidIn>) -> R {
    let m = app.devices.lock().await.enable_wifi(b.udid.filter(|s| !s.is_empty())).await.map_err(dev)?;
    Ok(Json(json!({"message": m})))
}

async fn disconnect(State(app): State<App>) -> R {
    app.player.stop().await;
    app.devices.lock().await.disconnect().await;
    app.services.reset();
    Ok(Json(json!({"ok": true})))
}

async fn reveal(State(app): State<App>) -> R {
    let m = app.devices.lock().await.reveal_developer_mode().await.map_err(dev)?;
    Ok(Json(json!({"message": m})))
}

async fn mount(State(app): State<App>) -> R {
    let m = app.devices.lock().await.mount_developer_image().await.map_err(dev)?;
    Ok(Json(json!({"message": m})))
}

// ---------------------------------------------------------------- location
#[derive(Deserialize)]
struct LatLonIn {
    lat: f64,
    lon: f64,
}

async fn set_location(State(app): State<App>, Json(b): Json<LatLonIn>) -> R {
    geo::validate_latlon(b.lat, b.lon).map_err(bad)?;
    Ok(Json(app.player.teleport(b.lat, b.lon).await.map_err(dev)?))
}

async fn clear_location(State(app): State<App>) -> R {
    app.player.clear().await.map_err(dev)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct TextIn {
    text: String,
}

async fn parse_coords(Json(b): Json<TextIn>) -> R {
    let (lat, lon) = geo::parse_coordinates(&b.text).map_err(bad)?;
    Ok(Json(json!({"lat": lat, "lon": lon})))
}

#[derive(Deserialize)]
struct GeoQ {
    q: String,
}

async fn geocode(Query(q): Query<GeoQ>) -> R {
    Ok(Json(json!({"results": routing::geocode(&q.q, 6).await.map_err(upstream)?})))
}

// ---------------------------------------------------------------- routes
fn d_true() -> bool {
    true
}
fn d_one() -> f64 {
    1.0
}
fn d_five() -> f64 {
    5.0
}

#[derive(Deserialize, Clone)]
struct SettingsIn {
    #[serde(default = "d_five")]
    default_cruise_kmh: f64,
    #[serde(default = "d_one")]
    accel_ms2: f64,
    #[serde(default = "d_one")]
    decel_ms2: f64,
    #[serde(default = "d_true")]
    start_from_rest: bool,
    #[serde(default = "d_true")]
    stop_at_end: bool,
    #[serde(default)]
    road_aware: bool,
    #[serde(default)]
    road_data: bool,
    #[serde(default = "d_true")]
    match_eta: bool,
    #[serde(default = "d_one")]
    speed_factor: f64,
    #[serde(default)]
    corner_slowdown: bool,
    /// None: each vehicle's own cornering limits (see profile::VEHICLES)
    #[serde(default)]
    lateral_accel_ms2: Option<f64>,
}

impl Default for SettingsIn {
    fn default() -> Self {
        serde_json::from_value(json!({})).unwrap()
    }
}

impl SettingsIn {
    fn validate(&self) -> Result<(), ApiError> {
        let ok = self.default_cruise_kmh > 0.0
            && self.default_cruise_kmh <= 5000.0
            && self.accel_ms2 > 0.0
            && self.accel_ms2 <= 100.0
            && self.decel_ms2 > 0.0
            && self.decel_ms2 <= 100.0
            && self.speed_factor > 0.1
            && self.speed_factor <= 3.0
            && self.lateral_accel_ms2.map(|a| a > 0.1 && a <= 10.0).unwrap_or(true);
        if ok { Ok(()) } else { Err(ApiError(422, "settings: a value is out of range".into(), None)) }
    }
    fn profile(&self) -> ProfileSettings {
        ProfileSettings {
            default_cruise_kmh: self.default_cruise_kmh,
            accel_ms2: self.accel_ms2,
            decel_ms2: self.decel_ms2,
            start_from_rest: self.start_from_rest,
            stop_at_end: self.stop_at_end,
            road_aware: self.road_aware,
            speed_factor: self.speed_factor,
            corner_slowdown: self.corner_slowdown || self.road_aware,
            lateral_accel_ms2: self.lateral_accel_ms2,
            ..Default::default()
        }
    }
}

#[derive(Deserialize, Clone)]
struct WaypointIn {
    lat: f64,
    lon: f64,
    name: Option<String>,
    speed_kmh: Option<f64>,
    #[serde(default)]
    dwell_s: f64,
    /// stop here until the user presses Continue
    #[serde(default)]
    hold: bool,
}

#[derive(Deserialize, Clone)]
struct LegIn {
    #[serde(default = "foot")]
    mode: String,
    cruise_kmh: Option<f64>,
    #[serde(default = "accel")]
    ramp: String,
}
fn foot() -> String {
    "foot".into()
}
fn accel() -> String {
    "accel".into()
}

#[derive(Deserialize)]
struct RouteIn {
    #[serde(default = "route_name")]
    name: String,
    waypoints: Vec<WaypointIn>,
    legs: Vec<LegIn>,
    #[serde(default)]
    settings: SettingsIn,
    #[serde(default)]
    closed: bool,
    #[serde(default = "osrm")]
    provider: String,
    /// extra route options to look for (0-3)
    #[serde(default)]
    alternatives: usize,
}
fn route_name() -> String {
    "Route".into()
}
fn osrm() -> String {
    "osrm".into()
}

fn payload(id: &str, tl: &Timeline, legs: Value, extra: Value, providers: Value, exportable: bool) -> Value {
    let interval = (tl.duration() / 4000.0).max(1.0);
    let preview: Vec<Value> = tl
        .sample(interval, 0.0)
        .iter()
        // [t s, lat, lon, speed km/h, distance along the route m]
        .map(|p| json!([(p.t * 100.0).round() / 100.0, p.lat, p.lon, (p.speed_ms * 3.6 * 100.0).round() / 100.0, (p.distance_m * 10.0).round() / 10.0]))
        .collect();
    let mut summary = tl.summary();
    if let (Some(s), Some(e)) = (summary.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            s.insert(k.clone(), v.clone());
        }
    }
    json!({"id": id, "summary": summary, "legs": legs, "preview": preview, "providers": providers, "exportable": exportable})
}

/// Stage reports while a route builds: (fraction done, message, fraction expected at the end of
/// this stage). The UI animates its bar from the first towards the third while a stage runs.
type Progress = Arc<dyn Fn(f64, &str, f64) + Send + Sync>;
const OPTION_LABELS: [&str; 4] = ["A", "B", "C", "D"];

fn leg_verb(mode: &str, provider: &str) -> &'static str {
    if provider == "google" && ["car", "bike", "foot"].contains(&mode) {
        return "Asking Google Maps for the route";
    }
    match mode {
        "car" => "Finding the best road route",
        "bike" => "Finding cycle paths",
        "foot" => "Finding footpaths",
        "sea" => "Plotting sea lanes",
        _ => "Drawing a straight line",
    }
}

fn check_route_in(b: &RouteIn) -> Result<(), ApiError> {
    b.settings.validate()?;
    if b.waypoints.len() < 2 || b.waypoints.len() > 500 {
        return Err(ApiError(422, "waypoints: need 2 to 500 checkpoints".into(), None));
    }
    if b.alternatives > routing::MAX_ALTERNATIVES {
        return Err(ApiError(422, format!("alternatives: 0 to {}", routing::MAX_ALTERNATIVES), None));
    }
    Ok(())
}

/// Route every leg (plus alternatives), then solve one timeline per route option.
async fn build_route_core(app: App, mut b: RouteIn, progress: Progress) -> Result<Value, ApiError> {
    check_route_in(&b)?;
    let n_checkpoints = b.waypoints.len();
    if b.closed {
        let f = b.waypoints[0].clone();
        b.waypoints.push(WaypointIn { lat: f.lat, lon: f.lon, name: Some(format!("{} (return)", f.name.unwrap_or("Start".into()))), speed_kmh: None, dwell_s: 0.0, hold: false });
        if b.legs.len() == b.waypoints.len() - 2 {
            let last = b.legs.last().cloned().unwrap_or(LegIn { mode: foot(), cruise_kmh: None, ramp: accel() });
            b.legs.push(last);
        }
    }
    if b.legs.len() != b.waypoints.len() - 1 {
        return Err(bad(format!("Expected {} legs, got {}", b.waypoints.len() - 1, b.legs.len())));
    }
    for w in &b.waypoints {
        geo::validate_latlon(w.lat, w.lon).map_err(bad)?;
        if w.dwell_s < 0.0 || w.dwell_s > 86400.0 || w.speed_kmh.map(|s| !(0.0..=5000.0).contains(&s)).unwrap_or(false) {
            return Err(ApiError(422, "waypoint speed or wait is out of range".into(), None));
        }
    }
    let key = if b.provider == "google" {
        Some(app.store.google_key().ok_or(bad("Google routing needs your Google Maps API key (Settings)."))?)
    } else {
        None
    };
    let n = b.legs.len();
    progress(0.01, &format!("Checking {n_checkpoints} checkpoints"), 0.03);
    let mut budget = routing::ViaBudget::default();
    let mut leg_options: Vec<Vec<routing::RouteResult>> = Vec::with_capacity(n);
    // Option k uses alternative k on every leg that has one, so one leg with enough alternatives is
    // enough: once some leg has them, later legs skip the (slow) detour search.
    let mut best = 0;
    for (i, li) in b.legs.iter().enumerate() {
        let a = (b.waypoints[i].lat, b.waypoints[i].lon);
        let c = (b.waypoints[i + 1].lat, b.waypoints[i + 1].lon);
        let (p0, p1) = (0.03 + 0.72 * i as f64 / n as f64, 0.03 + 0.72 * (i + 1) as f64 / n as f64);
        let suffix = if n > 1 { format!(" · leg {} of {n}", i + 1) } else { String::new() };
        progress(p0, &format!("{}{suffix}", leg_verb(&li.mode, &b.provider)), p1);
        let sub = |m: &str| progress(p0, &format!("{m}{suffix}"), p1);
        let opts = routing::route_options(
            a,
            c,
            &li.mode,
            &b.provider,
            key.as_deref(),
            b.settings.road_aware && b.settings.road_data,
            b.alternatives,
            &mut budget,
            &sub,
            best < b.alternatives,
        )
        .await
        .map_err(|e| upstream(format!("Leg {} ({}): {e}", i + 1, li.mode)))?;
        best = best.max(opts.len().saturating_sub(1));
        leg_options.push(opts);
    }
    let wps: Vec<Waypoint> = b.waypoints.iter().map(|w| Waypoint { lat: w.lat, lon: w.lon, speed_kmh: w.speed_kmh, dwell_s: w.dwell_s, hold: w.hold }).collect();
    let names: Vec<(f64, f64, String)> = b.waypoints.iter().enumerate().map(|(i, w)| (w.lat, w.lon, w.name.clone().unwrap_or(format!("Checkpoint {}", i + 1)))).collect();
    let prof = b.settings.profile();
    let n_opts = leg_options.iter().map(|o| o.len()).max().unwrap_or(1);
    struct Built {
        tl: Timeline,
        geometry: Vec<Vec<Value>>,
        providers: Vec<String>,
        exportable: bool,
        changed_legs: Vec<usize>,
        detour: bool,
        extra: Value,
    }
    let mut built: Vec<Built> = Vec::with_capacity(n_opts);
    for j in 0..n_opts {
        let chosen: Vec<&routing::RouteResult> = leg_options.iter().map(|o| o.get(j).unwrap_or(&o[0])).collect();
        let mut legs = Vec::new();
        let mut geometry = Vec::new();
        let mut providers = Vec::new();
        let mut notes = Vec::new();
        let mut features: HashMap<String, f64> = HashMap::new();
        let (mut ref_total, mut ref_complete, mut exportable) = (0.0, true, true);
        for (i, (li, res)) in b.legs.iter().zip(&chosen).enumerate() {
            let mut leg = Leg::new(res.points.clone());
            leg.cruise_kmh = li.cruise_kmh.filter(|v| *v > 0.0);
            leg.ramp = if li.ramp == "linear" { Ramp::Linear } else { Ramp::Accel };
            leg.zones = res.zones.clone();
            leg.mode = li.mode.clone();
            leg.roundabouts = res.roundabouts.clone();
            legs.push(leg);
            geometry.push(res.points.iter().map(|p| json!([p.0, p.1])).collect::<Vec<_>>());
            providers.push(res.provider.clone());
            notes.extend(res.notes.iter().map(|nt| format!("Leg {}: {nt}", i + 1)));
            for (k, v) in &res.features {
                *features.entry(k.clone()).or_insert(0.0) += v;
            }
            exportable &= res.exportable;
            match res.ref_duration_s {
                Some(r) => ref_total += r,
                None if li.mode != "straight" || n == 1 => ref_complete = false,
                None => {}
            }
        }
        let (q0, q1) = (0.76 + 0.2 * j as f64 / n_opts as f64, 0.76 + 0.2 * (j + 1) as f64 / n_opts as f64);
        let which = if n_opts > 1 { format!(" · route {} of {n_opts}", j + 1) } else { String::new() };
        if prof.corner_slowdown {
            progress(q0, &format!("Identifying turns and U-turns{which}"), q0 + (q1 - q0) * 0.3);
        }
        let source = if providers.iter().any(|p| p == "google") { "Google" } else { "OSRM" };
        let match_eta = b.settings.road_aware && b.settings.match_eta && ref_complete && ref_total > 0.0;
        let msg = if match_eta {
            format!("Matching the {source} ETA with your driving style")
        } else if b.settings.road_aware {
            format!("Applying your driving style ({:.0}%)", prof.speed_factor * 100.0)
        } else {
            "Applying acceleration and braking".to_string()
        };
        progress(q0 + (q1 - q0) * 0.3, &format!("{msg}{which}"), q0 + (q1 - q0) * 0.8);
        let (w2, l2, p2) = (wps.clone(), legs, prof.clone());
        let (tl, factor) = tokio::task::spawn_blocking(move || -> Result<(Timeline, f64), String> {
            if match_eta {
                profile::build_matching_eta(&w2, &l2, &p2, ref_total)
            } else {
                Ok((profile::build_timeline(&w2, &l2, &p2)?, p2.speed_factor))
            }
        })
        .await
        .map_err(|e| ApiError(500, format!("Building the route failed: {e}"), None))?
        .map_err(bad)?;
        progress(q0 + (q1 - q0) * 0.8, &format!("Calculating the ETA{which}"), q1);
        let extra = json!({
            "reference_eta_s": (ref_complete && ref_total > 0.0).then(|| (ref_total * 10.0).round() / 10.0),
            "reference_source": if providers.iter().any(|p| p == "google") { Some("Google") } else if providers.iter().any(|p| p == "osrm") { Some("OSRM") } else { None },
            "speed_factor": (factor * 1000.0).round() / 1000.0,
            "features": features,
            "notes": notes,
            "road_aware": b.settings.road_aware,
        });
        built.push(Built {
            tl,
            geometry,
            providers,
            exportable,
            changed_legs: leg_options.iter().enumerate().filter(|(_, o)| j > 0 && j < o.len()).map(|(i, _)| i).collect(),
            detour: chosen.iter().any(|r| r.kind == "detour"),
            extra,
        });
    }
    // Route A is the routing service's main route; the alternatives follow, quickest first.
    built[1..].sort_by(|x, y| x.tl.duration().partial_cmp(&y.tl.duration()).unwrap_or(std::cmp::Ordering::Equal));
    let mut results: Vec<Value> = Vec::with_capacity(built.len());
    for (rank, o) in built.into_iter().enumerate() {
        let label = OPTION_LABELS[rank];
        let name = if rank == 0 { b.name.clone() } else { format!("{} ({label})", b.name) };
        let (id, tl) = app.keep(o.tl, name, names.clone(), o.exportable);
        let mut v = payload(&id, &tl, json!(o.geometry), o.extra, json!(o.providers), o.exportable);
        v["option"] = json!({"index": rank, "label": label, "changed_legs": o.changed_legs, "detour": o.detour});
        results.push(v);
    }
    let mut top = results.remove(0);
    top["alternatives"] = json!(results);
    top["alternatives_requested"] = json!(b.alternatives);
    Ok(top)
}

#[derive(Deserialize)]
struct BuildQ {
    stream: Option<String>,
}

/// Without `stream` the response is the route as JSON. With `?stream=1` it is NDJSON:
/// {"type": "progress", "p", "next", "msg"} lines, then one {"type": "result", "data"} or
/// {"type": "error", "status", "detail"} line.
async fn build_route(State(app): State<App>, Query(q): Query<BuildQ>, Json(b): Json<RouteIn>) -> Response {
    let stream = matches!(q.stream.as_deref(), Some("1" | "true" | "yes"));
    if !stream {
        let quiet: Progress = Arc::new(|_, _, _| {});
        return match build_route_core(app, b, quiet).await {
            Ok(v) => Json(v).into_response(),
            Err(e) => e.into_response(),
        };
    }
    if let Err(e) = check_route_in(&b) {
        return e.into_response(); // bad requests fail fast, like the browser version's validation
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ptx = tx.clone();
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let progress: Progress = Arc::new(move |p, msg, next| {
        let _ = ptx.send(json!({"type": "progress", "p": r3(p), "next": r3(next.max(p)), "msg": msg}));
    });
    let task = tokio::spawn(async move {
        let line = match build_route_core(app, b, progress).await {
            Ok(v) => json!({"type": "result", "data": v}),
            Err(ApiError(status, detail, _)) => json!({"type": "error", "status": status, "detail": detail}),
        };
        let _ = tx.send(line);
    });
    // Closing the window mid-build drops the stream, which stops the build.
    struct AbortOnDrop(tokio::task::JoinHandle<()>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let lines = futures_util::stream::unfold((rx, AbortOnDrop(task)), |(mut rx, guard)| async move {
        rx.recv().await.map(|v| (Ok::<_, std::convert::Infallible>(format!("{v}\n")), (rx, guard)))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(lines))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn gpx_import(mut mp: Multipart) -> R {
    while let Some(field) = mp.next_field().await.map_err(|e| bad(e.to_string()))? {
        if field.name() != Some("file") {
            continue;
        }
        let filename = field.file_name().unwrap_or("upload.gpx").to_string();
        let data = field.bytes().await.map_err(|e| bad(e.to_string()))?;
        if data.len() > 20 * 1024 * 1024 {
            return Err(ApiError(413, "GPX file is larger than 20 MB".into(), None));
        }
        let text = String::from_utf8_lossy(&data);
        let tracks = gpx::parse_gpx(text.trim_start_matches('\u{feff}')).map_err(bad)?;
        let out: Vec<Value> = tracks
            .iter()
            .map(|tr| {
                let t0 = tr.points.iter().find_map(|p| p.time);
                json!({
                    "name": tr.name, "kind": tr.kind, "timed": tr.timed(),
                    "points": tr.points.iter().map(|p| json!([p.lat, p.lon,
                        match (p.time, t0) { (Some(t), Some(t0)) => Some((t - t0).num_milliseconds() as f64 / 1000.0), _ => None }])).collect::<Vec<_>>(),
                    "names": tr.points.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                })
            })
            .collect();
        return Ok(Json(json!({"filename": filename, "tracks": out})));
    }
    Err(bad("No file uploaded"))
}

#[derive(Deserialize)]
struct TrackIn {
    #[serde(default = "track_name")]
    name: String,
    points: Vec<(f64, f64, Option<f64>)>,
    #[serde(default = "d_true")]
    use_times: bool,
    #[serde(default)]
    reverse: bool,
    #[serde(default = "d_five")]
    cruise_kmh: f64,
    #[serde(default)]
    settings: SettingsIn,
}
fn track_name() -> String {
    "Imported track".into()
}

async fn gpx_timeline(State(app): State<App>, Json(b): Json<TrackIn>) -> R {
    b.settings.validate()?;
    if b.points.is_empty() || b.points.len() > 500_000 || !(b.cruise_kmh > 0.0 && b.cruise_kmh <= 5000.0) {
        return Err(ApiError(422, "points or speed out of range".into(), None));
    }
    for (lat, lon, _) in &b.points {
        geo::validate_latlon(*lat, *lon).map_err(bad)?;
    }
    let mut pts = b.points.clone();
    let timed = pts.len() > 1 && pts.iter().all(|p| p.2.is_some());
    if b.reverse {
        if timed {
            let end = pts.iter().filter_map(|p| p.2).fold(f64::MIN, f64::max);
            pts = pts.iter().rev().map(|(la, lo, t)| (*la, *lo, t.map(|t| end - t))).collect();
        } else {
            pts.reverse();
        }
    }
    let tl = if b.use_times && timed {
        if pts.windows(2).any(|w| w[1].2 < w[0].2) {
            return Err(bad("The GPX timestamps are not in order; untick 'Use the file's timestamps'."));
        }
        profile::timeline_from_timed_points(&pts.iter().map(|(la, lo, t)| (t.unwrap(), *la, *lo)).collect::<Vec<_>>()).map_err(bad)?
    } else {
        if pts.len() < 2 {
            return Err(bad("Need at least two points to make a route"));
        }
        let ends = [Waypoint::at((pts[0].0, pts[0].1)), Waypoint::at((pts[pts.len() - 1].0, pts[pts.len() - 1].1))];
        let mut leg = Leg::new(pts.iter().map(|p| (p.0, p.1)).collect());
        leg.cruise_kmh = Some(b.cruise_kmh);
        profile::build_timeline(&ends, &[leg], &b.settings.profile()).map_err(bad)?
    };
    let geometry = json!([pts.iter().map(|p| json!([p.0, p.1])).collect::<Vec<_>>()]);
    let (id, tl) = app.keep(tl, b.name.clone(), vec![], true);
    Ok(Json(payload(&id, &tl, geometry, json!({}), json!(["gpx"]), true)))
}

#[derive(Deserialize)]
struct ExportQ {
    interval: Option<f64>,
}

async fn gpx_export(State(app): State<App>, Path(tid): Path<String>, Query(q): Query<ExportQ>) -> Result<Response, ApiError> {
    let interval = q.interval.unwrap_or(1.0);
    if !(0.2..=60.0).contains(&interval) {
        return Err(bad("interval must be 0.2-60 s"));
    }
    let (tl, name, wps, exportable) = app.get(&tid)?;
    if !exportable {
        return Err(ApiError(
            403,
            "Routes from Google cannot be saved as GPX (Google's terms restrict storing Routes API content). \
             Switch the route to OpenStreetMap routing to export it."
                .into(),
            None,
        ));
    }
    if tl.duration() / interval > 1_000_000.0 {
        return Err(bad("That would be more than a million points; use a larger interval."));
    }
    let text = gpx::write_gpx(&tl.sample(interval, 0.0), &name, &wps);
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/gpx+xml")
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}.gpx\"", gpx::safe_filename(&name)))
        .body(Body::from(text))
        .unwrap())
}

// ---------------------------------------------------------------- player
async fn player_load(State(app): State<App>, Path(tid): Path<String>) -> R {
    let (tl, name, _, _) = app.get(&tid)?;
    app.player.load(tl, name).await;
    Ok(Json(app.player.status()))
}

async fn player_action(State(app): State<App>, Path(action): Path<String>) -> R {
    match action.as_str() {
        "play" => app.player.play().await.map_err(dev)?,
        "pause" => app.player.pause().await,
        "resume" => app.player.resume().await.map_err(dev)?,
        "continue" => app.player.continue_().await.map_err(dev)?,
        "stop" => app.player.stop().await,
        "unload" => app.player.unload().await,
        _ => return Err(ApiError(404, "unknown action".into(), None)),
    }
    Ok(Json(app.player.status()))
}

#[derive(Deserialize)]
struct SeekIn {
    t: f64,
}

async fn player_seek(State(app): State<App>, Json(b): Json<SeekIn>) -> R {
    app.player.seek(b.t).await.map_err(dev)?;
    Ok(Json(app.player.status()))
}

#[derive(Deserialize)]
struct OptionsIn {
    multiplier: Option<f64>,
    #[serde(rename = "loop")]
    loop_mode: Option<String>,
    jitter_m: Option<f64>,
    tick_s: Option<f64>,
    /// laps in loop / back-and-forth mode, 0 = no limit
    lap_limit: Option<i64>,
}

async fn player_options(State(app): State<App>, Json(b): Json<OptionsIn>) -> R {
    app.player.set_options(b.multiplier, b.loop_mode, b.jitter_m, b.tick_s, b.lap_limit).map_err(bad)?;
    Ok(Json(app.player.status()))
}

#[derive(Deserialize)]
struct JoyIn {
    moving: bool,
    bearing: Option<f64>,
    speed_kmh: Option<f64>,
}

async fn joystick(State(app): State<App>, Json(b): Json<JoyIn>) -> R {
    app.player.joystick(b.moving, b.bearing, b.speed_kmh).await.map_err(dev)?;
    Ok(Json(app.player.status()))
}

// ---------------------------------------------------------------- updates / misc
async fn update_status(State(app): State<App>) -> R {
    let mut s = app.updater.status();
    s["staged"] = json!(if app.updater.enabled { app.updater.staged_version() } else { None });
    Ok(Json(s))
}

pub fn update_channel(app: &AppState) -> String {
    app.store.load()["settings"]["update_channel"].as_str().unwrap_or("stable").to_string()
}

async fn update_check(State(app): State<App>) -> R {
    let channel = update_channel(&app);
    Ok(Json(app.updater.check(&channel).await))
}

async fn update_install(State(app): State<App>) -> R {
    if !app.updater.enabled {
        return Err(bad("Updates are installed by the Microsoft Store / your package manager for this build."));
    }
    if app.updater.staged_version().is_none() {
        return Err(dev("No downloaded update is ready. Press 'Check for updates' first."));
    }
    app.player.stop().await;
    if !app.updater.swap_in_staged().map_err(|e| ApiError(500, e, None))? {
        return Err(ApiError(500, "Could not install the update".into(), None));
    }
    app.restart_requested.store(true, std::sync::atomic::Ordering::SeqCst);
    let a = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        a.restart.notify_waiters();
    });
    Ok(Json(json!({"restarting": true})))
}

async fn tunneld() -> R {
    Err(bad(
        "Not needed in the standalone app: it opens its own tunnel without administrator rights on iOS 17.4 and newer. \
         iOS 17.0–17.3 is not supported here; update the iPhone or use the browser version.",
    ))
}

#[derive(Deserialize)]
struct LinkIn {
    text: String,
}

async fn parse_link(Json(b): Json<LinkIn>) -> R {
    if b.text.len() > 4000 {
        return Err(bad("Link is too long"));
    }
    let client = gmaps_links::no_redirect_client();
    let mut parsed = gmaps_links::parse_any(&b.text, &client).await.map_err(bad)?;
    let mut first = true;
    for st in parsed.stops.iter_mut().filter(|s| s.lat.is_none()) {
        if !first {
            tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        }
        first = false;
        let res = routing::geocode(&st.query, 1).await.map_err(upstream)?;
        let r = res.first().ok_or(ApiError(404, format!("Could not find '{}' on the map", st.query), None))?;
        st.lat = r["lat"].as_f64();
        st.lon = r["lon"].as_f64();
        if st.name.is_empty() {
            st.name = r["name"].as_str().unwrap_or("").into();
        }
    }
    Ok(Json(serde_json::to_value(parsed).unwrap()))
}

async fn google_status(State(app): State<App>) -> R {
    Ok(Json(json!({"configured": app.store.google_key().is_some()})))
}

#[derive(Deserialize)]
struct TileIn {
    map_type: Option<String>,
    language: Option<String>,
    region: Option<String>,
}

async fn google_tile_session(State(app): State<App>, Json(b): Json<TileIn>) -> R {
    let key = app.store.google_key().ok_or(bad("Add your Google Maps API key in Settings first."))?;
    let s = routing::google_tile_session(
        &key,
        b.map_type.as_deref().unwrap_or("roadmap"),
        b.language.as_deref().unwrap_or("en-US"),
        b.region.as_deref().unwrap_or("US"),
    )
    .await
    .map_err(upstream)?;
    Ok(Json(json!({"session": s["session"], "expiry": s["expiry"], "key": key, "tile_size": s["tileWidth"]})))
}

#[derive(Deserialize)]
struct CopyQ {
    session: String,
    zoom: i64,
    north: f64,
    south: f64,
    east: f64,
    west: f64,
}

async fn google_copyright(State(app): State<App>, Query(q): Query<CopyQ>) -> R {
    let Some(key) = app.store.google_key() else { return Ok(Json(json!({"copyright": ""}))) };
    Ok(Json(json!({"copyright": routing::google_copyright(&key, &q.session, q.zoom, q.north, q.south, q.east, q.west).await})))
}

async fn store_get(State(app): State<App>) -> R {
    Ok(Json(app.store.load()))
}

async fn store_put(State(app): State<App>, Json(b): Json<Value>) -> R {
    Ok(Json(app.store.save(&b).map_err(bad)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let dir = std::env::temp_dir().join(format!("spoofer-test-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        AppState::new(Store::new(Some(dir.join("data.json"))), Updater::new(false))
    }

    fn route() -> RouteIn {
        serde_json::from_value(json!({
            "name": "Test",
            "waypoints": [{"lat": 51.5, "lon": -0.12}, {"lat": 51.501, "lon": -0.12, "dwell_s": 5}, {"lat": 51.502, "lon": -0.119, "speed_kmh": 10}],
            "legs": [{"mode": "straight", "cruise_kmh": 20}, {"mode": "straight", "ramp": "linear"}],
            "settings": {"default_cruise_kmh": 5, "accel_ms2": 1, "decel_ms2": 1},
            "alternatives": 2,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn build_reports_progress_in_order() {
        let seen: Arc<Mutex<Vec<(f64, String, f64)>>> = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let progress: Progress = Arc::new(move |p, m, n| s2.lock().unwrap().push((p, m.to_string(), n)));
        let v = build_route_core(app(), route(), progress).await.unwrap_or_else(|e| panic!("{}", e.1));
        let seen = seen.lock().unwrap();
        let msgs: Vec<&str> = seen.iter().map(|x| x.1.as_str()).collect();
        assert_eq!(msgs[0], "Checking 3 checkpoints");
        assert!(msgs.contains(&"Drawing a straight line · leg 2 of 2"));
        assert!(msgs.contains(&"Calculating the ETA"));
        assert!(seen.windows(2).all(|w| w[1].0 >= w[0].0) && seen.iter().all(|x| x.2 >= x.0));
        // straight legs have no alternatives, even when they are asked for
        assert_eq!(v["alternatives"], json!([]));
        assert_eq!(v["alternatives_requested"], json!(2));
        assert_eq!(v["option"]["label"], "A");
        let rows = v["preview"].as_array().unwrap();
        assert!(rows.iter().all(|r| r.as_array().unwrap().len() == 5));
        let last = rows.last().unwrap()[4].as_f64().unwrap();
        assert!((last - v["summary"]["distance_m"].as_f64().unwrap()).abs() < 0.2);
    }

    #[tokio::test]
    async fn hold_checkpoints_and_the_simulator_version() {
        let mut r = route();
        r.waypoints[1].hold = true;
        r.waypoints[1].dwell_s = 0.0;
        let quiet: Progress = Arc::new(|_, _, _| {});
        let v = build_route_core(app(), r, quiet).await.unwrap_or_else(|e| panic!("{}", e.1));
        assert_eq!(v["summary"]["holds"], 1);
        assert_eq!(crate::device::mock::SIMULATED_IOS, "27");
        let held: WaypointIn = serde_json::from_value(json!({"lat": 1.0, "lon": 2.0, "hold": true})).unwrap();
        assert!(held.hold && !serde_json::from_value::<WaypointIn>(json!({"lat": 1.0, "lon": 2.0})).unwrap().hold);
    }

    // ------------------------------------------------ several iPhones at once (mirrors)
    const MAIN: &str = "SIMULATED-0001";
    const SECOND: &str = "SIMULATED-0002";

    fn connect_in(udid: Option<&str>, connection: Option<&str>) -> Json<ConnectIn> {
        Json(ConnectIn { driver: Some("mock".into()), udid: udid.map(String::from), connection: connection.map(String::from) })
    }
    fn mirror_in(udid: &str, connection: Option<&str>) -> Json<MirrorIn> {
        Json(MirrorIn { udid: udid.into(), connection: connection.map(String::from) })
    }
    async fn two_phones() -> (App, Arc<Mutex<crate::device::mirror::Shared>>) {
        let a = app();
        let _ = connect(State(a.clone()), connect_in(Some(MAIN), None)).await.unwrap();
        let r = mirror_add(State(a.clone()), mirror_in(SECOND, None)).await.unwrap_or_else(|e| panic!("{}", e.1));
        assert_eq!(r.0["mirror"]["name"], "Simulated iPhone 2");
        assert_eq!(r.0["mirror"]["state"], "ok");
        let shared = a.devices.lock().await.mirrors[0].shared.clone();
        (a, shared)
    }
    async fn until(f: impl Fn() -> bool) -> bool {
        for _ in 0..300 {
            if f() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    }
    fn here(lat: f64, lon: f64) -> Json<LatLonIn> {
        Json(LatLonIn { lat, lon })
    }

    #[tokio::test]
    async fn mirror_follows_teleport_playback_and_stop() {
        let (a, m) = two_phones().await;
        let st = status(State(a.clone())).await.unwrap().0;
        assert_eq!(st["device"]["udid"], MAIN);
        assert_eq!(st["mirrors"][0]["udid"], SECOND);
        assert!(st["features"]["multi_device"].as_bool().unwrap() && st["features"]["wifi"].as_bool().unwrap());
        let _ = set_location(State(a.clone()), here(51.5, -0.12)).await.unwrap();
        assert!(until(|| m.lock().unwrap().location == Some((51.5, -0.12))).await);
        // a route played on the main phone moves the mirror along it too
        let start = (51.5, -0.12);
        let end = geo::destination(start, 90.0, 300.0);
        let s = crate::profile::ProfileSettings { default_cruise_kmh: 36.0, accel_ms2: 2.0, decel_ms2: 2.0, ..Default::default() };
        let w = [crate::profile::Waypoint::at(start), crate::profile::Waypoint::at(end)];
        let tl = Arc::new(crate::profile::build_timeline(&w, &[crate::profile::Leg::new(vec![start, end])], &s).unwrap());
        a.player.load(tl, "two".into()).await;
        a.player.set_options(Some(10.0), None, None, Some(0.2), None).unwrap();
        a.player.play().await.unwrap();
        assert!(until(|| a.player.status()["state"] == "finished").await);
        assert!(until(|| m.lock().unwrap().location.is_some_and(|p| geo::haversine_m(p, end) < 1.0)).await);
        let main_end = a.devices.lock().await.mock.location.unwrap();
        assert!(geo::haversine_m(main_end, end) < 1.0);
        assert!(m.lock().unwrap().history > 5, "it moved along the route, not just to the end");
        // Stop spoofing clears every phone
        let _ = clear_location(State(a.clone())).await.unwrap();
        assert!(until(|| m.lock().unwrap().location.is_none()).await);
        assert!(a.devices.lock().await.mock.location.is_none());
    }

    #[tokio::test]
    async fn a_slow_mirror_never_holds_up_the_main_phone() {
        let (a, m) = two_phones().await;
        m.lock().unwrap().delay_ms = 300;
        let t0 = std::time::Instant::now();
        for i in 0..6 {
            let _ = set_location(State(a.clone()), here(51.5 + i as f64 * 1e-4, -0.12)).await.unwrap();
        }
        assert!(t0.elapsed() < std::time::Duration::from_millis(1200), "six sends to a 0.3 s phone would take 1.8 s");
        let last = (51.5 + 5e-4, -0.12);
        let main = a.devices.lock().await.mock.location.unwrap();
        assert!((main.0 - last.0).abs() < 1e-9);
        // the mirror skips the positions it fell behind on and ends where the main phone is
        assert!(until(|| m.lock().unwrap().location.is_some_and(|p| (p.0 - last.0).abs() < 1e-9)).await);
        assert!(m.lock().unwrap().sent < 6);
    }

    #[tokio::test]
    async fn a_lost_mirror_is_marked_and_the_rest_keeps_going() {
        let (a, m) = two_phones().await;
        m.lock().unwrap().fail = true;
        let _ = set_location(State(a.clone()), here(51.5, -0.12)).await.unwrap();
        assert!(until(|| m.lock().unwrap().error.is_some()).await);
        let st = status(State(a.clone())).await.unwrap().0;
        assert_eq!(st["mirrors"][0]["state"], "lost");
        assert!(st["mirrors"][0]["error"].as_str().unwrap().contains("Lost the connection"));
        let _ = set_location(State(a.clone()), here(51.6, -0.12)).await.unwrap();
        assert_eq!(a.devices.lock().await.mock.location, Some((51.6, -0.12)));
        let r = mirror_remove(State(a.clone()), Path(SECOND.into()), Query(ClearQ { clear: None })).await.unwrap();
        assert_eq!(r.0["mirrors"], json!([]));
    }

    #[tokio::test]
    async fn removing_a_mirror_sends_it_back_to_its_real_location() {
        let (a, m) = two_phones().await;
        let _ = set_location(State(a.clone()), here(51.5, -0.12)).await.unwrap();
        assert!(until(|| m.lock().unwrap().location.is_some()).await);
        let _ = mirror_remove(State(a.clone()), Path(SECOND.into()), Query(ClearQ { clear: None })).await.unwrap();
        assert_eq!(m.lock().unwrap().location, None);
        assert_eq!(a.devices.lock().await.mock.location, Some((51.5, -0.12)), "the main phone keeps its position");
        let e = mirror_remove(State(a.clone()), Path(SECOND.into()), Query(ClearQ { clear: None })).await.unwrap_err();
        assert_eq!(e.0, 404);
    }

    #[tokio::test]
    async fn new_mirror_catches_up_and_rules() {
        let a = app();
        assert_eq!(mirror_add(State(a.clone()), mirror_in(SECOND, None)).await.unwrap_err().0, 409, "no main phone yet");
        let _ = connect(State(a.clone()), connect_in(Some(MAIN), None)).await.unwrap();
        let _ = set_location(State(a.clone()), here(51.5, -0.12)).await.unwrap();
        assert_eq!(mirror_add(State(a.clone()), mirror_in(MAIN, None)).await.unwrap_err().0, 409, "that's the main phone");
        let _ = mirror_add(State(a.clone()), mirror_in(SECOND, Some("usb"))).await.unwrap();
        let m = a.devices.lock().await.mirrors[0].shared.clone();
        assert!(until(|| m.lock().unwrap().location == Some((51.5, -0.12))).await, "caught up at once");
        assert_eq!(mirror_add(State(a.clone()), mirror_in(SECOND, None)).await.unwrap_err().0, 409, "already following");
        assert_eq!(mirror_add(State(a.clone()), mirror_in("SIMULATED-9999", None)).await.unwrap_err().0, 409);
        assert_eq!(mirror_add(State(a.clone()), mirror_in(SECOND, Some("bluetooth"))).await.unwrap_err().0, 400);
        // connecting the main phone to the mirrored one makes it the main phone instead
        let _ = connect(State(a.clone()), connect_in(Some(SECOND), None)).await.unwrap();
        let st = status(State(a.clone())).await.unwrap().0;
        assert_eq!(st["device"]["udid"], SECOND);
        assert_eq!(st["mirrors"], json!([]));
        // disconnecting ends the mirrors too
        let _ = mirror_add(State(a.clone()), mirror_in(MAIN, None)).await.unwrap();
        let _ = disconnect(State(a.clone())).await.unwrap();
        assert_eq!(status(State(a.clone())).await.unwrap().0["mirrors"], json!([]));
    }

    #[tokio::test]
    async fn wifi_tool_and_connection_field() {
        let a = app();
        let _ = connect(State(a.clone()), connect_in(None, Some("network"))).await.unwrap();
        let r = enable_wifi(State(a.clone()), Json(UdidIn { udid: None })).await.unwrap();
        assert!(r.0["message"].as_str().unwrap().starts_with("Simulator"));
        assert_eq!(connect(State(a.clone()), connect_in(None, Some("carrier-pigeon"))).await.unwrap_err().0, 400);
        assert_eq!(Via::parse(None), Some(Via::Auto));
        assert_eq!(Via::parse(Some("network")), Some(Via::Network));
        let list = a.devices.lock().await.list_devices(DriverKind::Mock).await.unwrap();
        assert_eq!(list.iter().map(|d| d["udid"].as_str().unwrap()).collect::<Vec<_>>(), [MAIN, SECOND]);
    }

    #[tokio::test]
    async fn bad_requests_are_rejected_before_routing() {
        let mut r = route();
        r.alternatives = 9;
        assert_eq!(check_route_in(&r).unwrap_err().0, 422);
        let mut r = route();
        r.legs.truncate(1);
        let quiet: Progress = Arc::new(|_, _, _| {});
        let e = build_route_core(app(), r, quiet).await.unwrap_err();
        assert_eq!((e.0, e.1.as_str()), (400, "Expected 2 legs, got 1"));
    }

    #[tokio::test]
    async fn screen_routes_with_the_simulator() {
        let a = app();
        let e = screen_input(State(a.clone()), Json(json!({"t": "tap", "x": 0.5, "y": 0.5}))).await.unwrap_err();
        assert_eq!(e.0, 409);
        let start = ScreenStartIn { driver: Some("mock".into()), udid: None, audio: true };
        let s = screen_start(State(a.clone()), Json(start)).await.unwrap_or_else(|e| panic!("{}", e.1)).0;
        assert_eq!((s["state"].as_str(), s["simulated"].as_bool()), (Some("on"), Some(true)));
        assert!(screen_input(State(a.clone()), Json(json!({"t": "text", "text": "hi"}))).await.is_ok());
        assert_eq!(screen_input(State(a.clone()), Json(json!({"t": "tap", "x": 2, "y": 0}))).await.unwrap_err().0, 400);
        assert_eq!(screen_screenshot(State(a.clone())).await.unwrap_err().0, 409);
        assert_eq!(screen_stop(State(a.clone())).await.unwrap_or_else(|e| panic!("{}", e.1)).0["state"], "off");
    }

    async fn mcp_rpc(a: &App, toolsets: Option<&str>, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        let q = McpQ { toolsets: toolsets.map(String::from) };
        let r = mcp(State(a.clone()), Query(q), axum::body::Bytes::from(body)).await;
        serde_json::from_slice::<Value>(&axum::body::to_bytes(r.into_body(), 1 << 24).await.unwrap()).unwrap()
    }

    /// A request as another program (or, with `from_app`, the app's window) sends it.
    async fn http(a: &App, method: &str, path: &str, body: Option<Value>, from_app: bool) -> (u16, Value) {
        let mut req = axum::http::Request::builder().method(method).uri(path).header(header::HOST, "127.0.0.1").header(header::CONTENT_TYPE, "application/json");
        if from_app {
            req = req.header(crate::agent::CLIENT_HEADER, "app");
        }
        let body = body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty);
        let res = tower::ServiceExt::oneshot(router(a.clone()), req.body(body).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        (status, serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 1 << 24).await.unwrap()).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn actions_without_mirroring_say_so_before_reading_the_screen() {
        // A real iPhone (not the simulator) and mirroring off: the answer is about control,
        // and the phone's developer services aren't even asked for the screen.
        let a = app();
        for (path, body) in [
            ("/api/ui/tap", json!({"selector": "Settings"})),
            ("/api/ui/type", json!({"text": "hi"})),
            ("/api/ui/scroll", json!({"direction": "down"})),
        ] {
            let (status, v) = http(&a, "POST", path, Some(body), true).await;
            assert_eq!((status, v["code"].as_str(), v["outcome"].as_str()), (409, Some("no_control"), Some("not_sent")), "{path}: {v}");
        }
        assert!(!a.services.started(), "the screen wasn't read");
    }

    #[tokio::test]
    async fn waiting_goes_on_through_failed_readings() {
        // A real iPhone that can't be read: the wait ends with met false, not with the error.
        let a = app();
        let (status, v) = http(&a, "POST", "/api/ui/wait_for", Some(json!({"selector": "General", "timeout_ms": 600})), true).await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(v["met"], false, "{v}");
        assert!(v["note"].as_str().unwrap().contains("The last reading of the screen failed"), "{v}");
        assert!(v["waited_ms"].as_u64().unwrap() < 3_000, "a reading doesn't outlast the limit by much: {v}");
    }

    #[tokio::test]
    async fn agents_are_logged_can_be_paused_and_wait_for_the_person() {
        let a = app();
        let call = |name: &'static str, args: Value| {
            let a = a.clone();
            async move { mcp_rpc(&a, None, "tools/call", json!({"name": name, "arguments": args})).await["result"].clone() }
        };
        let ok = |r: &Value| assert!(r["isError"].is_null(), "{r}");
        let last = |a: &App| a.agent.entries(1).pop().unwrap();
        ok(&call("device_connect", json!({"driver": "mock"})).await);
        let before = a.agent.entries(500).len();
        ok(&call("ui_tap", json!({"selector": "Settings"})).await);
        assert_eq!(a.agent.entries(500).len(), before + 1, "one entry per tool call, not one per request it makes");
        let e = last(&a);
        assert_eq!((e.source, e.tool.as_deref(), e.caption.as_str(), e.outcome), ("agent", Some("ui_tap"), "Tap “Settings”", "done"));
        assert_eq!((e.points.len(), e.changed.clone().unwrap()["app"].as_bool()), (1, Some(true)));
        call("ui_tap", json!({"selector": "Bluetooth"})).await;
        assert_eq!((last(&a).outcome, last(&a).code.as_deref()), ("not_sent", Some("not_found")));

        // Another program, straight to the API: logged as such. The app's own window: neither.
        let (status, v) = http(&a, "POST", "/api/ui/tap", Some(json!({"selector": "General"})), false).await;
        assert_eq!((status, v["outcome"].as_str()), (200, Some("done")), "{v}");
        let e = last(&a);
        assert_eq!((e.source, e.caption.as_str(), e.outcome), ("api", "Tap “General”", "done"));
        let n = a.agent.entries(500).len();
        assert_eq!(http(&a, "GET", "/api/ui/tree", None, true).await.0, 200);
        assert_eq!(a.agent.entries(500).len(), n);

        // Paused: agents can neither read nor touch; status, the log and the guide still answer.
        assert_eq!(http(&a, "POST", "/api/agent/pause", Some(json!({"paused": true})), true).await.1["paused"], true);
        let refused = call("ui_tap", json!({"selector": "Settings"})).await;
        let text = refused["content"][0]["text"].as_str().unwrap();
        assert!(refused["isError"].as_bool().unwrap() && text.contains("\"code\":\"paused\"") && text.contains("not_sent"), "{text}");
        assert_eq!((last(&a).outcome, last(&a).code.as_deref()), ("not_sent", Some("paused")));
        let st = call("device_status", json!({})).await;
        assert_eq!(st["structuredContent"]["agent"]["paused"], true, "{st}");
        let log = call("agent_activity", json!({"limit": 3})).await;
        assert_eq!(log["structuredContent"]["entries"].as_array().unwrap().len(), 3, "{log}");
        let (status, v) = http(&a, "GET", "/api/ui/tree", None, false).await;
        assert_eq!((status, v["code"].as_str()), (409, Some("paused")));
        assert_eq!(http(&a, "GET", "/api/ui/tree", None, true).await.0, 200, "the person's own window isn't paused");
        let stopped = ui_scroll(State(a.clone()), Json(json!({"direction": "down", "until": "Bluetooth"}))).await.unwrap_err();
        assert_eq!(stopped.2.unwrap()["code"], "paused", "a scroll stops before its next swipe");
        let waited = ui_wait_for(State(a.clone()), Json(json!({"selector": "Bluetooth"}))).await.unwrap();
        assert_eq!(waited.0["stopped"], "paused");
        http(&a, "POST", "/api/agent/pause", Some(json!({"paused": false})), true).await;
        assert!(last(&a).caption.starts_with("Resumed"));

        // The person is using the screen: touches wait, reads don't.
        a.agent.user_input(Some(true));
        let held = call("ui_tap", json!({"selector": "Settings"})).await;
        assert!(held["content"][0]["text"].as_str().unwrap().contains("user_active"), "{held}");
        ok(&call("ui_tree", json!({})).await);
        a.agent.forget_user();
        ok(&call("ui_tap", json!({"selector": "Settings"})).await);

        assert!(capture_name_ok("agent-activity-20261217-1200.json") && capture_name_ok("ax-20261217-120000-initial.bin"));
        let (status, v) = http(&a, "POST", "/api/ui/capture", None, true).await;
        assert_eq!(status, 409);
        assert!(v["detail"].as_str().unwrap().contains("simulator"), "{v}");
        http(&a, "POST", "/api/agent/clear", None, true).await;
        assert!(a.agent.entries(10).is_empty());
    }

    #[tokio::test]
    async fn reconnecting_mirroring_refuses_touches_without_sending_them() {
        let a = app();
        a.screen.start(true, None, false).await.unwrap();
        a.screen.test_state("reconnecting");
        let e = ui_send(&a, crate::screen::Input::Tap { x: 1, y: 1 }).await.unwrap_err();
        assert_eq!((e.0, e.2.unwrap()["code"].as_str().map(String::from)), (409, Some("reconnecting".to_string())));
        let r = mcp_rpc(&a, None, "tools/call", json!({"name": "screen_tap", "arguments": {"x": 0.5, "y": 0.5}})).await["result"].clone();
        assert!(r["content"][0]["text"].as_str().unwrap().contains("reconnecting"), "{r}");
        assert!(a.screen.sim_inputs().is_empty());
    }

    #[tokio::test]
    async fn mcp_opens_and_closes_apps_and_uses_the_clipboard() {
        let a = app();
        let call = |name: &'static str, args: Value| {
            let a = a.clone();
            async move { mcp_rpc(&a, None, "tools/call", json!({"name": name, "arguments": args})).await["result"].clone() }
        };
        let ok = |r: &Value| assert!(r["isError"].is_null(), "{r}");
        ok(&call("device_connect", json!({"driver": "mock"})).await);
        let apps = call("apps_list", json!({"all": true})).await;
        ok(&apps);
        assert!(apps["structuredContent"]["apps"].as_array().unwrap().iter().any(|x| x["bundle_id"] == "com.apple.Preferences" && x["kind"] == "system"));
        assert!(apps["structuredContent"]["apps"][0].get("path").is_none());
        let opened = call("apps_launch", json!({"app": "settings"})).await;
        ok(&opened);
        assert_eq!(opened["structuredContent"]["bundle_id"], "com.apple.Preferences");
        let unknown = call("apps_launch", json!({"app": "Nope"})).await;
        assert!(unknown["isError"].as_bool().unwrap() && unknown["content"][0]["text"].as_str().unwrap().contains("apps_list"));
        let closed = call("apps_terminate", json!({"app": "com.apple.Preferences"})).await;
        assert_eq!(closed["structuredContent"]["was_running"], true);
        assert_eq!(call("apps_terminate", json!({"app": "Settings"})).await["structuredContent"]["was_running"], false);

        let doctor = call("device_doctor", json!({})).await;
        assert_eq!((doctor["structuredContent"]["ok"].as_bool(), doctor["structuredContent"]["checks"].as_array().map(Vec::len)), (Some(true), Some(11)), "{doctor}");
        assert_eq!(call("device_clipboard_read", json!({})).await["structuredContent"]["kind"], "empty");
        ok(&call("device_clipboard_write", json!({"text": "héllo 👋"})).await);
        let clip = call("device_clipboard_read", json!({})).await;
        assert_eq!((clip["structuredContent"]["kind"].as_str(), clip["structuredContent"]["text"].as_str()), (Some("text"), Some("héllo 👋")));
        // no screen in the simulator, mirroring or not
        assert!(call("screen_screenshot", json!({})).await["isError"].as_bool().unwrap());

        // the HTTP API checks what it is sent
        let send = |method: &str, path: &str, body: Value| {
            let req = axum::http::Request::builder().method(method).uri(path).header(header::HOST, "127.0.0.1").header(header::CONTENT_TYPE, "application/json");
            let r = router(a.clone()).oneshot(req.body(Body::from(body.to_string())).unwrap());
            async move { r.await.unwrap().status() }
        };
        use tower::ServiceExt;
        assert_eq!(send("POST", "/api/clipboard", json!({"text": "a", "image": "b"})).await, StatusCode::BAD_REQUEST);
        assert_eq!(send("POST", "/api/clipboard", json!({"image": "aGVsbG8="})).await, StatusCode::BAD_REQUEST);
        assert_eq!(send("POST", "/api/apps/launch", json!({})).await, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn mcp_reads_and_drives_the_screen_by_element() {
        let a = app();
        let call = |name: &'static str, args: Value| {
            let a = a.clone();
            async move { mcp_rpc(&a, None, "tools/call", json!({"name": name, "arguments": args})).await["result"].clone() }
        };
        let ok = |r: &Value| assert!(r["isError"].is_null(), "{r}");
        ok(&call("device_connect", json!({"driver": "mock"})).await);
        let home = call("ui_tree", json!({})).await;
        ok(&home);
        assert!(home["structuredContent"]["app"]["name"].is_null(), "the Home Screen is the system's: {home}");
        let icons = home["structuredContent"]["elements"].as_array().unwrap();
        assert!(icons.iter().any(|e| e["label"] == "Settings" && e["x"].as_f64().is_some_and(|x| x > 0.0 && x < 1.0)));

        let opened = call("ui_tap", json!({"selector": "Settings"})).await;
        ok(&opened);
        let o = &opened["structuredContent"];
        assert_eq!((o["outcome"].as_str(), o["app_changed"].as_bool(), o["screen"]["app"]["name"].as_str()), (Some("done"), Some(true), Some("Settings")), "{o}");
        let general = call("ui_tap", json!({"selector": "label=General role=button"})).await;
        assert_eq!(general["structuredContent"]["screen_changed"], true);
        assert!(general["structuredContent"]["screen"]["elements"].as_array().unwrap().iter().any(|e| e["role"] == "header" && e["label"] == "General"));
        ok(&call("ui_tap", json!({"selector": "Settings", "read": false})).await); // the back button

        let many = call("ui_tap", json!({"selector": "role=button"})).await;
        let text = many["content"][0]["text"].as_str().unwrap();
        assert!(many["isError"].as_bool().unwrap() && text.contains("\"outcome\":\"not_sent\"") && text.contains("\"candidates\""), "{text}");
        let missing = call("ui_tap", json!({"selector": "Bluetooth"})).await;
        assert!(missing["content"][0]["text"].as_str().unwrap().contains("not_found"));

        ok(&call("ui_tap", json!({"selector": "Airplane Mode"})).await);
        let on = call("ui_find", json!({"selector": "role=switch value=1"})).await;
        assert_eq!(on["structuredContent"]["count"], 1, "{on}");
        let typed = call("ui_type", json!({"selector": "Search", "text": "Wi-Fi ✓"})).await;
        assert_eq!(typed["structuredContent"]["value"], "Wi-Fi ✓", "{typed}");
        assert_eq!(call("ui_wait_for", json!({"selector": "General"})).await["structuredContent"]["met"], true);
        let gone = call("ui_wait_for", json!({"selector": "Bluetooth", "timeout_ms": 500})).await;
        assert_eq!(gone["structuredContent"]["met"], false);
        let found = call("ui_scroll", json!({"direction": "down", "until": "Privacy & Security"})).await;
        assert_eq!((found["structuredContent"]["found"].as_bool(), found["structuredContent"]["scrolls"].as_u64()), (Some(true), Some(0)));
        let end = call("ui_scroll", json!({"direction": "down", "until": "Bluetooth"})).await;
        assert_eq!((end["structuredContent"]["found"].as_bool(), end["structuredContent"]["at_end"].as_bool()), (Some(false), Some(true)), "{end}");
        // The simulator's screen doesn't move: the end is called after two swipes that changed nothing, not one.
        assert_eq!(end["structuredContent"]["scrolls"], 2, "{end}");
        let identified = call("ui_find", json!({"selector": "id=com.apple.settings.wifi"})).await;
        assert_eq!(identified["structuredContent"]["matches"][0]["label"], "Wi-Fi, HomeNet");
    }

    #[tokio::test]
    async fn mcp_drives_location_and_mirroring() {
        let a = app();
        let rpc = |method: &'static str, params: Value| mcp_rpc(&a, None, method, params);
        let call = |name: &str, args: Value| rpc("tools/call", json!({"name": name, "arguments": args}));
        let init = rpc("initialize", json!({"protocolVersion": "2025-03-26"})).await;
        assert_eq!((init["result"]["protocolVersion"].as_str(), init["result"]["serverInfo"]["name"].as_str()), (Some("2025-03-26"), Some("idevbench")));
        assert_eq!(rpc("initialize", json!({"protocolVersion": "1999-01-01"})).await["result"]["protocolVersion"], MCP_VERSIONS[0]);
        let list = rpc("tools/list", json!({})).await;
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.len() >= 30, "{}", tools.len());
        let tap = tools.iter().find(|t| t["name"] == "screen_tap").expect("screen_tap");
        assert!(tap.get("call").is_none() && tap.get("aliases").is_none());
        assert_eq!(tap["inputSchema"]["required"], json!(["x", "y"]));
        assert!(tools.iter().all(|t| t["name"].as_str().unwrap().chars().all(|c| c.is_ascii_alphanumeric() || c == '_')));
        let note = mcp(State(a.clone()), Query(McpQ::default()), axum::body::Bytes::from(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)).await;
        assert_eq!(note.status(), StatusCode::ACCEPTED);
        assert_eq!(rpc("nope", json!({})).await["error"]["code"], -32601);

        assert!(call("screen_tap", json!({"x": 0.5, "y": 0.5})).await["result"]["isError"].as_bool().unwrap());
        for (name, args) in [
            ("device_connect", json!({"driver": "mock"})),
            ("location_set", json!({"lat": 48.8584, "lon": 2.2945})),
            ("screen_start", json!({"driver": "mock"})),
            ("screen_tap", json!({"x": 0.5, "y": 0.9})),
            ("screen_gesture", json!({"name": "app_switcher"})),
            ("screen_key", json!({"usage": 4, "command": true})),
            ("device_performance", json!({})),
            ("wait", json!({"ms": 1})),
            // the names from before the tools were grouped still work
            ("tap", json!({"x": 0.4, "y": 0.4})),
            ("set_location", json!({"lat": 48.8585, "lon": 2.2945})),
        ] {
            let r = call(name, args).await;
            assert!(r["result"]["isError"].is_null(), "{name}: {r}");
        }
        assert!(a.screen.sim_inputs().contains(&crate::screen::Input::Gesture("app_switcher")));
        let route = call("location_drive_route", json!({"waypoints": [{"lat": 51.5, "lon": -0.12}, {"lat": 51.501, "lon": -0.12}], "legs": [{"mode": "straight"}]})).await;
        let text: Value = serde_json::from_str(route["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(text["id"].is_string() && text["summary"].is_object(), "{route}");
        assert_eq!(route["result"]["structuredContent"], text);
        assert_eq!(a.player.status()["state"], "playing");
        let fav = call("location_favourites", json!({})).await;
        assert!(!fav["result"]["content"][0]["text"].as_str().unwrap().contains("settings"));
        let shot = call("screen_screenshot", json!({})).await;
        assert!(shot["result"]["isError"].as_bool().unwrap());
        assert_eq!(call("nope", json!({})).await["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn mcp_toolsets_choose_what_agents_see() {
        let a = app();
        let names = |v: Value| v["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let location = names(mcp_rpc(&a, Some("location"), "tools/list", json!({})).await);
        assert!(location.contains(&"location_set".to_string()) && location.contains(&"guide".to_string()) && location.contains(&"wait".to_string()));
        assert!(!location.iter().any(|n| n.starts_with("screen_")), "{location:?}");
        // Settings › AI agents, when the address names no toolsets
        a.store.save(&json!({"settings": {"mcp_toolsets": ["screen"]}})).unwrap();
        let screen = names(mcp_rpc(&a, None, "tools/list", json!({})).await);
        assert!(screen.contains(&"screen_tap".to_string()) && !screen.contains(&"location_set".to_string()));
        // a tool outside the chosen sets can still be called
        let r = mcp_rpc(&a, Some("screen"), "tools/call", json!({"name": "device_connect", "arguments": {"driver": "mock"}})).await;
        assert!(r["result"]["isError"].is_null(), "{r}");
    }

    #[test]
    fn mcp_tool_file_is_consistent() {
        let spec = mcp_spec();
        let mut seen = std::collections::HashSet::new();
        for t in spec["tools"].as_array().unwrap() {
            let set = t["toolset"].as_str().unwrap_or_else(|| panic!("{} has no toolset", t["name"]));
            assert!(spec["toolsets"][set].is_object(), "{} is in an unknown toolset {set}", t["name"]);
            for n in std::iter::once(&t["name"]).chain(t["aliases"].as_array().into_iter().flatten()) {
                assert!(seen.insert(n.as_str().unwrap().to_string()), "{n} is used twice");
            }
            let name = t["name"].as_str().unwrap();
            assert!(name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'), "{name}");
        }
    }

    #[tokio::test]
    async fn adds_itself_to_claude_desktop_keeping_other_settings() {
        let dir = std::env::temp_dir().join(format!("idevbench-claude-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("claude_desktop_config.json");
        std::fs::write(&file, r#"{"theme": "dark", "mcpServers": {"other": {"command": "x"}}}"#).unwrap();
        std::env::set_var("SPOOFER_CLAUDE_DESKTOP_DIR", &dir);
        let mut h = axum::http::HeaderMap::new();
        h.insert(header::HOST, "127.0.0.1:9123".parse().unwrap());
        let setup = mcp_setup(h.clone()).await.unwrap_or_else(|e| panic!("{}", e.1)).0;
        assert_eq!(setup["url"], "http://127.0.0.1:9123/mcp");
        assert_eq!(setup["args"], json!(["--mcp", "--port", "9123"]));
        let sets: Vec<&str> = setup["toolsets"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
        assert!(sets.contains(&"location") && sets.contains(&"screen") && !sets.contains(&"core"), "{sets:?}");
        let _ = mcp_claude_desktop(h).await.unwrap_or_else(|e| panic!("{}", e.1));
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        std::env::remove_var("SPOOFER_CLAUDE_DESKTOP_DIR");
        assert_eq!((cfg["theme"].as_str(), cfg["mcpServers"]["other"]["command"].as_str()), (Some("dark"), Some("x")));
        assert_eq!(cfg["mcpServers"]["idevbench"]["args"][0], "--mcp");
        let guide = mcp_run(&app(), &json!({"call": [["GUIDE"]]}), Default::default()).await.unwrap();
        assert!(guide[0]["text"].as_str().unwrap().contains("passcode"));
    }

    #[tokio::test]
    async fn screen_captures_go_to_the_chosen_folder() {
        let a = app();
        let dir = std::env::temp_dir().join(format!("idevbench-captures-{}", rand::random::<u64>()));
        a.store.save(&json!({"settings": {"capture_folder": dir.to_string_lossy()}})).unwrap();
        let save = |name: &str| screen_save(State(a.clone()), Query(SaveQ { name: name.into() }), axum::body::Bytes::from_static(b"png"));
        let first = save("shot.png").await.unwrap_or_else(|e| panic!("{}", e.1)).0;
        let second = save("shot.png").await.unwrap_or_else(|e| panic!("{}", e.1)).0;
        assert_eq!(std::fs::read(first["path"].as_str().unwrap()).unwrap(), b"png");
        assert!(second["path"].as_str().unwrap().ends_with("shot-1.png"));
        for bad_name in ["../x.png", "x.exe", ".png", "a/b.png"] {
            assert_eq!(save(bad_name).await.unwrap_err().0, 400, "{bad_name}");
        }
    }
}

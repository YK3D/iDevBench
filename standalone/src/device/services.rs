//! The iPhone's developer services that work without screen mirroring: screenshots, the apps
//! (list, open, close) and the clipboard.
//!
//! One thread per phone keeps a developer tunnel (iOS 17+: CoreDeviceProxy, a userspace TCP
//! stack, RSD) open while it is used, and closes it after a minute without requests. Each request
//! opens its own service connection on that tunnel, so a late answer to one request can't be
//! taken for the answer to the next. Like the location and mirroring sessions, the thread has its
//! own single-threaded runtime: the idevice futures are not `Send`.
//!
//! The clipboard rules (what can be read and put back, and what can't) follow iphone-cli's
//! measurements (github.com/HyunSeob/iphone-cli, MIT): items copied in an app only carry
//! promises, and reading those from a computer stalls the phone's clipboard for about a minute,
//! so they are never read.

use super::idev;
use crate::ax::{
    sub::{AxSub, ANSWER_AT_LEAST, READ_TIMEOUT, SECOND_PASS_WAIT},
    tree::{BuildOptions, Screen},
};
use idevice::{
    core_device::{
        AppListEntry, AppServiceClient, DataInclusionPolicy, ImageFormat, PasteboardPayload, PasteboardServiceClient, ScreenCaptureServiceClient,
        GENERAL_PASTEBOARD,
    },
    core_device_proxy::CoreDeviceProxy,
    dvt::{remote_server::RemoteServerClient, screenshot::ScreenshotClient},
    lockdown::LockdownClient,
    provider::{IdeviceProvider, RsdProvider},
    rsd::RsdHandshake,
    tcp::handle::AdapterHandle,
    IdeviceError, IdeviceService, ReadWrite, RsdService,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// The tunnel closes after this long without requests (the thread stays, ready to reopen it).
const IDLE: Duration = Duration::from_secs(60);
/// How long one request may take, connecting included.
const TIMEOUT: Duration = Duration::from_secs(60);
const SCREEN_CAPTURE: &str = "com.apple.coredevice.screencaptureservice";
const PASTEBOARD: &str = "com.apple.coredevice.pasteboardservice";

type Reply<T> = oneshot::Sender<Result<T, String>>;

/// An app on the phone, as `GET /api/apps` lists it.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct App {
    pub bundle_id: String,
    pub name: String,
    pub version: Option<String>,
    /// `system` (Apple's own), `developer` (installed from Xcode or a development profile) or `user`.
    pub kind: &'static str,
    #[serde(skip)]
    pub path: String,
}

impl From<AppListEntry> for App {
    fn from(a: AppListEntry) -> Self {
        let kind = if a.is_first_party { "system" } else if a.is_developer_app { "developer" } else { "user" };
        Self { bundle_id: a.bundle_identifier, name: a.name, version: a.version, kind, path: local_path(&a.path) }
    }
}

/// What the phone's clipboard holds, as far as it can be read without waiting on an app.
#[derive(Clone, Debug, PartialEq)]
pub enum Clip {
    Empty,
    Text(String),
    /// Kind of picture (`public.png`, `public.jpeg`, `public.tiff`) and its bytes.
    Image(String, Vec<u8>),
    /// Copied in an app (rich text, an app's own format): left unread, see the module notes.
    AppContent,
    /// No answer, or something not understood.
    Unknown,
}

/// Kinds of data the clipboard service holds itself; anything else is promised by an app.
const SERVICE_KINDS: [&str; 6] = ["public.utf8-plain-text", "public.plain-text", "public.text", "public.png", "public.jpeg", "public.tiff"];
const IMAGE_KINDS: [&str; 3] = ["public.png", "public.jpeg", "public.tiff"];

pub enum Job {
    /// Opens the tunnel if needed: whether the developer services answer.
    Ping(Reply<()>),
    Screenshot(Reply<Vec<u8>>),
    Apps { all: bool, reply: Reply<Vec<App>> },
    Launch { app: String, arguments: Vec<String>, environment: BTreeMap<String, String>, restart: bool, reply: Reply<(String, u32)> },
    Terminate { app: String, reply: Reply<(String, Vec<u32>)> },
    ClipboardGet(Reply<Clip>),
    ClipboardSet(Clip, Reply<()>),
    /// The screen's elements. `fresh`: a new reading (else one at most `max_age` old will do).
    Ui { fresh: bool, full: bool, offscreen: bool, reply: Reply<Screen> },
    /// A fresh full reading of the screen as the phone sent it: (first pass, second pass).
    UiRaw(Reply<(Option<Arc<Vec<u8>>>, Option<Arc<Vec<u8>>>)>),
}

impl Job {
    fn fail(self, e: String) {
        match self {
            Job::Ping(r) => drop(r.send(Err(e))),
            Job::Screenshot(r) => drop(r.send(Err(e))),
            Job::Apps { reply, .. } => drop(reply.send(Err(e))),
            Job::Launch { reply, .. } => drop(reply.send(Err(e))),
            Job::Terminate { reply, .. } => drop(reply.send(Err(e))),
            Job::ClipboardGet(r) => drop(r.send(Err(e))),
            Job::ClipboardSet(_, r) => drop(r.send(Err(e))),
            Job::Ui { reply, .. } => drop(reply.send(Err(e))),
            Job::UiRaw(r) => drop(r.send(Err(e))),
        }
    }
}

struct Worker {
    udid: Option<String>,
    tx: mpsc::UnboundedSender<Job>,
}

/// The services of the phone the app works with (one worker at a time).
#[derive(Default)]
pub struct Services {
    worker: Mutex<Option<Worker>>,
}

impl Services {
    /// Runs one request on the phone `udid` (the first one found when `None`).
    pub async fn call<T>(&self, udid: Option<String>, make: impl FnOnce(Reply<T>) -> Job) -> Result<T, String> {
        let (tx, rx) = oneshot::channel();
        let job = make(tx);
        let sender = {
            let mut w = self.worker.lock().unwrap();
            let usable = w.as_ref().is_some_and(|w| w.udid == udid && !w.tx.is_closed());
            if !usable {
                *w = Some(Worker { udid: udid.clone(), tx: spawn(udid.clone())? });
            }
            w.as_ref().map(|w| w.tx.clone()).ok_or("The device services could not start.")?
        };
        sender.send(job).map_err(|_| "The connection to the iPhone ended. Try again.".to_string())?;
        tokio::time::timeout(TIMEOUT, rx)
            .await
            .map_err(|_| "The iPhone did not answer.".to_string())?
            .map_err(|_| "The connection to the iPhone ended. Try again.".to_string())?
    }

    pub async fn ping(&self, udid: Option<String>) -> Result<(), String> {
        self.call(udid, Job::Ping).await
    }

    pub async fn screenshot(&self, udid: Option<String>) -> Result<Vec<u8>, String> {
        self.call(udid, Job::Screenshot).await
    }

    pub async fn ui(&self, udid: Option<String>, fresh: bool, full: bool, offscreen: bool) -> Result<Screen, String> {
        self.call(udid, |reply| Job::Ui { fresh, full, offscreen, reply }).await
    }

    /// Reads the screen afresh and answers the phone's own data for it (both passes).
    pub async fn ui_raw(&self, udid: Option<String>) -> Result<(Option<Arc<Vec<u8>>>, Option<Arc<Vec<u8>>>), String> {
        self.call(udid, Job::UiRaw).await
    }

    pub async fn apps(&self, udid: Option<String>, all: bool) -> Result<Vec<App>, String> {
        self.call(udid, |reply| Job::Apps { all, reply }).await
    }
}

fn spawn(udid: Option<String>) -> Result<mpsc::UnboundedSender<Job>, String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("iphone-services".into())
        .spawn(move || match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            // The screen reader runs as a local task beside the requests.
            Ok(rt) => tokio::task::LocalSet::new().block_on(&rt, worker(udid, rx)),
            Err(e) => tracing::warn!("device services thread: {e}"),
        })
        .map_err(|e| format!("Could not start the device services thread: {e}"))?;
    Ok(tx)
}

async fn worker(udid: Option<String>, mut rx: mpsc::UnboundedReceiver<Job>) {
    let mut conn: Option<Conn> = None;
    loop {
        let job = match tokio::time::timeout(IDLE, rx.recv()).await {
            Ok(Some(job)) => job,
            Ok(None) => break,
            Err(_) => {
                conn = None; // idle: close the tunnel
                continue;
            }
        };
        if conn.is_none() {
            match Conn::open(udid.as_deref()).await {
                Ok(c) => conn = Some(c),
                Err(e) => {
                    job.fail(e);
                    continue;
                }
            }
        }
        let Some(c) = conn.as_mut() else { continue };
        if !c.run(job).await {
            conn = None; // the tunnel failed: open a new one for the next request
        }
    }
}

/// A failure, and whether the tunnel should be opened again for the next request.
struct Fail {
    message: String,
    reset: bool,
}

impl From<IdeviceError> for Fail {
    fn from(e: IdeviceError) -> Self {
        Fail { message: idev::friendly(&e), reset: true }
    }
}

fn mine(message: impl Into<String>) -> Fail {
    Fail { message: message.into(), reset: false }
}

struct Conn {
    adapter: AdapterHandle,
    hs: RsdHandshake,
    /// The connection to the screen-reading service, opened on the first reading.
    ax: Option<AxSub>,
}

impl Conn {
    async fn open(udid: Option<&str>) -> Result<Conn, String> {
        let fr = |e: IdeviceError| idev::friendly(&e);
        let (provider, _) = idev::find_device(udid, crate::device::Via::Auto).await?;
        idev::ensure_paired(&provider).await?;
        let pairing = provider.get_pairing_file().await.map_err(fr)?;
        let mut ld = LockdownClient::connect(&provider).await.map_err(fr)?;
        ld.start_session(&pairing).await.map_err(fr)?;
        let version = ld.get_value(Some("ProductVersion"), None).await.ok().and_then(|v| v.as_string().map(String::from)).unwrap_or_default();
        let chip = ld.get_value(Some("UniqueChipID"), None).await.ok().and_then(|v| v.as_unsigned_integer());
        drop(ld);
        if idev::major(&version) < 17 {
            return Err(format!("This needs iOS 17 or newer. This iPhone has iOS {version}."));
        }
        // The developer services live on the Developer Disk Image; a failed mount shows up below.
        let ddi = idev::ensure_ddi(&provider, &version, chip).await.err();
        let proxy = CoreDeviceProxy::connect(&provider).await.map_err(fr)?;
        let rsd_port = proxy.tunnel_info().server_rsd_port;
        let mut adapter = proxy.create_software_tunnel().map_err(fr)?.to_async_handle();
        let rsd = adapter.connect(rsd_port).await.map_err(|e| match &ddi {
            Some(d) => format!("Could not open the developer tunnel: {e}. {d}"),
            None => format!("Could not open the developer tunnel: {e}"),
        })?;
        let hs = RsdHandshake::new(rsd).await.map_err(fr)?;
        Ok(Conn { adapter, hs, ax: None })
    }

    /// Runs one job; false when the tunnel should be opened again.
    async fn run(&mut self, job: Job) -> bool {
        fn answer<T>(reply: Reply<T>, r: Result<T, Fail>) -> bool {
            let reset = r.as_ref().err().is_some_and(|f| f.reset);
            let _ = reply.send(r.map_err(|f| f.message));
            !reset
        }
        match job {
            Job::Ping(r) => answer(r, Ok(())),
            Job::Screenshot(r) => {
                let shot = self.screenshot().await;
                answer(r, shot)
            }
            Job::Apps { all, reply } => {
                let apps = self.apps(all).await;
                answer(reply, apps)
            }
            Job::Launch { app, arguments, environment, restart, reply } => {
                let launched = self.launch(&app, &arguments, &environment, restart).await;
                answer(reply, launched)
            }
            Job::Terminate { app, reply } => {
                let stopped = self.terminate(&app).await;
                answer(reply, stopped)
            }
            Job::ClipboardGet(r) => {
                let port = self.port(PASTEBOARD);
                let clip = match port {
                    Ok(p) => Ok(peek(&self.adapter, p).await),
                    Err(e) => Err(e),
                };
                answer(r, clip)
            }
            Job::Ui { fresh, full, offscreen, reply } => {
                let screen = self.read_ui(fresh, full, offscreen).await;
                answer(reply, screen)
            }
            Job::UiRaw(reply) => {
                let raw = self.read_ui(true, true, true).await.map(|_| self.ax.as_ref().map(AxSub::raw).unwrap_or_default());
                answer(reply, raw)
            }
            Job::ClipboardSet(clip, r) => {
                let set = match self.port(PASTEBOARD) {
                    Ok(p) => set_clip(&self.adapter, p, &clip).await.map_err(mine),
                    Err(e) => Err(e),
                };
                answer(r, set)
            }
        }
    }

    /// Reads the screen's elements: a new reading, or (`fresh` false) the latest one if it is
    /// under 1.5 s old. `full` waits for the second pass, which adds identifiers and hints.
    async fn read_ui(&mut self, fresh: bool, full: bool, offscreen: bool) -> Result<Screen, Fail> {
        let opts = BuildOptions { include_offscreen: offscreen, raw: false };
        for attempt in 0..2 {
            if self.ax.as_ref().is_none_or(AxSub::is_closed) {
                self.ax = None;
                let sub = AxSub::open(&mut self.adapter, &self.hs).await.map_err(|e| mine(format!("Could not open the iPhone's screen reader: {e:#}")))?;
                self.ax = Some(sub);
            }
            let Some(ax) = self.ax.as_mut() else { continue };
            let cached = (!fresh).then(|| ax.latest()).flatten().filter(|(_, _, age)| *age <= Duration::from_millis(1500));
            let got = match cached {
                Some((seq, dump, _)) => Some((seq, dump)),
                None => {
                    let at = ax.request().map_err(|e| mine(format!("{e:#}")))?;
                    ax.wait_arrived(at + ANSWER_AT_LEAST, READ_TIMEOUT).await
                }
            };
            let Some((seq, dump)) = got else {
                if ax.is_closed() && attempt == 0 {
                    continue; // the connection dropped: open a new one once
                }
                let (empty, unparsed) = ax.counts();
                return Err(mine(if empty > 0 {
                    "The iPhone sent no elements for this screen. It may be locked, or the screen has none (games, video, camera): use a screenshot instead."
                } else if unparsed > 0 {
                    "The iPhone's answer about the screen wasn't understood. Try again."
                } else {
                    "The iPhone did not describe its screen in time. Try again; if it keeps happening, unlock the iPhone."
                }));
            };
            let dump = if full { ax.wait_full(seq, SECOND_PASS_WAIT).await.unwrap_or(dump) } else { dump };
            return Ok(Screen::build(&dump, opts));
        }
        Err(mine("The connection to the iPhone's screen reader keeps closing. Try again."))
    }

    fn port(&self, service: &str) -> Result<u16, Fail> {
        self.hs.services.get(service).map(|s| s.port).ok_or_else(|| mine(format!("This iPhone has no {service} (it needs a newer iOS).")))
    }

    async fn screenshot(&mut self) -> Result<Vec<u8>, Fail> {
        // iOS 27's screen capture service, else the older instruments screenshot.
        if self.hs.services.contains_key(SCREEN_CAPTURE) {
            let mut c = ScreenCaptureServiceClient::connect_rsd(&mut self.adapter, &mut self.hs).await?;
            if let Ok(png) = c.take_screenshot(None, ImageFormat::Png).await {
                return Ok(png);
            }
        }
        let mut rs = RemoteServerClient::connect_rsd(&mut self.adapter, &mut self.hs).await?;
        rs.read_message(0).await?;
        let mut shot = ScreenshotClient::new(&mut rs).await?;
        Ok(shot.take_screenshot().await?)
    }

    async fn app_service(&mut self) -> Result<AppServiceClient<Box<dyn ReadWrite>>, Fail> {
        Ok(AppServiceClient::connect_rsd(&mut self.adapter, &mut self.hs).await?)
    }

    async fn apps(&mut self, all: bool) -> Result<Vec<App>, Fail> {
        let mut s = self.app_service().await?;
        let mut apps: Vec<App> = s.list_apps(false, true, all, false, true).await?.into_iter().map(App::from).collect();
        apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(apps)
    }

    async fn launch(&mut self, app: &str, arguments: &[String], environment: &BTreeMap<String, String>, restart: bool) -> Result<(String, u32), Fail> {
        let apps = self.apps(true).await?;
        let bundle = resolve_app(&apps, app).map_err(mine)?.bundle_id.clone();
        let env: plist::Dictionary = environment.iter().map(|(k, v)| (k.clone(), plist::Value::String(v.clone()))).collect();
        let args: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let mut s = self.app_service().await?;
        // Launch arguments and variables only reach a new process, so either one restarts the app.
        let restart = restart || !arguments.is_empty() || !environment.is_empty();
        let r = s.launch_application(&bundle, &args, restart, false, Some(env), None, None).await.map_err(|e| match e {
            IdeviceError::DeviceLocked | IdeviceError::PasswordProtected => Fail::from(e),
            other => mine(format!("Could not open {bundle}: {}", idev::friendly(&other))),
        })?;
        Ok((bundle, r.pid))
    }

    async fn terminate(&mut self, app: &str) -> Result<(String, Vec<u32>), Fail> {
        let apps = self.apps(true).await?;
        let found = resolve_app(&apps, app).map_err(mine)?.clone();
        let mut s = self.app_service().await?;
        let procs = s.list_processes().await?;
        let pids: Vec<u32> = procs
            .iter()
            .filter(|p| p.executable_url.as_ref().is_some_and(|u| inside(&found.path, &local_path(&u.relative))))
            .map(|p| p.pid)
            .collect();
        for &pid in &pids {
            s.send_signal(pid, 9).await?; // SIGKILL, as Xcode's Stop does
        }
        Ok((found.bundle_id, pids))
    }
}

/// An app by bundle id, or by the name the phone shows (ignoring case). Several apps with
/// that name, or none, is an error that lists what there is.
pub fn resolve_app<'a>(apps: &'a [App], wanted: &str) -> Result<&'a App, String> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return Err("Name the app: its bundle id (com.apple.Preferences) or the name on the Home Screen.".into());
    }
    if let Some(a) = apps.iter().find(|a| a.bundle_id == wanted) {
        return Ok(a);
    }
    let by_name: Vec<&App> = apps.iter().filter(|a| a.name.eq_ignore_ascii_case(wanted)).collect();
    match by_name.as_slice() {
        [one] => Ok(one),
        [] => {
            let close: Vec<String> = apps
                .iter()
                .filter(|a| a.name.to_lowercase().contains(&wanted.to_lowercase()) || a.bundle_id.to_lowercase().contains(&wanted.to_lowercase()))
                .take(8)
                .map(|a| format!("{} ({})", a.name, a.bundle_id))
                .collect();
            Err(if close.is_empty() {
                format!("No app called '{wanted}' is installed. apps_list shows the installed apps.")
            } else {
                format!("No app called exactly '{wanted}'. Did you mean: {}?", close.join(", "))
            })
        }
        many => Err(format!(
            "Several apps are called '{wanted}': {}. Use the bundle id.",
            many.iter().map(|a| a.bundle_id.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// A path from the phone as a plain path: no `file://`, no percent escapes, no trailing slash
/// and no `/private` in front (the phone reports both forms).
pub fn local_path(s: &str) -> String {
    let s = s.strip_prefix("file://").unwrap_or(s);
    let s = percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned();
    let s = s.trim_end_matches('/');
    s.strip_prefix("/private").unwrap_or(s).to_string()
}

/// Whether `file` lies in the app bundle at `bundle` (both already `local_path`s).
fn inside(bundle: &str, file: &str) -> bool {
    !bundle.is_empty() && file.strip_prefix(bundle).is_some_and(|rest| rest.starts_with('/'))
}

async fn pasteboard(adapter: &AdapterHandle, port: u16) -> Result<PasteboardServiceClient<Box<dyn ReadWrite>>, String> {
    let mut adapter = adapter.clone();
    let open = async {
        let stream = adapter.connect_to_service_port(port).await?;
        PasteboardServiceClient::from_stream(stream).await
    };
    match tokio::time::timeout(Duration::from_secs(8), open).await {
        Ok(Ok(c)) => Ok(c),
        Ok(Err(e)) => Err(format!("The iPhone's clipboard did not answer: {}", idev::friendly(&e))),
        Err(_) => Err("The iPhone's clipboard did not answer.".into()),
    }
}

/// What the clipboard holds. Bytes are fetched only for the kinds the service holds itself.
pub async fn peek(adapter: &AdapterHandle, port: u16) -> Clip {
    let Ok(mut clip) = pasteboard(adapter, port).await else { return Clip::Unknown };
    let pulled = tokio::time::timeout(Duration::from_secs(8), clip.get_with_policy(GENERAL_PASTEBOARD, DataInclusionPolicy::AllPromised)).await;
    let Ok(Ok(snap)) = pulled else { return Clip::Unknown };
    let Some(item) = snap.items.first() else { return Clip::Empty };
    if snap.items.iter().any(|i| i.types.iter().any(|t| !SERVICE_KINDS.contains(&t.as_str()))) {
        return Clip::AppContent;
    }
    for kind in SERVICE_KINDS {
        let Some(entry) = item.data.iter().find(|e| e.uti == kind) else { continue };
        let bytes = match &entry.payload {
            PasteboardPayload::Inline(b) => Some(b.clone()),
            PasteboardPayload::Promised { .. } => match tokio::time::timeout(Duration::from_secs(2), clip.resolve(GENERAL_PASTEBOARD, item.index as i64, kind)).await {
                Ok(Ok(b)) => b,
                Ok(Err(_)) => None,
                Err(_) => return Clip::Unknown, // whatever holds it up may hold up the service too
            },
            PasteboardPayload::Error(_) => None,
        };
        let Some(bytes) = bytes else { continue };
        if IMAGE_KINDS.contains(&kind) {
            return Clip::Image(kind.to_string(), bytes);
        }
        if let Ok(text) = String::from_utf8(bytes) {
            return Clip::Text(text);
        }
    }
    Clip::Unknown
}

/// Puts text or a picture on the clipboard (`Clip::Empty` empties it).
pub async fn set_clip(adapter: &AdapterHandle, port: u16, what: &Clip) -> Result<(), String> {
    let mut clip = pasteboard(adapter, port).await?;
    let sent = match what {
        Clip::Text(t) => tokio::time::timeout(Duration::from_secs(8), clip.set_text(t, GENERAL_PASTEBOARD)).await,
        Clip::Image(kind, bytes) => tokio::time::timeout(Duration::from_secs(8), clip.set_image(bytes, kind, GENERAL_PASTEBOARD)).await,
        Clip::Empty => tokio::time::timeout(Duration::from_secs(8), clip.set_text("", GENERAL_PASTEBOARD)).await,
        Clip::AppContent | Clip::Unknown => return Err("Only text or a picture can be put on the clipboard.".into()),
    };
    match sent {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("Could not set the iPhone's clipboard: {}", idev::friendly(&e))),
        Err(_) => Err("The iPhone's clipboard did not answer.".into()),
    }
}

/// After a paste of `typed`: puts back what the clipboard held before, if it still holds the
/// pasted text (the user may have copied something else meanwhile). True when the clipboard is
/// known to hold what it held before.
pub async fn restore_clip(adapter: &AdapterHandle, port: u16, before: &Clip, typed: &str) -> bool {
    tokio::time::sleep(Duration::from_millis(150)).await; // let the paste read it first
    if peek(adapter, port).await != Clip::Text(typed.to_string()) {
        return false;
    }
    match before {
        Clip::Text(_) | Clip::Image(..) => set_clip(adapter, port, before).await.is_ok(),
        // Empty, or unreadable and so lost: either way the typed text doesn't stay behind.
        _ => {
            let _ = set_clip(adapter, port, &Clip::Empty).await;
            matches!(before, Clip::Empty)
        }
    }
}

/// The simulator's phone: a few apps that can be opened and closed, a clipboard, and screens
/// made of elements (see `crate::ui::sim_screen`) that respond to taps and typing.
#[derive(Default)]
pub struct SimPhone {
    pub front: Mutex<Option<String>>,
    pub running: Mutex<Vec<String>>,
    pub clipboard: Mutex<Option<String>>,
    /// The page of the app in front ("" its first page, "general", "search").
    pub page: Mutex<String>,
    pub airplane: Mutex<bool>,
    pub search: Mutex<String>,
}

impl SimPhone {
    /// What the simulated screen shows now.
    pub fn screen(&self) -> Screen {
        let front = self.front.lock().unwrap().clone();
        let apps = Self::apps();
        let app = front.as_ref().and_then(|id| apps.iter().find(|a| &a.bundle_id == id));
        let page = self.page.lock().unwrap().clone();
        crate::ui::sim_screen(app.map(|a| (a.bundle_id.as_str(), a.name.as_str())), &page, *self.airplane.lock().unwrap(), &self.search.lock().unwrap())
    }

    /// A tap on `el` of the simulated screen.
    pub fn press(&self, el: &crate::ax::tree::Element) {
        let front = self.front.lock().unwrap().clone();
        match (front.is_some(), el.id.as_str()) {
            (false, id) if id.starts_with("icon") => {
                if let Some(name) = &el.label {
                    let _ = self.launch(name);
                }
            }
            (true, "general") => *self.page.lock().unwrap() = "general".into(),
            (true, "back") => self.page.lock().unwrap().clear(),
            (true, "search") => *self.page.lock().unwrap() = "search".into(),
            (true, "airplane") => {
                let mut on = self.airplane.lock().unwrap();
                *on = !*on;
            }
            (true, "done") => self.home(),
            _ => {}
        }
    }

    /// Typing goes into the search field when it is focused.
    pub fn type_text(&self, text: &str) {
        if self.front.lock().unwrap().is_some() && *self.page.lock().unwrap() == "search" {
            self.search.lock().unwrap().push_str(text);
        }
    }

    /// Back to the Home Screen (the app keeps running).
    pub fn home(&self) {
        *self.front.lock().unwrap() = None;
        self.page.lock().unwrap().clear();
    }

    pub fn apps() -> Vec<App> {
        [
            ("com.apple.mobilesafari", "Safari"),
            ("com.apple.Maps", "Maps"),
            ("com.apple.Preferences", "Settings"),
            ("com.apple.mobilenotes", "Notes"),
            ("com.apple.findmy", "Find My"),
            ("com.example.demo", "Demo App"),
        ]
        .into_iter()
        .map(|(id, name)| App {
            bundle_id: id.into(),
            name: name.into(),
            version: Some("1.0".into()),
            kind: if id.starts_with("com.apple.") { "system" } else { "developer" },
            path: format!("/Applications/{name}.app"),
        })
        .collect()
    }

    pub fn launch(&self, app: &str) -> Result<(String, u32), String> {
        let apps = Self::apps();
        let id = resolve_app(&apps, app)?.bundle_id.clone();
        let mut running = self.running.lock().unwrap();
        if !running.contains(&id) {
            running.push(id.clone());
        }
        *self.front.lock().unwrap() = Some(id.clone());
        self.page.lock().unwrap().clear();
        let pid = 500 + running.iter().position(|r| *r == id).unwrap_or(0) as u32;
        Ok((id, pid))
    }

    pub fn terminate(&self, app: &str) -> Result<(String, Vec<u32>), String> {
        let apps = Self::apps();
        let id = resolve_app(&apps, app)?.bundle_id.clone();
        let mut running = self.running.lock().unwrap();
        let pids = match running.iter().position(|r| *r == id) {
            Some(i) => {
                running.remove(i);
                vec![500 + i as u32]
            }
            None => vec![],
        };
        let mut front = self.front.lock().unwrap();
        if front.as_deref() == Some(id.as_str()) {
            *front = None;
        }
        Ok((id, pids))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str) -> App {
        App { bundle_id: id.into(), name: name.into(), version: None, kind: "user", path: format!("/var/containers/Bundle/Application/X/{name}.app") }
    }

    #[test]
    fn finds_apps_by_bundle_id_or_name() {
        let apps = vec![app("com.apple.Preferences", "Settings"), app("com.a.notes", "Notes"), app("com.b.notes", "Notes"), app("com.c.maps", "Maps Pro")];
        assert_eq!(resolve_app(&apps, "com.apple.Preferences").unwrap().name, "Settings");
        assert_eq!(resolve_app(&apps, "settings").unwrap().bundle_id, "com.apple.Preferences");
        assert!(resolve_app(&apps, "Notes").unwrap_err().contains("com.a.notes, com.b.notes"));
        assert!(resolve_app(&apps, "maps").unwrap_err().contains("Maps Pro (com.c.maps)"));
        assert!(resolve_app(&apps, "Calculator").unwrap_err().contains("apps_list"));
        assert!(resolve_app(&apps, " ").is_err());
    }

    #[test]
    fn matches_processes_to_their_app() {
        assert_eq!(local_path("file:///Applications/%EB%A9%94%EB%AA%A8.app/"), "/Applications/메모.app");
        assert_eq!(local_path("/private/var/containers/Bundle/Application/A/Foo.app"), "/var/containers/Bundle/Application/A/Foo.app");
        let bundle = local_path("file:///private/var/containers/Bundle/Application/A/Foo.app/");
        assert!(inside(&bundle, &local_path("/var/containers/Bundle/Application/A/Foo.app/Foo")));
        assert!(inside(&bundle, &local_path("file:///private/var/containers/Bundle/Application/A/Foo.app/PlugIns/W.appex/W")));
        assert!(!inside(&bundle, &local_path("/var/containers/Bundle/Application/A/Foo.appX/Foo")));
        assert!(!inside("", "/x"));
    }

    #[test]
    fn simulator_opens_and_closes_apps() {
        let p = SimPhone::default();
        let (id, pid) = p.launch("Settings").unwrap();
        assert_eq!((id.as_str(), pid), ("com.apple.Preferences", 500));
        assert_eq!(p.front.lock().unwrap().as_deref(), Some("com.apple.Preferences"));
        assert_eq!(p.terminate("com.apple.Preferences").unwrap().1, vec![500]);
        assert_eq!(p.terminate("Settings").unwrap().1, Vec::<u32>::new());
        assert!(p.front.lock().unwrap().is_none());
        assert!(p.launch("Nope").is_err());
    }
}

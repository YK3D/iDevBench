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
    provider::{IdeviceProvider, RsdProvider, UsbmuxdProvider},
    rsd::RsdHandshake,
    tcp::handle::AdapterHandle,
    IdeviceError, IdeviceService, ReadWrite, RsdService,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// The tunnel closes after this long without requests (the thread stays, ready to reopen it).
const IDLE: Duration = Duration::from_secs(60);
/// How long a caller waits for its answer, its turn in the queue included.
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long one request may take on the worker, connecting included. Past it the tunnel is
/// closed, which ends whatever was stuck on it, and the next request opens a new one.
const JOB_LIMIT: Duration = Duration::from_secs(45);
const SCREEN_CAPTURE: &str = "com.apple.coredevice.screencaptureservice";
const PASTEBOARD: &str = "com.apple.coredevice.pasteboardservice";
pub const STUCK: &str = "The iPhone's developer services didn't answer in time, so the connection to them was started over. \
                         Try again; if it keeps happening, unplug the iPhone and plug it back in.";
const NO_ANSWER: &str = "The iPhone's developer services did not answer, so the connection to them was started over. Try again.";
const LOCKED: &str = "The iPhone is locked (Lock Screen), so its screen can't be read. Ask the person to unlock it; \
                      don't enter a passcode they haven't given you.";

/// How the phone's screen reader has been answering, across connections (it is the phone's).
#[derive(Default)]
struct AxHealth {
    /// The last reading got no tree.
    failed_last: bool,
    restarted_at: Option<std::time::Instant>,
    /// The last restart was followed by another failed reading.
    restart_unhelpful: bool,
    /// The last attempt to restart it failed (the app service didn't answer either).
    restart_failed: bool,
}

impl AxHealth {
    fn read(&mut self, ok: bool, restarted: bool) {
        self.failed_last = !ok;
        if ok {
            self.restart_unhelpful = false;
            self.restart_failed = false;
        } else if restarted {
            self.restart_unhelpful = true;
        }
    }
}

static AX_HEALTH: Mutex<AxHealth> = Mutex::new(AxHealth { failed_last: false, restarted_at: None, restart_unhelpful: false, restart_failed: false });
/// The phone's screen reader is not ended more often than this.
const AX_RESTART_GAP: Duration = Duration::from_secs(120);

/// Whether to end the phone's screen reader after a reading that got no tree: only on an
/// unlocked phone (a locked one answers little, rightly), only when it failed twice in a row or
/// sent several empty answers (one slow screen is normal), at most every 2 minutes, and not
/// again when the last restart didn't help. iphone-cli's rule, loosened to also cover silence.
fn ax_restart_due(locked: Option<bool>, empty: u64, failed_last: bool, since_restart: Option<Duration>, unhelpful: bool) -> bool {
    locked == Some(false) && (failed_last || empty >= 3) && since_restart.is_none_or(|d| d >= AX_RESTART_GAP) && !unhelpful
}

/// Why no tree came, and what to do. `restart_failed`: the screen reader couldn't be restarted.
/// A replug didn't bring a stuck screen reader back on a test iPhone; restarting the phone did.
fn no_tree(empty: u64, unparsed: u64, restarted: bool, restart_failed: bool) -> String {
    if restart_failed {
        "The iPhone's screen reader didn't answer, and it couldn't be restarted (the iPhone's app service didn't answer either). \
         Restart the iPhone (unplugging it isn't enough), or use screen_screenshot."
            .into()
    } else if restarted {
        "The iPhone's screen reader had stopped answering, so it was restarted, and it still didn't describe the screen. \
         Restart the iPhone (unplugging it isn't enough), or use screen_screenshot."
            .into()
    } else if unparsed > 0 {
        "The iPhone's answer about the screen wasn't understood. Try again.".into()
    } else if empty > 0 {
        "The iPhone sent no elements for this screen: it has none (games, video, the camera), or the iPhone's screen reader \
         is stuck. Use screen_screenshot, or try again in a few seconds. If it keeps failing, restart the iPhone."
            .into()
    } else {
        "The iPhone did not describe its screen in time. Try again in a few seconds, or use screen_screenshot. \
         If it keeps failing, restart the iPhone."
            .into()
    }
}

/// Where a job's answer goes. The worker keeps a second handle (`Job::failer`), so it can
/// answer a job that ran out of time.
pub struct Reply<T>(Arc<Mutex<Option<oneshot::Sender<Result<T, String>>>>>);

impl<T> Reply<T> {
    fn new() -> (Self, oneshot::Receiver<Result<T, String>>) {
        let (tx, rx) = oneshot::channel();
        (Reply(Arc::new(Mutex::new(Some(tx)))), rx)
    }

    /// Answers the job, unless it has been answered already.
    pub fn send(&self, r: Result<T, String>) {
        if let Some(tx) = self.0.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    }
}

impl<T: 'static> Reply<T> {
    fn failer(&self) -> Box<dyn FnOnce(String)> {
        let slot = Reply(self.0.clone());
        Box::new(move |e| slot.send(Err(e)))
    }
}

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
    /// Answers the job with an error, wherever it is (also once it is running).
    fn failer(&self) -> Box<dyn FnOnce(String)> {
        match self {
            Job::Ping(r) => r.failer(),
            Job::Screenshot(r) => r.failer(),
            Job::Apps { reply, .. } => reply.failer(),
            Job::Launch { reply, .. } => reply.failer(),
            Job::Terminate { reply, .. } => reply.failer(),
            Job::ClipboardGet(r) => r.failer(),
            Job::ClipboardSet(_, r) => r.failer(),
            Job::Ui { reply, .. } => reply.failer(),
            Job::UiRaw(r) => r.failer(),
        }
    }

    fn fail(self, e: String) {
        self.failer()(e)
    }

    /// What the job does, for a caller left waiting behind it.
    fn name(&self) -> &'static str {
        match self {
            Job::Ping(_) => "checking the connection",
            Job::Screenshot(_) => "taking a screenshot",
            Job::Apps { .. } => "listing the apps",
            Job::Launch { .. } => "opening an app",
            Job::Terminate { .. } => "closing an app",
            Job::ClipboardGet(_) => "reading the clipboard",
            Job::ClipboardSet(..) => "setting the clipboard",
            Job::Ui { .. } | Job::UiRaw(_) => "reading the screen",
        }
    }
}

/// The job a worker is running and since when (an idea from iCTRL: say what holds the queue).
type Busy = Arc<Mutex<Option<(&'static str, Instant)>>>;

struct Worker {
    udid: Option<String>,
    tx: mpsc::UnboundedSender<Job>,
    busy: Busy,
}

type Spawn = fn(Option<String>, Busy) -> Result<mpsc::UnboundedSender<Job>, String>;

/// The answer for a caller whose wait ran out, naming the job the worker was busy with.
fn no_answer(busy: Option<(&'static str, Duration)>) -> String {
    match busy {
        Some((what, d)) => format!("{NO_ANSWER} It was still busy with {what} ({} s).", d.as_secs()),
        None => NO_ANSWER.into(),
    }
}

/// The services of the phone the app works with (one worker at a time).
pub struct Services {
    worker: Mutex<Option<Worker>>,
    spawn: Spawn,
    wait: Duration,
}

impl Default for Services {
    fn default() -> Self {
        Self { worker: Mutex::default(), spawn, wait: TIMEOUT }
    }
}

impl Services {
    /// Runs one request on the phone `udid` (the first one found when `None`).
    pub async fn call<T>(&self, udid: Option<String>, make: impl FnOnce(Reply<T>) -> Job) -> Result<T, String> {
        let (reply, rx) = Reply::new();
        let job = make(reply);
        let sender = {
            let mut w = self.worker.lock().unwrap();
            let usable = w.as_ref().is_some_and(|w| w.udid == udid && !w.tx.is_closed());
            if !usable {
                let busy = Busy::default();
                *w = Some(Worker { udid: udid.clone(), tx: (self.spawn)(udid.clone(), busy.clone())?, busy });
            }
            w.as_ref().map(|w| w.tx.clone()).ok_or("The device services could not start.")?
        };
        sender.send(job).map_err(|_| "The connection to the iPhone ended. Try again.".to_string())?;
        match tokio::time::timeout(self.wait, rx).await {
            Ok(answer) => answer.map_err(|_| "The connection to the iPhone ended. Try again.".to_string())?,
            Err(_) => {
                // The worker is stuck (or far behind): the next request gets a new one. The old
                // thread ends once its jobs are done.
                let mut w = self.worker.lock().unwrap();
                let mut busy = None;
                if w.as_ref().is_some_and(|w| w.tx.same_channel(&sender)) {
                    busy = w.take().and_then(|w| *w.busy.lock().unwrap()).map(|(what, since)| (what, since.elapsed()));
                }
                Err(no_answer(busy))
            }
        }
    }

    /// Whether a worker has been started (and not let go since).
    #[cfg(test)]
    pub fn started(&self) -> bool {
        self.worker.lock().unwrap().is_some()
    }

    /// Starts the services over: the next request opens a new connection on a new thread. For
    /// a new connection to the phone, and when the services stopped answering.
    pub fn reset(&self) {
        *self.worker.lock().unwrap() = None;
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

fn spawn(udid: Option<String>, busy: Busy) -> Result<mpsc::UnboundedSender<Job>, String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("iphone-services".into())
        .spawn(move || match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            // The screen reader runs as a local task beside the requests.
            Ok(rt) => tokio::task::LocalSet::new().block_on(&rt, worker(udid, rx, busy)),
            Err(e) => tracing::warn!("device services thread: {e}"),
        })
        .map_err(|e| format!("Could not start the device services thread: {e}"))?;
    Ok(tx)
}

async fn worker(udid: Option<String>, mut rx: mpsc::UnboundedReceiver<Job>, busy: Busy) {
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
        let fail = job.failer();
        *busy.lock().unwrap() = Some((job.name(), Instant::now()));
        if !within(JOB_LIMIT, fail, serve(&mut conn, udid.as_deref(), job)).await {
            conn = None; // closing the tunnel ends whatever hung on it
        }
        *busy.lock().unwrap() = None;
    }
}

/// Runs `work` for at most `limit`. When it runs out, `fail` answers the job with `STUCK` and
/// the answer is false. A job that answered already keeps its answer.
async fn within(limit: Duration, fail: Box<dyn FnOnce(String)>, work: impl std::future::Future<Output = ()>) -> bool {
    if tokio::time::timeout(limit, work).await.is_ok() {
        return true;
    }
    tracing::warn!("developer services: a request took over {}s; starting the connection over", limit.as_secs());
    fail(STUCK.into());
    false
}

/// One job: opens the tunnel if needed, then runs it.
async fn serve(conn: &mut Option<Conn>, udid: Option<&str>, job: Job) {
    if conn.is_none() {
        match Conn::open(udid).await {
            Ok(c) => *conn = Some(c),
            Err(e) => return job.fail(e),
        }
    }
    let Some(c) = conn.as_mut() else { return };
    if !c.run(job).await {
        *conn = None; // the tunnel failed: open a new one for the next request
    }
}

/// A failure, and whether the tunnel should be opened again for the next request.
struct Fail {
    message: String,
    reset: bool,
    /// The phone answered with a refusal (not a timeout, a lock or a broken connection).
    refused: bool,
}

impl From<IdeviceError> for Fail {
    fn from(e: IdeviceError) -> Self {
        Fail { message: idev::friendly(&e), reset: true, refused: false }
    }
}

impl Fail {
    /// A refusal to open `bundle`, said so.
    fn opening(self, bundle: &str) -> Fail {
        if self.refused {
            return Fail { message: format!("Could not open {bundle}: {}", self.message), ..self };
        }
        self
    }
}

fn mine(message: impl Into<String>) -> Fail {
    Fail { message: message.into(), reset: false, refused: false }
}

struct Conn {
    provider: UsbmuxdProvider,
    adapter: AdapterHandle,
    hs: RsdHandshake,
    /// The connection to the screen-reading service, opened on the first reading.
    ax: Option<AxSub>,
    /// The installed apps (with hidden ones or not), as last listed.
    apps: Option<(bool, std::time::Instant, Vec<App>)>,
}

/// How long a listing of the apps is reused (launching by name needs one).
const APPS_FOR: Duration = Duration::from_secs(60);
/// How long one call to the phone's app service may take.
const APP_CALL: u64 = 30;
const STREAM_APP_LIST: &str = "com.apple.coredevice.feature.streamapplist";

/// Whether the app service lists apps as a stream: iOS 27 offers it and never answers the plain
/// list (iphone-cli's finding, github.com/HyunSeob/iphone-cli, MIT).
fn streams_apps(features: Option<&[String]>) -> bool {
    features.is_some_and(|f| f.iter().any(|x| x == STREAM_APP_LIST))
}

/// Whether `s` reads as a bundle id (`com.apple.Preferences`) rather than an app's name.
fn looks_like_bundle_id(s: &str) -> bool {
    let s = s.trim();
    s.contains('.') && !s.starts_with('.') && !s.ends_with('.') && !s.contains(char::is_whitespace)
}

/// One call to the phone's app service, given at most `APP_CALL` seconds. A slow or refusing
/// app service leaves the tunnel (and the screen reader on it) as it is; only a broken
/// connection opens a new one.
async fn app_call<T>(what: &str, fut: impl std::future::Future<Output = Result<T, IdeviceError>>) -> Result<T, Fail> {
    match tokio::time::timeout(Duration::from_secs(APP_CALL), fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e @ IdeviceError::Socket(_))) => Err(Fail::from(e)),
        Ok(Err(e @ (IdeviceError::DeviceLocked | IdeviceError::PasswordProtected))) => Err(mine(idev::friendly(&e))),
        Ok(Err(e)) => Err(Fail { refused: true, ..mine(format!("{what}: {}", idev::friendly(&e))) }),
        Err(_) => Err(mine(format!("The iPhone's app service didn't answer within {APP_CALL} s ({what}). Try again; if it keeps happening, restart the iPhone (unplugging it isn't enough)."))),
    }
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
        Ok(Conn { provider, adapter, hs, ax: None, apps: None })
    }

    /// Runs one job; false when the tunnel should be opened again.
    async fn run(&mut self, job: Job) -> bool {
        fn answer<T>(reply: Reply<T>, r: Result<T, Fail>) -> bool {
            let reset = r.as_ref().err().is_some_and(|f| f.reset);
            reply.send(r.map_err(|f| f.message));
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
                let screen = self.mark_locked(screen).await;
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
    /// Reads the screen's elements (see `read_once`). When the phone's screen reader has stopped
    /// answering, it is restarted once and the screen read again (see `ax_restart_due`).
    async fn read_ui(&mut self, fresh: bool, full: bool, offscreen: bool) -> Result<Screen, Fail> {
        let mut restarted = false;
        loop {
            let (empty, unparsed) = match self.read_once(fresh || restarted, full, offscreen).await {
                Ok(Some(mut screen)) => {
                    AX_HEALTH.lock().unwrap().read(true, restarted);
                    screen.reader_restarted = restarted;
                    return Ok(screen);
                }
                Ok(None) => self.ax.as_ref().map(AxSub::counts).unwrap_or_default(),
                Err(f) => return Err(f),
            };
            let locked = idev::passcode_locked(&self.provider).await;
            if locked == Some(true) {
                return Err(mine(LOCKED));
            }
            let (due, mut restart_failed) = {
                let h = AX_HEALTH.lock().unwrap();
                (ax_restart_due(locked, empty, h.failed_last, h.restarted_at.map(|t| t.elapsed()), h.restart_unhelpful), h.restart_failed)
            };
            if !restarted && due {
                // An attempt counts whether or not it works, so a stuck app service doesn't add
                // its wait to every reading.
                AX_HEALTH.lock().unwrap().restarted_at = Some(std::time::Instant::now());
                let outcome = match tokio::time::timeout(Duration::from_secs(8), self.restart_ax_daemon()).await {
                    Ok(Ok(pid)) => Ok(pid),
                    Ok(Err(f)) => Err(f.message),
                    Err(_) => Err("no answer".to_string()),
                };
                match outcome {
                    Ok(pid) => {
                        tracing::warn!("the iPhone's screen reader (axauditd, pid {pid}) stopped answering; ended it so the phone starts a new one");
                        AX_HEALTH.lock().unwrap().restart_failed = false;
                        restarted = true;
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!("could not restart the iPhone's screen reader: {e}");
                        AX_HEALTH.lock().unwrap().restart_failed = true;
                        restart_failed = true;
                    }
                }
            }
            AX_HEALTH.lock().unwrap().read(false, restarted);
            return Err(mine(no_tree(empty, unparsed, restarted, restart_failed && !restarted)));
        }
    }

    /// One reading: a new one, or (`fresh` false) the latest one if it is under 1.5 s old. `full`
    /// waits for the second pass, which adds identifiers and hints. `None`: no tree came in time.
    async fn read_once(&mut self, fresh: bool, full: bool, offscreen: bool) -> Result<Option<Screen>, Fail> {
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
                return Ok(None);
            };
            let dump = if full { ax.wait_full(seq, SECOND_PASS_WAIT).await.unwrap_or(dump) } else { dump };
            return Ok(Some(Screen::build(&dump, opts)));
        }
        Err(mine("The connection to the iPhone's screen reader keeps closing. Try again."))
    }

    /// Ends the phone's screen reader (`axauditd`) so that the phone starts a new one. It can go
    /// silent (it takes connections and answers nothing), and neither a new connection nor a new
    /// tunnel brings it back. SIGABRT first, so the phone keeps a crash report of where it was
    /// stuck, then SIGKILL. iphone-cli's way (github.com/HyunSeob/iphone-cli, MIT).
    async fn restart_ax_daemon(&mut self) -> Result<u32, Fail> {
        let mut s = self.app_service().await?;
        let procs = app_call("listing the running apps", s.list_processes()).await?;
        let pid = procs
            .iter()
            .find(|p| p.executable_url.as_ref().is_some_and(|u| local_path(&u.relative).ends_with("/axauditd")))
            .map(|p| p.pid)
            .ok_or_else(|| mine("The iPhone's screen reader (axauditd) isn't running."))?;
        app_call("restarting the screen reader", s.send_signal(pid, 6)).await?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let _ = app_call("restarting the screen reader", s.send_signal(pid, 9)).await;
        self.ax = None;
        tokio::time::sleep(Duration::from_millis(500)).await;
        Ok(pid)
    }

    /// Adds whether the phone is locked to a reading of one of the system's surfaces (no app in
    /// front: the Lock Screen is one) or an empty one, and says so when the screen couldn't be read
    /// because the phone is locked. Lockdown answers the same in every language.
    async fn mark_locked(&self, read: Result<Screen, Fail>) -> Result<Screen, Fail> {
        match read {
            Ok(mut screen) => {
                let system = screen.apps.first().is_none_or(|a| a.name.is_none());
                if system || screen.elements.iter().all(|e| e.role == "application") {
                    screen.locked = idev::passcode_locked(&self.provider).await;
                }
                Ok(screen)
            }
            Err(f) if f.message != LOCKED && idev::passcode_locked(&self.provider).await == Some(true) => Err(Fail { message: LOCKED.into(), ..f }),
            Err(f) => Err(f),
        }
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
        let (adapter, hs) = (&mut self.adapter, &mut self.hs);
        app_call("connecting", AppServiceClient::connect_rsd(adapter, hs)).await
    }

    async fn apps(&mut self, all: bool) -> Result<Vec<App>, Fail> {
        if let Some((with_hidden, at, apps)) = &self.apps {
            if *with_hidden == all && at.elapsed() < APPS_FOR {
                return Ok(apps.clone());
            }
        }
        let streams = streams_apps(self.hs.services.get("com.apple.coredevice.appservice").and_then(|s| s.features.as_deref()));
        let mut s = self.app_service().await?;
        let listed = if streams {
            use futures_util::TryStreamExt;
            app_call("listing the apps", s.stream_apps(false, true, all, false, true).try_collect::<Vec<AppListEntry>>()).await?
        } else {
            app_call("listing the apps", s.list_apps(false, true, all, false, true)).await?
        };
        let mut apps: Vec<App> = listed.into_iter().map(App::from).collect();
        apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        self.apps = Some((all, std::time::Instant::now(), apps.clone()));
        Ok(apps)
    }

    async fn launch(&mut self, app: &str, arguments: &[String], environment: &BTreeMap<String, String>, restart: bool) -> Result<(String, u32), Fail> {
        // A bundle id needs no listing of the apps; a name does.
        let by_id = looks_like_bundle_id(app);
        let bundle = if by_id { app.trim().to_string() } else { self.find_app(app).await?.bundle_id };
        let env: plist::Dictionary = environment.iter().map(|(k, v)| (k.clone(), plist::Value::String(v.clone()))).collect();
        let args: Vec<&str> = arguments.iter().map(String::as_str).collect();
        // Launch arguments and variables only reach a new process, so either one restarts the app.
        let restart = restart || !arguments.is_empty() || !environment.is_empty();
        let mut s = self.app_service().await?;
        let first = app_call("opening the app", s.launch_application(&bundle, &args, restart, false, Some(env.clone()), None, None)).await;
        let refused = match first {
            Ok(r) => return Ok((bundle, r.pid)),
            Err(f) if f.refused && by_id => f,
            Err(f) => return Err(f.opening(&bundle)),
        };
        // Not a bundle id after all (an app called "Mail.ru"): look it up by name once.
        let found = match self.find_app(app).await {
            Ok(a) if a.bundle_id != bundle => a.bundle_id,
            _ => return Err(refused.opening(&bundle)),
        };
        let mut s = self.app_service().await?;
        let r = app_call("opening the app", s.launch_application(&found, &args, restart, false, Some(env), None, None)).await.map_err(|f| f.opening(&found))?;
        Ok((found, r.pid))
    }

    /// The installed app `wanted` names (bundle id or name).
    async fn find_app(&mut self, wanted: &str) -> Result<App, Fail> {
        let apps = self.apps(true).await?;
        resolve_app(&apps, wanted).cloned().map_err(mine)
    }

    async fn terminate(&mut self, app: &str) -> Result<(String, Vec<u32>), Fail> {
        let found = self.find_app(app).await?;
        let mut s = self.app_service().await?;
        let procs = app_call("listing the running apps", s.list_processes()).await?;
        let pids: Vec<u32> = procs
            .iter()
            .filter(|p| p.executable_url.as_ref().is_some_and(|u| inside(&found.path, &local_path(&u.relative))))
            .map(|p| p.pid)
            .collect();
        for &pid in &pids {
            app_call("closing the app", s.send_signal(pid, 9)).await?; // SIGKILL, as Xcode's Stop does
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
            return text_clip(text);
        }
    }
    Clip::Unknown
}

/// Text from the clipboard: an empty string is an empty clipboard (emptying it sets "").
pub fn text_clip(text: String) -> Clip {
    if text.is_empty() {
        Clip::Empty
    } else {
        Clip::Text(text)
    }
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
    fn lists_apps_the_way_the_phone_offers() {
        let f = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(streams_apps(Some(&f(&["com.apple.coredevice.feature.launchapplication", STREAM_APP_LIST]))));
        assert!(!streams_apps(Some(&f(&["com.apple.coredevice.feature.listapps"]))));
        assert!(!streams_apps(None));
        for id in ["com.apple.Preferences", "org.example.app2"] {
            assert!(looks_like_bundle_id(id), "{id}");
        }
        for name in ["Settings", "App Store", "Mr. Robot", ".hidden", "Notes."] {
            assert!(!looks_like_bundle_id(name), "{name}");
        }
    }

    #[test]
    fn restarts_the_screen_reader_only_when_it_helps() {
        let long = Some(AX_RESTART_GAP);
        // The second failure in a row on an unlocked phone, or several empty answers.
        assert!(ax_restart_due(Some(false), 0, true, None, false));
        assert!(ax_restart_due(Some(false), 3, false, long, false));
        // One slow reading, a locked (or unknown) phone, a recent restart, or one that didn't help.
        assert!(!ax_restart_due(Some(false), 0, false, None, false));
        assert!(!ax_restart_due(Some(true), 5, true, None, false));
        assert!(!ax_restart_due(None, 5, true, None, false));
        assert!(!ax_restart_due(Some(false), 0, true, Some(Duration::from_secs(30)), false));
        assert!(!ax_restart_due(Some(false), 0, true, None, true));
        let mut h = AxHealth::default();
        h.read(false, true);
        assert!(h.failed_last && h.restart_unhelpful);
        h.read(true, false);
        assert!(!h.failed_last && !h.restart_unhelpful);
        // No message asks to unlock: these come only from an unlocked phone.
        for m in [no_tree(0, 0, false, false), no_tree(2, 0, false, false), no_tree(0, 1, false, false), no_tree(0, 0, true, false), no_tree(0, 0, false, true)] {
            assert!(!m.to_lowercase().contains("unlock"), "{m}");
        }
        assert!(no_tree(0, 0, true, false).contains("restarted"));
        // A failed restart says so and asks for a restart of the phone (a replug didn't help);
        // no message promises a restart that may not come.
        let failed = no_tree(0, 0, false, true);
        assert!(failed.contains("couldn't be restarted") && failed.contains("Restart the iPhone"), "{failed}");
        assert!(!no_tree(0, 0, false, false).contains("is restarted"));
        h.read(false, false);
        h.restart_failed = true;
        h.read(true, false);
        assert!(!h.restart_failed, "a good reading clears it");
    }

    #[test]
    fn an_empty_text_is_an_empty_clipboard() {
        assert!(matches!(text_clip(String::new()), Clip::Empty));
        assert!(matches!(text_clip("hi".into()), Clip::Text(t) if t == "hi"));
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

    /// A worker that takes requests and never answers them.
    fn silent(_: Option<String>, _: Busy) -> Result<mpsc::UnboundedSender<Job>, String> {
        let (tx, rx) = mpsc::unbounded_channel();
        std::mem::forget(rx);
        Ok(tx)
    }

    /// A worker stuck on a screen reading.
    fn stuck_reading(_: Option<String>, busy: Busy) -> Result<mpsc::UnboundedSender<Job>, String> {
        *busy.lock().unwrap() = Some(("reading the screen", Instant::now()));
        silent(None, busy)
    }

    /// A worker that answers every request with an error.
    fn refusing(_: Option<String>, _: Busy) -> Result<mpsc::UnboundedSender<Job>, String> {
        let (tx, mut rx) = mpsc::unbounded_channel::<Job>();
        std::thread::spawn(move || {
            while let Some(job) = rx.blocking_recv() {
                job.fail("refused".into());
            }
        });
        Ok(tx)
    }

    fn services(spawn: Spawn) -> Services {
        Services { worker: Mutex::default(), spawn, wait: Duration::from_millis(50) }
    }


    #[tokio::test]
    async fn a_worker_that_stops_answering_is_replaced() {
        let s = services(silent);
        assert_eq!(s.ping(None).await.unwrap_err(), NO_ANSWER);
        assert!(!s.started(), "the stuck worker is let go");
        let e = services(stuck_reading).ping(None).await.unwrap_err();
        assert!(e.starts_with(NO_ANSWER) && e.contains("busy with reading the screen (0 s)"), "{e}");
        // A worker that answers stays for the next request, until a reset.
        let s = services(refusing);
        assert_eq!(s.ping(None).await.unwrap_err(), "refused");
        assert!(s.started());
        s.reset();
        assert!(!s.started());
        assert_eq!(s.ping(None).await.unwrap_err(), "refused");
    }

    #[tokio::test]
    async fn a_job_that_runs_too_long_is_answered() {
        let (reply, rx) = Reply::<()>::new();
        let job = Job::Ping(reply);
        let fail = job.failer();
        let stuck = async move {
            let _keep = job;
            std::future::pending::<()>().await
        };
        assert!(!within(Duration::from_millis(20), fail, stuck).await);
        assert_eq!(rx.await.unwrap().unwrap_err(), STUCK);
        // One that answered in time keeps its answer.
        let (reply, rx) = Reply::<()>::new();
        let job = Job::Ping(reply);
        let fail = job.failer();
        let done = async move {
            if let Job::Ping(r) = job {
                r.send(Ok(()));
            }
        };
        assert!(within(Duration::from_millis(20), fail, done).await);
        assert!(rx.await.unwrap().is_ok());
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

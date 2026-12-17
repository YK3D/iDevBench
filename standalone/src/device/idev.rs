//! Real iPhone driver built on the `idevice` crate (MIT), no Python and no admin rights.
//!
//! * Device discovery and pairing go through usbmuxd: Apple's Mobile Device Service on Windows
//!   (127.0.0.1:27015, from the Apple Devices app or iTunes), usbmuxd on Linux, the system one
//!   on macOS. `USBMUXD_SOCKET_ADDRESS` points it at a replacement such as netmuxd.
//! * iOS 17+: CoreDeviceProxy over lockdown (iOS 17.4+), a userspace TCP stack (no admin), RSD,
//!   then the DVT LocationSimulation channel.
//! * iOS 16 and older: lockdown `com.apple.dt.simulatelocation`.
//! * The Developer Disk Image is mounted automatically when missing, from the same public
//!   repository pymobiledevice3 uses (github.com/doronz88/DeveloperDiskImage).

use super::DeviceInfo;
use idevice::{
    IdeviceService, RsdService,
    amfi::AmfiClient,
    core_device_proxy::CoreDeviceProxy,
    dvt::{location_simulation::LocationSimulationClient, remote_server::RemoteServerClient},
    lockdown::LockdownClient,
    mobile_image_mounter::ImageMounter,
    provider::{IdeviceProvider, UsbmuxdProvider},
    rsd::RsdHandshake,
    services::simulate_location::LocationSimulationService,
    usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdConnection},
    IdeviceError,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

const LABEL: &str = "location-spoofer";
const DDI_BASE: &str = "https://raw.githubusercontent.com/doronz88/DeveloperDiskImage/main";
const DVT_TRANSPORT: &str = "DVT over userspace tunnel (no admin)";
const LEGACY_TRANSPORT: &str = "Lockdown simulatelocation";
/// How long one location command may take before the phone counts as gone.
const COMMAND_LIMIT: Duration = Duration::from_secs(10);

type Reply = oneshot::Sender<Result<(), String>>;

enum Cmd {
    Set(f64, f64, Reply),
    Clear(Reply),
}

#[derive(Clone, Copy)]
enum Op {
    Set(f64, f64),
    Clear,
}

impl Cmd {
    fn split(self) -> (Op, Reply) {
        match self {
            Cmd::Set(lat, lon, r) => (Op::Set(lat, lon), r),
            Cmd::Clear(r) => (Op::Clear, r),
        }
    }
}

/// What the driver and its session thread share about the connection.
#[derive(Default)]
struct Link {
    /// since when the phone has been away, while the session reaches it again
    lost: Option<tokio::time::Instant>,
    /// why the session ended for good (the phone didn't come back in time, or refused commands)
    ended: Option<String>,
    /// how the phone is reached now, when it came back another way (USB or Wi-Fi)
    connection: Option<String>,
}

#[derive(Default)]
pub struct IdeviceDriver {
    pub info: Option<DeviceInfo>,
    tx: Option<mpsc::Sender<Cmd>>,
    link: Arc<Mutex<Link>>,
}

pub fn friendly(e: &IdeviceError) -> String {
    match e {
        IdeviceError::Socket(io) if matches!(io.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound) => {
            "Cannot reach the Apple device service. On Windows, install the Apple Devices app (or iTunes) and keep it open.".into()
        }
        IdeviceError::PairingDialogResponsePending => "Tap Trust on the iPhone, enter the passcode, then try again.".into(),
        IdeviceError::UserDeniedPairing => "The iPhone refused to trust this computer. Unplug, plug back in and tap Trust.".into(),
        IdeviceError::PasswordProtected | IdeviceError::DeviceLocked => "The iPhone is locked. Unlock it and try again.".into(),
        IdeviceError::DeveloperModeNotEnabled => {
            "Developer Mode is off. Use 'Reveal Developer Mode', then turn it on in Settings › Privacy & Security.".into()
        }
        other => other.to_string(),
    }
}

fn addr() -> UsbmuxdAddr {
    UsbmuxdAddr::from_env_var().unwrap_or_else(|_| UsbmuxdAddr::default())
}

pub(crate) async fn usbmux() -> Result<UsbmuxdConnection, String> {
    addr().connect(1).await.map_err(|e| friendly(&e))
}

pub const WIFI_HELP: &str = "This iPhone can't be reached over Wi-Fi. Plug it in once, press Device tools › Allow Wi-Fi \
                             connection, then keep it unlocked and on the same network as this computer.";

fn is_usb(c: &Connection) -> bool {
    matches!(c, Connection::Usb)
}

fn conn_label(c: &Connection) -> &'static str {
    match c {
        Connection::Usb => "USB",
        Connection::Network(_) => "Wi-Fi",
        Connection::Unknown(_) => "Other",
    }
}

/// The phone to talk to, over the chosen connection: `Auto` takes the cable when the phone is
/// plugged in, else Wi-Fi. usbmuxd lists a phone that is both plugged in and on Wi-Fi twice.
pub(crate) async fn find_device(udid: Option<&str>, via: super::Via) -> Result<(UsbmuxdProvider, String), String> {
    use super::Via;
    let mut mux = usbmux().await?;
    let devices = mux.get_devices().await.map_err(|e| friendly(&e))?;
    let wanted = |d: &&idevice::usbmuxd::UsbmuxdDevice| {
        udid.is_none_or(|u| u.is_empty() || d.udid == u)
            && match via {
                Via::Auto => true,
                Via::Usb => is_usb(&d.connection_type),
                Via::Network => matches!(d.connection_type, Connection::Network(_)),
            }
    };
    let dev = devices.iter().filter(wanted).find(|d| is_usb(&d.connection_type)).or_else(|| devices.iter().find(wanted)).cloned();
    let dev = dev.ok_or(match via {
        super::Via::Network => WIFI_HELP,
        _ => "No iPhone found. Plug it in with a cable, unlock it and tap Trust.",
    })?;
    let conn = match &dev.connection_type {
        Connection::Usb => "USB".to_string(),
        Connection::Network(ip) => format!("Wi-Fi ({ip})"),
        Connection::Unknown(s) => s.clone(),
    };
    Ok((dev.to_provider(addr(), LABEL), conn))
}

pub async fn list_devices() -> Result<Vec<serde_json::Value>, String> {
    let mut mux = usbmux().await?;
    let mut devices = mux.get_devices().await.map_err(|e| friendly(&e))?;
    // one entry per phone (the cable first), naming every way it can be reached
    devices.sort_by_key(|d| !is_usb(&d.connection_type));
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for d in devices.iter() {
        if !seen.insert(d.udid.clone()) {
            continue;
        }
        let mut conns: Vec<&str> = Vec::new();
        for o in devices.iter().filter(|o| o.udid == d.udid) {
            let l = conn_label(&o.connection_type);
            if !conns.contains(&l) {
                conns.push(l);
            }
        }
        let provider = d.to_provider(addr(), LABEL);
        let mut entry = serde_json::json!({"udid": d.udid, "name": "", "ios_version": "",
            "connection": conns.join(" + "), "connections": conns});
        match LockdownClient::connect(&provider).await {
            Ok(mut ld) => {
                if let Ok(v) = ld.get_value(Some("ProductVersion"), None).await {
                    entry["ios_version"] = serde_json::json!(v.as_string().unwrap_or(""));
                }
                if let Ok(v) = ld.get_value(Some("DeviceName"), None).await {
                    entry["name"] = serde_json::json!(v.as_string().unwrap_or(""));
                }
            }
            Err(e) => entry["error"] = serde_json::json!(friendly(&e)),
        }
        out.push(entry);
    }
    Ok(out)
}

/// Pair if this computer has no pairing record for the phone yet (shows "Trust This Computer?").
pub(crate) async fn ensure_paired(provider: &UsbmuxdProvider) -> Result<(), String> {
    if provider.get_pairing_file().await.is_ok() {
        return Ok(());
    }
    let mut ld = LockdownClient::connect(provider).await.map_err(|e| friendly(&e))?;
    let buid = usbmux().await?.get_buid().await.map_err(|e| friendly(&e))?;
    let host_id = random_uuid();
    let pf = ld.pair(host_id, buid, Some("iDevBench")).await.map_err(|e| friendly(&e))?;
    let bytes = pf.serialize().map_err(|e| friendly(&e))?;
    usbmux().await?.save_pair_record(&provider.udid, bytes).await.map_err(|e| friendly(&e))
}

fn random_uuid() -> String {
    use rand::Rng;
    let b: [u8; 16] = rand::thread_rng().gen();
    format!(
        "{:08X}-{:04X}-{:04X}-{:04X}-{:012X}",
        u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_be_bytes([b[4], b[5]]),
        (u16::from_be_bytes([b[6], b[7]]) & 0x0fff) | 0x4000,
        (u16::from_be_bytes([b[8], b[9]]) & 0x3fff) | 0x8000,
        u64::from_be_bytes([0, 0, b[10], b[11], b[12], b[13], b[14], b[15]])
    )
}

pub(crate) fn major(v: &str) -> u32 {
    v.split('.').next().and_then(|x| x.parse().ok()).unwrap_or(0)
}

async fn download(path: &str) -> Result<Vec<u8>, String> {
    let cache = crate::store::data_dir().join("ddi").join(path.replace('/', "_"));
    if let Ok(b) = tokio::fs::read(&cache).await {
        if !b.is_empty() {
            return Ok(b);
        }
    }
    let url = format!("{DDI_BASE}/{path}");
    let r = crate::routing::http().get(&url).send().await.map_err(|e| format!("Could not download the Developer Disk Image: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("Developer Disk Image not available ({} for {path})", r.status().as_u16()));
    }
    let bytes = r.bytes().await.map_err(|e| e.to_string())?.to_vec();
    if let Some(dir) = cache.parent() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    let _ = tokio::fs::write(&cache, &bytes).await;
    Ok(bytes)
}

/// Mount the Developer Disk Image if it is not mounted yet. Returns a note for the user.
pub(crate) async fn ensure_ddi(provider: &UsbmuxdProvider, version: &str, chip_id: Option<u64>) -> Result<Option<String>, String> {
    let mut mounter = ImageMounter::connect(provider).await.map_err(|e| friendly(&e))?;
    let personalized = major(version) >= 17;
    let kind = if personalized { "Personalized" } else { "Developer" };
    if mounter.lookup_image(kind).await.map(|s| !s.is_empty()).unwrap_or(false) {
        return Ok(None);
    }
    if personalized {
        let image = download("PersonalizedImages/Xcode_iOS_DDI_Personalized/Image.dmg").await?;
        let manifest = download("PersonalizedImages/Xcode_iOS_DDI_Personalized/BuildManifest.plist").await?;
        let trust = download("PersonalizedImages/Xcode_iOS_DDI_Personalized/Image.dmg.trustcache").await?;
        let chip = chip_id.ok_or("Could not read the device's chip ID")?;
        mounter
            .mount_personalized(provider, image, trust, &manifest, None, chip)
            .await
            .map_err(|e| {
                // iPhones newer than the image only take it as a cryptex, which this app can't install yet.
                if matches!(e, IdeviceError::DeviceLocked | IdeviceError::PasswordProtected) {
                    return format!("Could not mount the Developer Disk Image: {}", friendly(&e));
                }
                let hint = if major(version) >= 27 { " If this keeps failing, mount it once with Xcode or the browser edition." } else { "" };
                format!("Could not mount the Developer Disk Image: {}.{hint}", friendly(&e))
            })?;
    } else {
        let mut parts: Vec<&str> = version.split('.').collect();
        parts.truncate(2);
        let ver = parts.join(".");
        let image = download(&format!("DeveloperDiskImages/{ver}/DeveloperDiskImage.dmg")).await?;
        let sig = download(&format!("DeveloperDiskImages/{ver}/DeveloperDiskImage.dmg.signature")).await?;
        mounter.mount_developer(&image, sig).await.map_err(|e| format!("Could not mount the Developer Disk Image: {}", friendly(&e)))?;
    }
    Ok(Some("Mounted the Developer Disk Image.".into()))
}

impl IdeviceDriver {
    pub async fn connect(&mut self, udid: Option<String>, via: super::Via) -> Result<DeviceInfo, String> {
        self.disconnect().await;
        let (provider, connection) = find_device(udid.as_deref(), via).await?;
        let real_udid = provider.udid.clone();
        ensure_paired(&provider).await?;
        let pairing = provider.get_pairing_file().await.map_err(|e| friendly(&e))?;
        let mut ld = LockdownClient::connect(&provider).await.map_err(|e| friendly(&e))?;
        ld.start_session(&pairing).await.map_err(|e| friendly(&e))?;
        let get = |v: Result<plist::Value, IdeviceError>| v.ok().and_then(|v| v.as_string().map(String::from)).unwrap_or_default();
        let version = get(ld.get_value(Some("ProductVersion"), None).await);
        let name = get(ld.get_value(Some("DeviceName"), None).await);
        let product = get(ld.get_value(Some("ProductType"), None).await);
        let chip = ld.get_value(Some("UniqueChipID"), None).await.ok().and_then(|v| v.as_unsigned_integer());
        drop(ld);

        let mut notes = Vec::new();
        match ensure_ddi(&provider, &version, chip).await {
            Ok(Some(n)) => notes.push(n),
            Ok(None) => {}
            Err(e) if e.contains("is locked") => notes.push(e),
            Err(e) => notes.push(format!("{e} If setting a location fails, check Developer Mode and the internet connection.")),
        }

        let (tx, rx) = mpsc::channel::<Cmd>(32);
        let (ready_tx, ready_rx) = oneshot::channel::<Result<String, String>>();
        let link = Arc::new(Mutex::new(Link::default()));
        let phone = Real {
            target: Target { udid: real_udid.clone(), via, modern: major(&version) >= 17, version: version.clone(), chip },
            provider: Ok(provider),
        };
        spawn_session(phone, rx, ready_tx, link.clone(), crate::screen::retry_after)?;
        let transport = match tokio::time::timeout(Duration::from_secs(60), ready_rx).await {
            Ok(Ok(Ok(t))) => t,
            Ok(Ok(Err(e))) => return Err(e),
            _ => return Err("Timed out connecting to the iPhone. Is it unlocked?".into()),
        };
        let info = DeviceInfo {
            udid: real_udid,
            name: if name.is_empty() { "iPhone".into() } else { name },
            ios_version: version,
            product_type: product,
            connection,
            transport,
            notes,
        };
        self.tx = Some(tx);
        self.link = link;
        self.info = Some(info.clone());
        Ok(info)
    }

    pub async fn disconnect(&mut self) {
        self.tx = None; // the session thread sees the closed channel and exits
        self.info = None;
        self.link = Arc::default();
    }

    /// The connected phone, as it is reached now; None once the session ended for good.
    pub fn current(&self) -> Option<DeviceInfo> {
        let l = self.link.lock().unwrap();
        if l.ended.is_some() {
            return None;
        }
        let mut info = self.info.clone()?;
        if let Some(c) = &l.connection {
            info.connection = c.clone();
        }
        Some(info)
    }

    /// True while the phone dropped out and the session is reaching it again.
    pub fn reconnecting(&self) -> bool {
        self.info.is_some() && self.link.lock().unwrap().lost.is_some()
    }

    fn ended(&self) -> Option<String> {
        self.link.lock().unwrap().ended.clone()
    }

    async fn send(&mut self, make: impl FnOnce(Reply) -> Cmd) -> Result<(), String> {
        if let Some(why) = self.ended() {
            self.disconnect().await;
            return Err(why);
        }
        let tx = self.tx.as_ref().ok_or("Not connected")?.clone();
        if self.reconnecting() {
            return Err(super::RECONNECTING.into()); // answered at once: the player waits and sends again
        }
        let (rtx, rrx) = oneshot::channel();
        let failed = if tx.send(make(rtx)).await.is_err() {
            "Lost the connection to the iPhone. Connect again.".to_string()
        } else {
            match tokio::time::timeout(Duration::from_secs(20), rrx).await {
                Ok(Ok(Ok(()))) => return Ok(()),
                Ok(Ok(Err(e))) => format!("Lost the connection to the iPhone: {e}"),
                Ok(Err(_)) => "Lost the connection to the iPhone. Connect again.".to_string(),
                Err(_) => "The iPhone stopped answering. Connect again.".to_string(),
            }
        };
        if self.reconnecting() {
            return Err(super::RECONNECTING.into());
        }
        let why = self.ended().unwrap_or(failed);
        self.disconnect().await;
        Err(why)
    }

    pub async fn set_location(&mut self, lat: f64, lon: f64) -> Result<(), String> {
        self.send(|r| Cmd::Set(lat, lon, r)).await
    }

    pub async fn clear_location(&mut self) -> Result<(), String> {
        self.send(Cmd::Clear).await
    }
}

/// What the session needs to find the phone again after it drops out.
struct Target {
    udid: String,
    via: super::Via,
    modern: bool,
    version: String,
    chip: Option<u64>,
}

/// Why serving the phone stopped.
enum Stop {
    /// the driver let go (disconnect, or another connection)
    Closed,
    /// the location service couldn't be opened
    Open(String),
    /// the phone stopped answering; with the command that found out, if one did
    Lost(String, Option<Reply>),
}

/// A phone the session serves and finds again: the real one, or a stand-in in tests.
trait Phone {
    /// Opens the location service and serves the driver's commands until the phone is lost or the
    /// driver lets go. A position in `last` is sent first, so the phone returns to where it was;
    /// `opened` runs after that. `worked` turns true once the phone took a command.
    async fn serve(
        &mut self,
        rx: &mut mpsc::Receiver<Cmd>,
        last: &mut Option<(f64, f64)>,
        opened: &mut dyn FnMut(&str),
        worked: &mut bool,
    ) -> Stop;
    /// Finds the phone again after it was lost. Returns how it is reached now (USB or Wi-Fi).
    async fn reach(&mut self) -> Result<String, String>;
}

type Retry = fn(u32, Duration) -> Option<Duration>;

/// Runs the phone's session on its own thread with a single-threaded runtime: the idevice RSD/DVT
/// futures are not Send, and this keeps device I/O off the UI/HTTP threads. The session ends when
/// the driver drops its sender, or when the phone doesn't come back in time.
fn spawn_session<P: Phone + Send + 'static>(
    phone: P,
    rx: mpsc::Receiver<Cmd>,
    ready: oneshot::Sender<Result<String, String>>,
    link: Arc<Mutex<Link>>,
    retry: Retry,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name("iphone-session".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready.send(Err(format!("Could not start the device thread: {e}")));
                    return;
                }
            };
            rt.block_on(session(phone, rx, ready, link, retry));
        })
        .map(|_| ())
        .map_err(|e| format!("Could not start the device thread: {e}"))
}

/// Serves the phone. When it drops out (cable pulled, Wi-Fi gone, phone restarted), the session
/// keeps the driver's place: it reaches the phone again with `retry`'s waits, puts it back at the
/// last position and carries on. Commands meanwhile are answered at once with
/// [`super::RECONNECTING`]. When the phone doesn't come back in time, the session ends and
/// `link.ended` says why.
async fn session<P: Phone>(
    mut phone: P,
    mut rx: mpsc::Receiver<Cmd>,
    ready: oneshot::Sender<Result<String, String>>,
    link: Arc<Mutex<Link>>,
    retry: Retry,
) {
    let mut ready = Some(ready);
    let mut last: Option<(f64, f64)> = None;
    // since when the phone has been away, and how many times the session tried to reach it
    let mut away: Option<(tokio::time::Instant, u32)> = None;
    loop {
        let mut worked = false;
        let stop = {
            let mut opened = |transport: &str| {
                if let Some(r) = ready.take() {
                    let _ = r.send(Ok(transport.to_string()));
                }
                link.lock().unwrap().lost = None;
            };
            phone.serve(&mut rx, &mut last, &mut opened, &mut worked).await
        };
        if worked {
            away = None; // it was back: a new drop gets the full time again
        }
        let (why, reply) = match stop {
            Stop::Closed => return,
            Stop::Open(e) => match ready.take() {
                Some(r) => {
                    let _ = r.send(Err(e)); // the first connection fails as it always did
                    return;
                }
                None => (e, None),
            },
            Stop::Lost(e, reply) => (e, reply),
        };
        let (since, tries) = away.get_or_insert((tokio::time::Instant::now(), 0));
        *tries += 1;
        let wait = retry(*tries, since.elapsed());
        {
            let mut l = link.lock().unwrap();
            match wait {
                Some(_) => {
                    l.lost.get_or_insert(*since);
                }
                None => {
                    l.lost = None;
                    l.ended = Some(format!(
                        "Lost the iPhone and couldn't reconnect within {} minutes ({why}). Plug it in, unlock it and connect again.",
                        crate::screen::RECONNECT_FOR.as_secs() / 60
                    ));
                }
            }
        }
        // answered only now, so the driver already reads what happens next
        if let Some(r) = reply {
            let _ = r.send(Err(why));
        }
        let Some(wait) = wait else { return };
        if !wait_out(&mut rx, wait).await {
            return;
        }
        if let Ok(c) = phone.reach().await {
            link.lock().unwrap().connection = Some(c);
        }
    }
}

/// Waits while the phone is away, answering commands at once. False when the driver let go.
async fn wait_out(rx: &mut mpsc::Receiver<Cmd>, wait: Duration) -> bool {
    let until = tokio::time::sleep(wait);
    tokio::pin!(until);
    loop {
        tokio::select! {
            _ = &mut until => return true,
            cmd = rx.recv() => match cmd {
                None => return false,
                Some(cmd) => { let _ = cmd.split().1.send(Err(super::RECONNECTING.into())); }
            }
        }
    }
}

/// Gives up on one command after [`COMMAND_LIMIT`].
async fn limit(f: impl std::future::Future<Output = Result<(), IdeviceError>>) -> Result<(), String> {
    match tokio::time::timeout(COMMAND_LIMIT, f).await {
        Ok(r) => r.map_err(|e| friendly(&e)),
        Err(_) => Err("The iPhone stopped answering.".into()),
    }
}

/// Records how one command went and answers it, unless the phone was lost (the session answers
/// that one once it knows what happens next). Returns why serving stops, if it does.
fn settle(op: Op, res: Result<(), String>, reply: Reply, last: &mut Option<(f64, f64)>, worked: &mut bool) -> Option<Stop> {
    match res {
        Ok(()) => {
            if let Op::Set(lat, lon) = op {
                *last = Some((lat, lon));
            }
            *worked = true;
            let _ = reply.send(Ok(()));
            None
        }
        Err(e) => Some(Stop::Lost(e, Some(reply))),
    }
}

/// The real phone.
struct Real {
    target: Target,
    provider: Result<UsbmuxdProvider, String>,
}

impl Phone for Real {
    async fn serve(
        &mut self,
        rx: &mut mpsc::Receiver<Cmd>,
        last: &mut Option<(f64, f64)>,
        opened: &mut dyn FnMut(&str),
        worked: &mut bool,
    ) -> Stop {
        let provider = match &self.provider {
            Ok(p) => p,
            Err(e) => return Stop::Open(e.clone()),
        };
        if self.target.modern {
            serve_dvt(provider, rx, last, opened, worked).await
        } else {
            serve_legacy(provider, rx, last, opened, worked).await
        }
    }

    async fn reach(&mut self) -> Result<String, String> {
        let (provider, connection) = match find_device(Some(&self.target.udid), self.target.via).await {
            Ok(x) => x,
            Err(e) => {
                self.provider = Err(e.clone());
                return Err(e);
            }
        };
        // A restart unmounts the Developer Disk Image; this is quick when it is still there.
        let _ = ensure_ddi(&provider, &self.target.version, self.target.chip).await;
        self.provider = Ok(provider);
        Ok(connection)
    }
}

/// iOS 17+: tunnel + DVT. Owns every connection while the phone is reachable.
async fn serve_dvt(
    provider: &UsbmuxdProvider,
    rx: &mut mpsc::Receiver<Cmd>,
    last: &mut Option<(f64, f64)>,
    opened: &mut dyn FnMut(&str),
    worked: &mut bool,
) -> Stop {
    let setup = async {
        let proxy = CoreDeviceProxy::connect(provider).await?;
        let rsd_port = proxy.tunnel_info().server_rsd_port;
        let adapter = proxy.create_software_tunnel()?;
        let mut adapter = adapter.to_async_handle();
        let stream = adapter.connect(rsd_port).await?;
        let mut handshake = RsdHandshake::new(stream).await?;
        let rs = RemoteServerClient::connect_rsd(&mut adapter, &mut handshake).await?;
        Ok::<_, IdeviceError>((adapter, rs))
    };
    let (adapter, mut rs) = match setup.await {
        Ok(x) => x,
        Err(e) => {
            return Stop::Open(match e {
                IdeviceError::Socket(_) | IdeviceError::NotFound => format!(
                    "Could not open the iOS 17+ developer tunnel ({}). iOS 17.0–17.3 is not supported by this version; \
                     update the iPhone or use the browser version.",
                    friendly(&e)
                ),
                other => friendly(&other),
            })
        }
    };
    let _keep_adapter_alive = adapter;
    if let Err(e) = rs.read_message(0).await {
        return Stop::Open(friendly(&e));
    }
    let mut ls = match LocationSimulationClient::new(&mut rs).await {
        Ok(c) => c,
        Err(e) => return Stop::Open(format!("{} (is the Developer Disk Image mounted?)", friendly(&e))),
    };
    if let Some((lat, lon)) = *last {
        // back after a drop: the phone went to its real location when the connection closed
        if let Err(e) = limit(ls.set(lat, lon)).await {
            return Stop::Lost(e, None);
        }
        *worked = true;
    }
    opened(DVT_TRANSPORT);
    loop {
        tokio::select! {
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { return Stop::Closed };
                let (op, reply) = cmd.split();
                let res = match op {
                    Op::Set(lat, lon) => limit(ls.set(lat, lon)).await,
                    Op::Clear => {
                        *last = None; // never put back a position the person cleared
                        limit(ls.clear()).await
                    }
                };
                if let Some(stop) = settle(op, res, reply, last, worked) {
                    return stop;
                }
            }
            // Re-send the last position now and then, so the simulated fix stays fresh.
            _ = tokio::time::sleep(Duration::from_secs(4)) => {
                if let Some((lat, lon)) = *last {
                    if let Err(e) = limit(ls.set(lat, lon)).await {
                        return Stop::Lost(e, None);
                    }
                }
            }
        }
    }
}

/// iOS 16 and older: one lockdown service connection per command.
async fn serve_legacy(
    provider: &UsbmuxdProvider,
    rx: &mut mpsc::Receiver<Cmd>,
    last: &mut Option<(f64, f64)>,
    opened: &mut dyn FnMut(&str),
    worked: &mut bool,
) -> Stop {
    let set = |lat: f64, lon: f64| async move {
        let mut s = LocationSimulationService::connect(provider).await?;
        s.set(&lat.to_string(), &lon.to_string()).await
    };
    if let Err(e) = LocationSimulationService::connect(provider).await {
        return Stop::Open(format!("{} (is the Developer Disk Image mounted?)", friendly(&e)));
    }
    if let Some((lat, lon)) = *last {
        if let Err(e) = limit(set(lat, lon)).await {
            return Stop::Lost(e, None);
        }
        *worked = true;
    }
    opened(LEGACY_TRANSPORT);
    while let Some(cmd) = rx.recv().await {
        let (op, reply) = cmd.split();
        let res = match op {
            Op::Set(lat, lon) => limit(set(lat, lon)).await,
            Op::Clear => {
                *last = None;
                limit(async {
                    let mut s = LocationSimulationService::connect(provider).await?;
                    s.clear().await
                })
                .await
            }
        };
        if let Some(stop) = settle(op, res, reply, last, worked) {
            return stop;
        }
    }
    Stop::Closed
}

/// Turns on the phone's "Show this iPhone when on Wi-Fi" setting (Wi-Fi sync), over the cable, so
/// it can be connected over Wi-Fi from then on.
pub async fn enable_wifi(udid: Option<String>) -> Result<String, String> {
    let (provider, _) = find_device(udid.as_deref(), super::Via::Usb)
        .await
        .map_err(|e| format!("Plug the iPhone in with a cable for this step. ({e})"))?;
    ensure_paired(&provider).await?;
    let pairing = provider.get_pairing_file().await.map_err(|e| friendly(&e))?;
    let mut ld = LockdownClient::connect(&provider).await.map_err(|e| friendly(&e))?;
    ld.start_session(&pairing).await.map_err(|e| friendly(&e))?;
    ld.set_value("EnableWifiConnections", true.into(), Some("com.apple.mobile.wireless_lockdown"))
        .await
        .map_err(|e| friendly(&e))?;
    Ok("Wi-Fi connections are on for this iPhone. Choose Wi-Fi in Device tools › Connect over, keep the phone \
        unlocked on the same network, and connect."
        .into())
}

pub async fn reveal_developer_mode(udid: Option<String>) -> Result<String, String> {
    let (provider, _) = find_device(udid.as_deref(), super::Via::Auto).await?;
    ensure_paired(&provider).await?;
    let mut amfi = AmfiClient::connect(&provider).await.map_err(|e| friendly(&e))?;
    amfi.reveal_developer_mode_option_in_ui().await.map_err(|e| friendly(&e))?;
    Ok("Done. On the iPhone open Settings › Privacy & Security › Developer Mode, switch it on and restart.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

    #[test]
    fn uuid_format() {
        let u = super::random_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
    }

    /// A phone whose cable a test can pull (`down`) and plug back in.
    #[derive(Clone, Default)]
    struct Fake {
        down: Arc<AtomicBool>,
        opens: Arc<AtomicU32>,
        got: Arc<Mutex<Vec<(f64, f64)>>>,
        /// dropped with the session, so a test can see the session thread end
        alive: Arc<()>,
    }

    impl Phone for Fake {
        async fn serve(
            &mut self,
            rx: &mut mpsc::Receiver<Cmd>,
            last: &mut Option<(f64, f64)>,
            opened: &mut dyn FnMut(&str),
            worked: &mut bool,
        ) -> Stop {
            if self.down.load(SeqCst) {
                return Stop::Open("No iPhone found.".into());
            }
            self.opens.fetch_add(1, SeqCst);
            if let Some(p) = *last {
                self.got.lock().unwrap().push(p);
                *worked = true;
            }
            opened("fake");
            while let Some(cmd) = rx.recv().await {
                let (op, reply) = cmd.split();
                if matches!(op, Op::Clear) {
                    *last = None;
                }
                let res = if self.down.load(SeqCst) {
                    Err("The cable was pulled.".to_string())
                } else {
                    if let Op::Set(lat, lon) = op {
                        self.got.lock().unwrap().push((lat, lon));
                    }
                    Ok(())
                };
                if let Some(stop) = settle(op, res, reply, last, worked) {
                    return stop;
                }
            }
            Stop::Closed
        }
        async fn reach(&mut self) -> Result<String, String> {
            if self.down.load(SeqCst) { Err("No iPhone found.".into()) } else { Ok("Wi-Fi".into()) }
        }
    }

    /// Short waits; gives up after 3 s.
    fn quick(_: u32, lost_for: Duration) -> Option<Duration> {
        (lost_for < Duration::from_secs(3)).then_some(Duration::from_millis(20))
    }
    /// Short waits; gives up after 0.2 s.
    fn brief(_: u32, lost_for: Duration) -> Option<Duration> {
        (lost_for < Duration::from_millis(200)).then_some(Duration::from_millis(20))
    }

    async fn start(fake: &Fake, retry: Retry) -> Result<IdeviceDriver, String> {
        let (tx, rx) = mpsc::channel(32);
        let (ready_tx, ready_rx) = oneshot::channel();
        let link = Arc::new(Mutex::new(Link::default()));
        spawn_session(fake.clone(), rx, ready_tx, link.clone(), retry)?;
        let transport = ready_rx.await.map_err(|e| e.to_string())??;
        let info = DeviceInfo { udid: "FAKE".into(), connection: "USB".into(), transport, ..Default::default() };
        Ok(IdeviceDriver { info: Some(info), tx: Some(tx), link })
    }

    async fn until(f: impl Fn() -> bool) -> bool {
        for _ in 0..250 {
            if f() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_dropped_iphone_is_reached_again_and_put_back_where_it_was() {
        let fake = Fake::default();
        let mut d = start(&fake, quick).await.unwrap();
        d.set_location(1.0, 2.0).await.unwrap();
        fake.down.store(true, SeqCst); // the cable is pulled
        assert_eq!(d.set_location(3.0, 4.0).await.unwrap_err(), crate::device::RECONNECTING);
        assert!(d.reconnecting());
        assert_eq!(d.current().unwrap().connection, "USB", "still connected while it reconnects");
        assert_eq!(d.set_location(5.0, 6.0).await.unwrap_err(), crate::device::RECONNECTING, "refused at once");
        tokio::time::sleep(Duration::from_millis(100)).await; // a few tries while it's away
        fake.down.store(false, SeqCst); // and plugged back in
        assert!(until(|| !d.reconnecting()).await);
        assert_eq!(fake.opens.load(SeqCst), 2);
        assert_eq!(*fake.got.lock().unwrap(), vec![(1.0, 2.0), (1.0, 2.0)], "back at the last position it took");
        assert_eq!(d.current().unwrap().connection, "Wi-Fi", "it came back another way");
        d.set_location(7.0, 8.0).await.unwrap();
        assert_eq!(fake.got.lock().unwrap().last(), Some(&(7.0, 8.0)));
        // a position the person cleared isn't put back after the next drop
        d.clear_location().await.unwrap();
        fake.down.store(true, SeqCst);
        assert_eq!(d.set_location(9.0, 9.0).await.unwrap_err(), crate::device::RECONNECTING);
        fake.down.store(false, SeqCst);
        assert!(until(|| !d.reconnecting()).await);
        assert_eq!(fake.got.lock().unwrap().last(), Some(&(7.0, 8.0)), "nothing sent on the way back");
        assert!(d.current().is_some());
    }

    #[tokio::test]
    async fn gives_up_when_the_iphone_stays_away() {
        let fake = Fake::default();
        let mut d = start(&fake, brief).await.unwrap();
        d.set_location(1.0, 2.0).await.unwrap();
        fake.down.store(true, SeqCst);
        assert_eq!(d.set_location(3.0, 4.0).await.unwrap_err(), crate::device::RECONNECTING);
        assert!(until(|| d.current().is_none()).await, "no longer shown as connected");
        assert!(!d.reconnecting());
        let e = d.set_location(3.0, 4.0).await.unwrap_err();
        assert!(e.contains("couldn't reconnect") && e.contains("No iPhone found"), "{e}");
        assert!(d.info.is_none() && d.tx.is_none());
        assert_eq!(d.set_location(3.0, 4.0).await.unwrap_err(), "Not connected");
        assert!(until(|| Arc::strong_count(&fake.alive) == 1).await, "the session thread ended");
    }

    #[tokio::test]
    async fn disconnecting_while_it_reconnects_ends_the_session() {
        let fake = Fake::default();
        let mut d = start(&fake, quick).await.unwrap();
        d.set_location(1.0, 2.0).await.unwrap();
        fake.down.store(true, SeqCst);
        assert!(d.set_location(3.0, 4.0).await.is_err());
        d.disconnect().await;
        assert!(until(|| Arc::strong_count(&fake.alive) == 1).await, "the session thread ended");
        assert!(!d.reconnecting() && d.current().is_none());
    }

    #[tokio::test]
    async fn a_first_connection_that_fails_says_why() {
        let fake = Fake::default();
        fake.down.store(true, SeqCst);
        assert_eq!(start(&fake, quick).await.err().unwrap(), "No iPhone found.");
        assert!(until(|| Arc::strong_count(&fake.alive) == 1).await);
    }
}

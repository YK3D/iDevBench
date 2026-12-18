//! Setup checks for the iPhone, in the order they depend on each other. Each failed check says
//! what the user can do (`user_action`) and, where a tool can do it, what an agent can do
//! (`agent_action`), so an AI agent can relay the step instead of guessing. The idea follows
//! iphone-cli's `doctor` (github.com/HyunSeob/iphone-cli, MIT).
//!
//! The checks only read: they don't pair, mount anything or change a setting. The one thing
//! they may do is start the app's own connection to the developer services over, when it has
//! stopped answering.

use super::idev;
use super::services::Services;
use idevice::{lockdown::LockdownClient, provider::IdeviceProvider, IdeviceService};
use std::time::Duration;
use serde::Serialize;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Check {
    pub id: &'static str,
    /// `ok`, `warn` (works, with a limit), `fail` or `skipped` (an earlier check failed).
    pub status: &'static str,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_action: Option<String>,
}

fn check(id: &'static str, status: &'static str, detail: impl Into<String>) -> Check {
    Check { id, status, detail: detail.into(), user_action: None, agent_action: None }
}

impl Check {
    fn user(mut self, s: &str) -> Self {
        self.user_action = Some(s.into());
        self
    }
    fn agent(mut self, s: &str) -> Self {
        self.agent_action = Some(s.into());
        self
    }
}

/// The checks that follow a failed one, marked as skipped.
fn skip_rest(out: &mut Vec<Check>, after: &str) {
    const ORDER: [&str; 11] = ["apple_device_service", "iphone_found", "trusted", "ios_version", "developer_mode", "unlocked", "developer_image", "developer_services", "apps", "screen_reading", "screen_control"];
    let from = ORDER.iter().position(|c| *c == after).map_or(ORDER.len(), |i| i + 1);
    for id in &ORDER[from..] {
        if !out.iter().any(|c| c.id == *id) {
            out.push(check(id, "skipped", format!("Not checked: {after} failed.")));
        }
    }
}

/// Whether all checks that ran passed (warnings count as passed).
pub fn healthy(checks: &[Check]) -> bool {
    checks.iter().all(|c| c.status != "fail")
}

/// The simulator needs nothing.
pub fn simulated() -> Vec<Check> {
    ["apple_device_service", "iphone_found", "trusted", "ios_version", "developer_mode", "unlocked", "developer_image", "developer_services", "apps", "screen_reading", "screen_control"]
        .into_iter()
        .map(|id| check(id, "ok", "The simulator needs no setup."))
        .collect()
}

/// Runs the checks for the phone `udid` (the first one found when `None`).
pub async fn run(udid: Option<&str>, services: &Services, mirroring_on: bool) -> Vec<Check> {
    let mut out = Vec::new();
    let mut mux = match idev::usbmux().await {
        Ok(m) => m,
        Err(e) => {
            out.push(check("apple_device_service", "fail", e).user("Install Apple Devices from the Microsoft Store (or iTunes) and open it once."));
            skip_rest(&mut out, "apple_device_service");
            return out;
        }
    };
    out.push(check("apple_device_service", "ok", "Apple's device service is running."));

    let devices = mux.get_devices().await.unwrap_or_default();
    let found = devices.iter().any(|d| udid.is_none_or(|u| u.is_empty() || d.udid == u));
    if !found {
        out.push(
            check("iphone_found", "fail", "No iPhone is connected.")
                .user("Plug the iPhone in with a cable (or connect it over Wi-Fi in Device tools) and unlock it."),
        );
        skip_rest(&mut out, "iphone_found");
        return out;
    }
    let (provider, connection) = match idev::find_device(udid, super::Via::Auto).await {
        Ok(p) => p,
        Err(e) => {
            out.push(check("iphone_found", "fail", e).user("Unplug the iPhone, plug it back in and unlock it."));
            skip_rest(&mut out, "iphone_found");
            return out;
        }
    };
    out.push(check("iphone_found", "ok", format!("Found over {connection}.")));

    let Ok(pairing) = provider.get_pairing_file().await else {
        out.push(
            check("trusted", "fail", "This computer isn't trusted by the iPhone yet.")
                .user("Unlock the iPhone, tap Trust when it asks \"Trust This Computer?\" and enter the passcode.")
                .agent("device_connect asks the iPhone to trust this computer."),
        );
        skip_rest(&mut out, "trusted");
        return out;
    };
    let session = async {
        let mut ld = LockdownClient::connect(&provider).await?;
        ld.start_session(&pairing).await?;
        Ok::<_, idevice::IdeviceError>(ld)
    }
    .await;
    let mut ld = match session {
        Ok(ld) => ld,
        Err(e) => {
            out.push(
                check("trusted", "fail", idev::friendly(&e))
                    .user("Unlock the iPhone. If it keeps failing, unplug it, plug it back in and tap Trust again."),
            );
            skip_rest(&mut out, "trusted");
            return out;
        }
    };
    out.push(check("trusted", "ok", "The iPhone trusts this computer."));

    let version = ld.get_value(Some("ProductVersion"), None).await.ok().and_then(|v| v.as_string().map(String::from)).unwrap_or_default();
    let major = idev::major(&version);
    out.push(if major >= 17 {
        check("ios_version", "ok", format!("iOS {version}."))
    } else {
        check("ios_version", "warn", format!("iOS {version}: location works; apps, the clipboard, screenshots and screen control need iOS 17 or newer."))
    });

    if major >= 16 {
        let on = ld.get_value(Some("DeveloperModeStatus"), Some("com.apple.security.mac.amfi")).await.ok().and_then(|v| v.as_boolean());
        match on {
            Some(true) => out.push(check("developer_mode", "ok", "Developer Mode is on.")),
            Some(false) => {
                out.push(
                    check("developer_mode", "fail", "Developer Mode is off.")
                        .user("On the iPhone open Settings › Privacy & Security › Developer Mode, switch it on and restart the phone.")
                        .agent("device_reveal_developer_mode makes the switch appear when it is missing."),
                );
                skip_rest(&mut out, "developer_mode");
                return out;
            }
            None => out.push(check("developer_mode", "warn", "Could not read whether Developer Mode is on.")),
        }
    } else {
        out.push(check("developer_mode", "ok", "Not needed before iOS 16."));
    }
    // True while the phone is locked with a passcode (see `idev::passcode_locked`).
    let locked = tokio::time::timeout(Duration::from_secs(3), ld.get_value(Some("PasswordProtected"), None)).await.ok().and_then(|v| v.ok()).and_then(|v| v.as_boolean());
    drop(ld);
    out.push(unlocked_check(locked));

    out.push(image_check(idev::ddi_mounted(&provider, &version).await, locked));

    if major >= 17 {
        let udid = udid.map(String::from);
        let first = services.ping(udid.clone()).await;
        let answer = match first {
            Err(_) if locked != Some(true) => {
                // Stuck rather than locked: start the services over and ask once more.
                services.reset();
                services.ping(udid.clone()).await.map(|()| true)
            }
            other => other.map(|()| false),
        };
        out.push(services_check(answer, locked));
        if out.last().is_some_and(|c| c.status == "fail") {
            skip_rest(&mut out, "developer_services");
            return out;
        }
        out.push(apps_check(services.apps(udid.clone(), false).await.map(|a| a.len())));
        out.push(if locked == Some(true) {
            check("screen_reading", "skipped", "Not checked: the iPhone is locked.").user("Unlock the iPhone, then check again.")
        } else {
            reading_check(services.ui(udid, true, false, false).await.map(|s| (s.elements.len(), s.reader_restarted)))
        });
    } else {
        for id in ["developer_services", "apps", "screen_reading"] {
            out.push(check(id, "skipped", "Needs iOS 17 or newer."));
        }
    }

    out.push(if mirroring_on {
        check("screen_control", "ok", "Screen mirroring is on, so touches and keys reach the iPhone.")
    } else if major >= 27 {
        check("screen_control", "warn", "Screen mirroring is off; touches and keys need it.").agent("screen_start turns it on.")
    } else {
        check("screen_control", "skipped", format!("Screen mirroring and control need iOS 27 or newer (this iPhone has iOS {version})."))
    });
    out
}

/// Whether the iPhone is unlocked (`PasswordProtected` is true while it is locked).
fn unlocked_check(locked: Option<bool>) -> Check {
    match locked {
        Some(false) => check("unlocked", "ok", "The iPhone is unlocked."),
        Some(true) => check("unlocked", "warn", "The iPhone is locked: reading the screen and some checks below need it unlocked.")
            .user("Unlock the iPhone and keep it unlocked while an agent uses it.")
            .agent("Ask the person to unlock the iPhone; don't enter a passcode they haven't given you."),
        None => check("unlocked", "warn", "Could not read whether the iPhone is locked."),
    }
}

/// When the phone's app service or screen reader stopped answering, a replug didn't bring it
/// back on a test iPhone; restarting the phone did.
const RESTART_PHONE: &str = "Restart the iPhone, then check again (unplugging it isn't enough).";

/// Listing the apps (the number found, or why it failed).
fn apps_check(answer: Result<usize, String>) -> Check {
    match answer {
        Ok(n) => check("apps", "ok", format!("The app list answers ({n} apps).")),
        Err(e) => check("apps", "warn", e).user(RESTART_PHONE),
    }
}

/// One fresh reading of the screen (its number of elements and whether the phone's screen
/// reader had to be restarted, or why it failed).
fn reading_check(answer: Result<(usize, bool), String>) -> Check {
    match answer {
        Ok((n, false)) => check("screen_reading", "ok", format!("The screen reads ({n} elements).")),
        Ok((n, true)) => check("screen_reading", "ok", format!("The screen reads ({n} elements): the iPhone's screen reader had stopped answering, so it was restarted.")),
        Err(e) => check("screen_reading", "warn", e)
            .user(RESTART_PHONE)
            .agent("screen_screenshot still shows the screen."),
    }
}

/// The Developer Disk Image check, from the phone's answer (see `idev::ddi_mounted`) and
/// whether the phone is locked.
fn image_check(mounted: Result<bool, String>, locked: Option<bool>) -> Check {
    match mounted {
        Ok(true) => check("developer_image", "ok", "The Developer Disk Image is mounted."),
        Ok(false) => check("developer_image", "warn", "The Developer Disk Image isn't mounted; the app mounts it when needed (it downloads it the first time).")
            .agent("device_mount_image mounts it now."),
        Err(_) if locked == Some(true) => {
            check("developer_image", "warn", "The iPhone is locked, so the Developer Disk Image couldn't be checked.").user("Unlock the iPhone, then check again.")
        }
        Err(e) => check("developer_image", "warn", format!("{e} (the iPhone's disk-image service didn't answer)"))
            .user("Unplug the iPhone, plug it back in and check again."),
    }
}

/// The developer services check: `Ok(true)` when they answered only after being started over.
fn services_check(answer: Result<bool, String>, locked: Option<bool>) -> Check {
    match answer {
        Ok(false) => check("developer_services", "ok", "The developer services answer (apps, clipboard, screenshots)."),
        Ok(true) => check("developer_services", "ok", "The developer services answer again: they had stopped answering, so they were started over."),
        Err(e) if locked == Some(true) => {
            check("developer_services", "fail", e).user("Unlock the iPhone and keep it unlocked, then check again.").agent("Ask the person to unlock the iPhone.")
        }
        Err(e) => check("developer_services", "fail", e)
            .user("The iPhone is unlocked but its developer services don't answer: unplug it, plug it back in, then check again.")
            .agent("device_connect starts the connection to the iPhone over; if this check still fails, ask the person to replug the iPhone."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_checks_are_skipped_after_a_failure() {
        let mut out = vec![check("apple_device_service", "ok", ""), check("iphone_found", "fail", "")];
        skip_rest(&mut out, "iphone_found");
        let ids: Vec<&str> = out.iter().map(|c| c.id).collect();
        assert_eq!(ids, ["apple_device_service", "iphone_found", "trusted", "ios_version", "developer_mode", "unlocked", "developer_image", "developer_services", "apps", "screen_reading", "screen_control"]);
        assert!(out[2..].iter().all(|c| c.status == "skipped"));
        assert!(!healthy(&out));
        assert!(healthy(&simulated()));
        assert_eq!(serde_json::to_value(check("a", "ok", "x")).unwrap(), serde_json::json!({"id": "a", "status": "ok", "detail": "x"}));
    }

    #[test]
    fn advice_tells_a_locked_phone_from_a_stuck_one() {
        assert_eq!(image_check(Ok(true), None).status, "ok");
        assert!(image_check(Ok(false), None).agent_action.unwrap().contains("device_mount_image"));
        assert!(image_check(Err("x".into()), Some(true)).user_action.unwrap().contains("Unlock"));
        assert!(image_check(Err("x".into()), Some(false)).user_action.unwrap().contains("Unplug"));
        assert!(image_check(Err("x".into()), None).user_action.unwrap().contains("Unplug"));

        assert_eq!(services_check(Ok(false), Some(false)).status, "ok");
        assert!(services_check(Ok(true), Some(false)).detail.contains("started over"));
        let locked = services_check(Err("no".into()), Some(true));
        assert_eq!((locked.status, locked.detail.as_str()), ("fail", "no"));
        assert!(locked.user_action.unwrap().contains("Unlock"));
        let stuck = services_check(Err("no".into()), Some(false));
        assert!(stuck.user_action.unwrap().contains("unplug"));
        assert!(stuck.agent_action.unwrap().contains("device_connect"));
    }

    #[test]
    fn says_whether_the_phone_is_locked_and_what_works() {
        // The setup check looked the same locked and unlocked; now one line differs.
        assert_eq!(unlocked_check(Some(false)).status, "ok");
        let locked = unlocked_check(Some(true));
        assert_eq!(locked.status, "warn");
        assert!(locked.user_action.unwrap().contains("Unlock"));
        assert_eq!(unlocked_check(None).status, "warn");

        assert!(apps_check(Ok(42)).detail.contains("42 apps"));
        let apps = apps_check(Err("no".into()));
        assert_eq!(apps.status, "warn");
        assert!(apps.user_action.unwrap().contains("Restart the iPhone"));
        assert_eq!(reading_check(Ok((12, false))).status, "ok");
        assert!(reading_check(Ok((12, true))).detail.contains("restarted"));
        let failed = reading_check(Err("slow".into()));
        assert_eq!((failed.status, failed.detail.as_str()), ("warn", "slow"));
        assert!(failed.agent_action.unwrap().contains("screen_screenshot"));
    }
}

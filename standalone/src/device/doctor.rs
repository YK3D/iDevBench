//! Setup checks for the iPhone, in the order they depend on each other. Each failed check says
//! what the user can do (`user_action`) and, where a tool can do it, what an agent can do
//! (`agent_action`), so an AI agent can relay the step instead of guessing. The idea follows
//! iphone-cli's `doctor` (github.com/HyunSeob/iphone-cli, MIT).
//!
//! The checks only read: they don't pair, mount anything or change a setting.

use super::idev;
use super::services::Services;
use idevice::{lockdown::LockdownClient, mobile_image_mounter::ImageMounter, provider::IdeviceProvider, IdeviceService};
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
    const ORDER: [&str; 8] = ["apple_device_service", "iphone_found", "trusted", "ios_version", "developer_mode", "developer_image", "developer_services", "screen_control"];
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
    ["apple_device_service", "iphone_found", "trusted", "ios_version", "developer_mode", "developer_image", "developer_services", "screen_control"]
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
    drop(ld);

    let kind = if major >= 17 { "Personalized" } else { "Developer" };
    let mounted = match ImageMounter::connect(&provider).await {
        Ok(mut m) => m.lookup_image(kind).await.map(|s| !s.is_empty()).ok(),
        Err(_) => None,
    };
    out.push(match mounted {
        Some(true) => check("developer_image", "ok", "The Developer Disk Image is mounted."),
        Some(false) => check("developer_image", "warn", "The Developer Disk Image isn't mounted; the app mounts it when needed (it downloads it the first time).")
            .agent("device_mount_image mounts it now."),
        None => check("developer_image", "warn", "Could not check the Developer Disk Image (is the iPhone locked?).").user("Unlock the iPhone."),
    });

    if major >= 17 {
        match services.ping(udid.map(String::from)).await {
            Ok(()) => out.push(check("developer_services", "ok", "The developer services answer (apps, clipboard, screenshots).")),
            Err(e) => {
                out.push(check("developer_services", "fail", e).user("Unlock the iPhone and keep it unlocked, then check again."));
                skip_rest(&mut out, "developer_services");
                return out;
            }
        }
    } else {
        out.push(check("developer_services", "skipped", "Needs iOS 17 or newer."));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_checks_are_skipped_after_a_failure() {
        let mut out = vec![check("apple_device_service", "ok", ""), check("iphone_found", "fail", "")];
        skip_rest(&mut out, "iphone_found");
        let ids: Vec<&str> = out.iter().map(|c| c.id).collect();
        assert_eq!(ids, ["apple_device_service", "iphone_found", "trusted", "ios_version", "developer_mode", "developer_image", "developer_services", "screen_control"]);
        assert!(out[2..].iter().all(|c| c.status == "skipped"));
        assert!(!healthy(&out));
        assert!(healthy(&simulated()));
        assert_eq!(serde_json::to_value(check("a", "ok", "x")).unwrap(), serde_json::json!({"id": "a", "status": "ok", "detail": "x"}));
    }
}

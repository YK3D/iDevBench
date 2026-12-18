//! The screen as elements, for AI agents and other programs: what `GET /api/ui/tree` answers,
//! finding an element by selector, where to touch it, and the simulator's screens.

use crate::ax::{
    selector::{dedupe_targets, Selector},
    tree::{AppInfo, Element, Rect, Screen},
};
use serde_json::{json, Value};

/// Where to touch `el` on the screenshot, as fractions (the coordinates `/api/screen/input`
/// takes): an app's frames are in the screen as it is turned, the system's surfaces' in the
/// panel's own orientation. `None` when the element has no frame, is off the screen, or the
/// screen is turned and `rotation` isn't known.
///
/// An app's element partly off the screen is touched in the middle of its visible part, and
/// below the status bar when part of it is there (a Safari tab half above the screen got its
/// frame's centre, under the status bar, and the touch scrolled the grid instead).
pub fn tap_point(screen: &Screen, el: &Element, rotation: Option<u16>) -> Option<(f64, f64)> {
    let f = el.frame?;
    if screen.is_system(el) {
        return point_on(screen, el, f.center(), rotation);
    }
    let (w, h) = space_size(screen, el)?;
    let clip = |top: f64, bottom: f64| {
        let (x0, x1, y0, y1) = (f.x.max(0.0), (f.x + f.w).min(w), f.y.max(top), (f.y + f.h).min(bottom));
        (x0 <= x1 && y0 <= y1).then_some(((x0 + x1) / 2.0, (y0 + y1) / 2.0))
    };
    // Upright, the status bar and the home indicator take the top and bottom of the screen.
    let band = if w <= h { clip(0.06 * h, 0.97 * h) } else { None };
    point_on(screen, el, band.or_else(|| clip(0.0, h))?, rotation)
}

/// Where the point `(px, py)`, in the points of `el`'s own space, is on the screenshot.
pub fn point_on(screen: &Screen, el: &Element, (cx, cy): (f64, f64), rotation: Option<u16>) -> Option<(f64, f64)> {
    let (w, h) = space_size(screen, el)?;
    let (u, v) = ((cx / w).clamp(0.0, 1.0), (cy / h).clamp(0.0, 1.0));
    if screen.is_system(el) {
        return Some((u, v));
    }
    let rotation = match rotation {
        Some(r) => r,
        None if w <= h => 0, // upright: no turn to know
        None => return None,
    };
    Some(match rotation {
        90 => (v, 1.0 - u),
        180 => (1.0 - u, 1.0 - v),
        270 => (1.0 - v, u),
        _ => (u, v),
    })
}

/// The size of the space `el`'s frame is in: its application's frame.
fn space_size(screen: &Screen, el: &Element) -> Option<(f64, f64)> {
    let pid = el.app_pid.unwrap_or(el.pid);
    let app = screen.elements.iter().find(|e| e.role == "application" && e.pid == pid).and_then(|e| e.frame);
    let (w, h) = app.map(|f| (f.x + f.w, f.y + f.h)).unwrap_or((screen.width, screen.height));
    (w > 0.0 && h > 0.0).then_some((w, h))
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// One element as agents see it: no handles they can't use, frames in points, and `x`, `y`
/// to touch it with `screen_tap`.
pub fn element_json(screen: &Screen, el: &Element, rotation: Option<u16>) -> Value {
    let mut v = json!({"id": el.id, "role": el.role});
    let o = v.as_object_mut().unwrap();
    for (k, s) in [("label", &el.label), ("value", &el.value), ("identifier", &el.identifier), ("hint", &el.hint)] {
        if let Some(s) = s {
            o.insert(k.into(), json!(s));
        }
    }
    if !el.enabled {
        o.insert("enabled".into(), json!(false));
    }
    if el.selected {
        o.insert("selected".into(), json!(true));
    }
    if el.focused {
        o.insert("focused".into(), json!(true));
    }
    if let Some(f) = el.frame {
        o.insert("frame".into(), json!([f.x, f.y, f.w, f.h]));
    }
    if let Some((x, y)) = tap_point(screen, el, rotation) {
        o.insert("x".into(), json!(round3(x)));
        o.insert("y".into(), json!(round3(y)));
    }
    if let Some(p) = &el.parent {
        o.insert("parent".into(), json!(p));
    }
    v
}

fn app_json(a: &AppInfo) -> Value {
    json!({"name": a.name, "pid": a.pid})
}

/// The whole reading: the app in front (`name` null: one of the system's surfaces, such as the
/// Home Screen, Control Centre, the lock screen or a system alert), its elements, and what is
/// focused for typing.
pub fn view(screen: &Screen, rotation: Option<u16>) -> Value {
    let elements: Vec<&Element> = screen.elements.iter().filter(|e| e.role != "application").collect();
    let focused = elements.iter().find(|e| e.focused).map(|e| e.id.clone());
    let mut v = json!({
        "app": screen.apps.first().map(app_json),
        "apps": screen.apps.iter().map(app_json).collect::<Vec<_>>(),
        "size": [screen.width, screen.height],
        "rotation": rotation,
        "focused": focused,
        "elements": elements.iter().map(|e| element_json(screen, e, rotation)).collect::<Vec<_>>(),
    });
    let mut notes = Vec::new();
    if screen.reader_restarted {
        notes.push("The iPhone's screen reader had stopped answering, so it was restarted for this reading.");
    }
    let covered = coverage(screen);
    if !elements.is_empty() {
        v["coverage"] = json!(round3(covered));
    }
    if screen.locked == Some(true) {
        v["locked"] = json!(true);
        notes.push("The iPhone is locked (Lock Screen). Ask the person to unlock it; don't enter a passcode they haven't given you.");
    } else if elements.is_empty() {
        notes.push("No elements: this screen has none to read (a game, video, the camera, or a locked phone). Use screen_screenshot.");
    }
    if !elements.is_empty() && covered < THIN && screen.locked != Some(true) {
        notes.push("Few elements describe this screen (it is drawn without them, as in games or maps): use screen_screenshot to see it.");
    }
    if rotation.is_none() && screen.width > screen.height {
        notes.push("The iPhone is turned and screen mirroring is off, so x and y are left out.");
    }
    if !notes.is_empty() {
        v["note"] = json!(notes.join(" "));
    }
    v
}

/// Below this coverage, a reading leaves most of the screen undescribed.
const THIN: f64 = 0.1;

/// How much of the screen the elements with a label or value describe, from 0 to 1: the share
/// of points on a grid over the screen that lie in one. Containers as large as most of the screen
/// don't count (a container's frame says nothing about what is in it). Settings measured about
/// 0.4 (blank margins around its rows) and a web page in Safari 0.67, so only a screen drawn
/// without elements comes out low. After iCTRL's `ax_coverage`.
pub fn coverage(screen: &Screen) -> f64 {
    let (w, h) = (screen.width, screen.height);
    if w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    let frames: Vec<Rect> = screen
        .elements
        .iter()
        .filter(|e| e.role != "application" && (e.label.is_some() || e.value.is_some()))
        .filter_map(|e| e.frame)
        .filter(|f| f.w * f.h < 0.6 * w * h)
        .collect();
    let (cols, rows) = (24, 48);
    let mut hit = 0;
    for r in 0..rows {
        for c in 0..cols {
            let (x, y) = ((c as f64 + 0.5) * w / cols as f64, (r as f64 + 0.5) * h / rows as f64);
            if frames.iter().any(|f| x >= f.x && x < f.x + f.w && y >= f.y && y < f.y + f.h) {
                hit += 1;
            }
        }
    }
    hit as f64 / (cols * rows) as f64
}

/// What an agent gets when a selector finds no element or several: why, and what is there.
#[derive(Debug)]
pub struct NotOne {
    pub code: &'static str,
    pub message: String,
    pub candidates: Vec<Value>,
}

/// The one element `sel` names. Matches that are the same target (a cell and its label) count
/// once; real ambiguity is an error listing the candidates, never a guess.
pub fn resolve<'a>(screen: &'a Screen, sel: &Selector, rotation: Option<u16>) -> Result<&'a Element, NotOne> {
    let found = dedupe_targets(sel.find(screen));
    match found.as_slice() {
        [one] => Ok(one),
        [] => {
            let wanted = sel.describe().to_lowercase();
            let words: Vec<&str> = wanted.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2 && !["label", "value", "role", "within", "index"].contains(w)).collect();
            let near: Vec<Value> = screen
                .elements
                .iter()
                .filter(|e| e.role != "application")
                .filter(|e| e.label.as_deref().is_some_and(|l| words.iter().any(|w| l.to_lowercase().contains(w))))
                .take(8)
                .map(|e| element_json(screen, e, rotation))
                .collect();
            let labels: Vec<&str> = screen.elements.iter().filter(|e| e.role != "application").filter_map(|e| e.label.as_deref()).take(15).collect();
            Err(NotOne {
                code: "not_found",
                message: format!(
                    "Nothing on the screen matches {}. On screen: {}.",
                    sel.describe(),
                    if labels.is_empty() { "no labelled elements".to_string() } else { labels.join(", ") }
                ),
                candidates: near,
            })
        }
        many => Err(NotOne {
            code: "ambiguous",
            message: format!("{} elements match {}: add role=, within= or index= to pick one.", many.len(), sel.describe()),
            candidates: many.iter().take(10).map(|e| element_json(screen, e, rotation)).collect(),
        }),
    }
}

// ------------------------------------------------------------------ the simulator's screens

/// Logical size of the simulated iPhone, in points.
pub const SIM_SIZE: (f64, f64) = (390.0, 844.0);
const SYSTEM_PID: i64 = 40;

fn sim_el(id: &str, role: &str, label: &str, frame: (f64, f64, f64, f64), pid: i64, parent: &str) -> Element {
    Element {
        id: id.into(),
        role: role.into(),
        label: (!label.is_empty()).then(|| label.to_string()),
        value: None,
        identifier: None,
        hint: None,
        frame: Some(Rect { x: frame.0, y: frame.1, w: frame.2, h: frame.3 }),
        traits: vec![],
        enabled: true,
        selected: false,
        focused: false,
        parent: (!parent.is_empty()).then(|| parent.to_string()),
        depth: u32::from(!parent.is_empty()),
        pid,
        on_screen: true,
        raw: None,
        key: None,
        app_pid: Some(pid),
    }
}

/// The simulated screen: the Home Screen when no app is open, else a page of the app in front.
/// Settings has a General page, a Wi-Fi row and an Airplane Mode switch to try selectors on.
pub fn sim_screen(front: Option<(&str, &str)>, page: &str, airplane: bool, search: &str) -> Screen {
    let (w, h) = SIM_SIZE;
    let mut s = Screen { width: w, height: h, apps: Vec::new(), elements: Vec::new(), locked: None, reader_restarted: false };
    let Some((bundle, name)) = front else {
        s.apps.push(AppInfo { pid: SYSTEM_PID, name: None, bundle_id: None });
        s.elements.push(sim_el("home", "application", "", (0.0, 0.0, w, h), SYSTEM_PID, ""));
        for (i, (_, n)) in crate::device::services::SimPhone::apps().iter().map(|a| (a.bundle_id.clone(), a.name.clone())).enumerate() {
            let (col, row) = ((i % 4) as f64, (i / 4) as f64);
            let id = format!("icon{i}");
            s.elements.push(sim_el(&id, "button", &n, (27.0 + col * 90.0, 80.0 + row * 100.0, 64.0, 64.0), SYSTEM_PID, "home"));
        }
        return s;
    };
    let pid = 500 + (bundle.len() as i64 % 50);
    s.apps.push(AppInfo { pid, name: Some(name.into()), bundle_id: Some(bundle.into()) });
    s.elements.push(sim_el("app", "application", name, (0.0, 0.0, w, h), pid, ""));
    let row = |id: &str, role: &str, label: &str, y: f64| sim_el(id, role, label, (16.0, y, w - 32.0, 44.0), pid, "app");
    if bundle == "com.apple.Preferences" && page == "general" {
        s.elements.push(sim_el("back", "button", "Settings", (8.0, 50.0, 90.0, 44.0), pid, "app"));
        s.elements.last_mut().unwrap().traits = vec!["button".into(), "back_button".into()];
        s.elements.push(sim_el("title", "header", "General", (150.0, 55.0, 90.0, 34.0), pid, "app"));
        s.elements.push(row("about", "button", "About", 140.0));
        s.elements.push(row("update", "button", "Software Update", 184.0));
    } else if bundle == "com.apple.Preferences" {
        s.elements.push(sim_el("title", "header", "Settings", (16.0, 100.0, 120.0, 41.0), pid, "app"));
        let mut field = sim_el("search", "search_field", "Search", (16.0, 150.0, w - 32.0, 36.0), pid, "app");
        field.value = Some(search.to_string());
        field.focused = page == "search";
        s.elements.push(field);
        let mut switch = row("airplane", "switch", "Airplane Mode", 220.0);
        switch.value = Some(if airplane { "1" } else { "0" }.into());
        s.elements.push(switch);
        let mut wifi = row("wifi", "button", "Wi-Fi, HomeNet", 264.0);
        wifi.identifier = Some("com.apple.settings.wifi".into());
        s.elements.push(wifi);
        s.elements.push(row("general", "button", "General", 330.0));
        s.elements.push(row("privacy", "button", "Privacy & Security", 374.0));
    } else {
        s.elements.push(sim_el("title", "header", name, (16.0, 100.0, 200.0, 41.0), pid, "app"));
        s.elements.push(sim_el("done", "button", "Done", (w - 80.0, 50.0, 64.0, 44.0), pid, "app"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turned() -> Screen {
        // A landscape app (852 x 393) over the system's own surface (393 x 852, the panel).
        let mut s = Screen { width: 852.0, height: 852.0, apps: vec![], elements: vec![], locked: None, reader_restarted: false };
        s.apps.push(AppInfo { pid: 7, name: Some("Maps".into()), bundle_id: None });
        s.apps.push(AppInfo { pid: 1, name: None, bundle_id: None });
        s.elements.push(sim_el("app", "application", "Maps", (0.0, 0.0, 852.0, 393.0), 7, ""));
        s.elements.push(sim_el("sys", "application", "", (0.0, 0.0, 393.0, 852.0), 1, ""));
        s.elements.push(sim_el("btn", "button", "Go", (639.0 - 20.0, 98.25 - 20.0, 40.0, 40.0), 7, "app"));
        s.elements.push(sim_el("bar", "button", "Status", (196.5 - 10.0, 10.0, 20.0, 20.0), 1, "sys"));
        s
    }

    #[test]
    fn tap_points_follow_the_turn_for_apps_and_not_for_the_system() {
        let s = turned();
        let go = s.by_id("btn").unwrap();
        // (u, v) = (0.75, 0.25) on the turned screen
        assert_eq!(tap_point(&s, go, Some(0)).map(|(x, y)| (round3(x), round3(y))), Some((0.75, 0.25)));
        assert_eq!(tap_point(&s, go, Some(90)).map(|(x, y)| (round3(x), round3(y))), Some((0.25, 0.25)));
        assert_eq!(tap_point(&s, go, Some(270)).map(|(x, y)| (round3(x), round3(y))), Some((0.75, 0.75)));
        assert_eq!(tap_point(&s, go, None), None, "turned, and the turn isn't known");
        let bar = s.by_id("bar").unwrap();
        assert_eq!(tap_point(&s, bar, None).map(|(x, y)| (round3(x), round3(y))), Some((0.5, 0.023)));
    }

    #[test]
    fn partly_hidden_elements_are_touched_where_they_show() {
        let mut s = sim_screen(Some(("com.apple.mobilesafari", "Safari")), "", false, "");
        let pid = s.apps[0].pid;
        for (id, frame) in [
            ("half", (20.0, -68.5, 170.0, 260.0)), // a tab half above the screen
            ("top", (20.0, 10.0, 40.0, 30.0)),     // only where the status bar is (a full-screen app)
            ("gone", (20.0, -300.0, 40.0, 30.0)),
            ("whole", (20.0, 300.0, 100.0, 50.0)),
        ] {
            s.elements.push(sim_el(id, "button", id, frame, pid, "app"));
        }
        let (w, h) = (s.width, s.height);
        let at = |id: &str| tap_point(&s, s.by_id(id).unwrap(), Some(0));
        let (_, y) = at("half").unwrap();
        assert!(y > 0.06 && y < (260.0 - 68.5) / h, "{y}");
        assert_eq!(at("top").map(|(_, y)| round3(y)), Some(round3(25.0 / h)), "the screen is the fallback");
        assert_eq!(at("gone"), None);
        assert_eq!(at("whole").map(|(x, y)| (round3(x), round3(y))), Some((round3(70.0 / w), round3(325.0 / h))));
    }

    #[test]
    fn selectors_pick_one_element_or_explain() {
        let s = sim_screen(Some(("com.apple.Preferences", "Settings")), "", false, "");
        let pick = |q: &str| resolve(&s, &Selector::parse(q).unwrap(), Some(0));
        assert_eq!(pick("General").unwrap().id, "general");
        assert_eq!(pick("Wi-Fi").unwrap().id, "wifi");
        let none = pick("Bluetooth").unwrap_err();
        assert_eq!(none.code, "not_found");
        assert!(none.message.contains("General"), "{}", none.message);
        let many = pick("role=button").unwrap_err();
        assert_eq!((many.code, many.candidates.len()), ("ambiguous", 3));
        let v = view(&s, Some(0));
        assert_eq!(v["app"]["name"], "Settings");
        let general = v["elements"].as_array().unwrap().iter().find(|e| e["id"] == "general").unwrap();
        assert_eq!((general["x"].as_f64(), general["frame"][1].as_f64()), (Some(0.5), Some(330.0)));
        assert!(view(&Screen { width: 1.0, height: 1.0, apps: vec![], elements: vec![], locked: None, reader_restarted: false }, None)["note"].as_str().unwrap().contains("screenshot"));
        let locked = view(&Screen { width: 1.0, height: 1.0, apps: vec![], elements: vec![], locked: Some(true), reader_restarted: false }, None);
        assert_eq!(locked["locked"], true);
        assert!(locked["note"].as_str().unwrap().contains("unlock"));
        let unlocked = view(&Screen { width: 1.0, height: 1.0, apps: vec![], elements: vec![], locked: Some(false), reader_restarted: false }, None);
        assert!(unlocked.get("locked").is_none());
        assert!(unlocked["note"].as_str().unwrap().contains("screenshot"));
    }

    #[test]
    fn says_when_few_elements_describe_the_screen() {
        let settings = sim_screen(Some(("com.apple.Preferences", "Settings")), "", false, "");
        let v = view(&settings, Some(0));
        assert!(v["coverage"].as_f64().unwrap() > THIN, "{v}");
        assert!(v.get("note").is_none_or(|n| !n.as_str().unwrap().contains("Few elements")), "{v}");
        // A screen drawn without elements (a game, a map): one big area and a small labelled button.
        let mut web = Screen { width: 390.0, height: 844.0, apps: vec![], elements: vec![], locked: None, reader_restarted: true };
        web.elements.push(sim_el("page", "other", "game", (0.0, 0.0, 390.0, 844.0), 1, ""));
        web.elements.push(sim_el("back", "button", "Back", (0.0, 50.0, 44.0, 44.0), 1, ""));
        assert!(coverage(&web) < THIN);
        let note = view(&web, Some(0))["note"].as_str().unwrap().to_string();
        assert!(note.contains("Few elements") && note.contains("restarted"), "{note}");
        assert_eq!(coverage(&Screen { width: 0.0, height: 0.0, apps: vec![], elements: vec![], locked: None, reader_restarted: false }), 0.0);
    }
}

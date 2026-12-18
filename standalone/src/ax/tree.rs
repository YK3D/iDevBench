//! Turn a raw dump into the element list `GET /api/ui/tree` answers.
//! Adapted from iphone-cli (https://github.com/HyunSeob/iphone-cli), MIT License,
//! Copyright (c) 2026 HyunSeob; the licence is in docs/licenses/iphone-cli.txt.
//! iDevBench reads one display; the multi-display (iPhone Duo) handling is left out.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{
    archive::Ka,
    attrs::{self, traits},
    dump::{Dump, ObjKey, RawElement},
};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    pub fn area(&self) -> f64 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = (self.x + self.w).min(other.x + other.w);
        let y2 = (self.y + self.h).min(other.y + other.h);
        (x2 > x1 && y2 > y1).then_some(Rect {
            x: x1,
            y: y1,
            w: x2 - x1,
            h: y2 - y1,
        })
    }

    /// Parse `{{x, y}, {w, h}}`.
    pub fn parse(s: &str) -> Option<Rect> {
        let nums: Vec<f64> = s
            .split(|c: char| c == '{' || c == '}' || c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .map(|p| p.parse::<f64>())
            .collect::<Result<_, _>>()
            .ok()?;
        if nums.len() != 4 || nums.iter().any(|n| !n.is_finite()) {
            return None;
        }
        Some(Rect {
            x: round1(nums[0]),
            y: round1(nums[1]),
            w: round1(nums[2]),
            h: round1(nums[3]),
        })
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Element {
    /// Short handle for this element, stable while the element lives.
    pub id: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Rect>,
    #[serde(default)]
    pub traits: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focused: bool,
    /// `id` of the parent element, absent for an application.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default)]
    pub depth: u32,
    #[serde(default)]
    pub pid: i64,
    /// False when the element lies outside the screen.
    #[serde(default = "yes")]
    pub on_screen: bool,
    /// Every numbered attribute, only with `--raw`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<serde_json::Value>,
    /// The phone's name for the element, to ask it about one attribute.
    #[serde(skip)]
    pub key: Option<ObjKey>,
    /// pid of the application element this one was reached from, taken while
    /// walking the whole tree (before elements off screen are left out). A web
    /// view's elements have their web process's pid but the app's here.
    #[serde(skip)]
    pub app_pid: Option<i64>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppInfo {
    pub pid: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Screen {
    /// Logical screen size in points.
    pub width: f64,
    pub height: f64,
    pub apps: Vec<AppInfo>,
    pub elements: Vec<Element>,
    /// Whether the phone is locked, when it was asked (system surfaces and empty readings only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,    /// The phone's screen reader had stopped answering and was restarted for this reading.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reader_restarted: bool,
}

/// Role, label, value and rounded frame of one element.
pub type ElementSignature = (String, Option<String>, Option<String>, Option<(i64, i64, i64, i64)>);

#[derive(Debug, Clone, Copy, Default)]
pub struct BuildOptions {
    /// Keep elements that lie outside the screen and walk hidden children.
    pub include_offscreen: bool,
    /// Attach every numbered attribute to each element.
    pub raw: bool,
}

fn handle(key: &ObjKey) -> String {
    // Fold the 64-bit object id and the pid into 32 bits; unique enough within
    // one screen, and `Screen::build` de-duplicates the rare collision.
    let mut h = key.object_id ^ (key.object_id >> 32) ^ ((key.pid as u64) << 17);
    h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{:08x}", (h >> 32) as u32)
}

/// A readable value, including an empty or whitespace-only string. Missing
/// attributes and unsupported values are not evidence of an empty field.
pub(crate) fn value_text(v: Option<&Ka>) -> Option<String> {
    Some(match v? {
        Ka::Str(s) => s.clone(),
        other @ Ka::Obj { .. } => other.text()?,
        Ka::Int(i) => i.to_string(),
        Ka::UInt(u) => u.to_string(),
        Ka::Real(r) => r.to_string(),
        _ => return None,
    })
}

pub(crate) fn text(v: Option<&Ka>) -> Option<String> {
    let s = value_text(v)?;
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn frame_of(raw: &RawElement) -> Option<Rect> {
    raw.attrs
        .get(&attrs::FRAME)
        .and_then(|v| v.get("NS.rectval"))
        .and_then(|v| v.as_str())
        .and_then(Rect::parse)
}

pub(crate) fn children_of(raw: &RawElement, include_offscreen: bool) -> Vec<ObjKey> {
    let pick = |n: i64| -> Vec<ObjKey> {
        raw.attrs
            .get(&n)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(ObjKey::from_ka).collect())
            .unwrap_or_default()
    };
    let (first, second) = if include_offscreen {
        (attrs::CHILDREN, attrs::VISIBLE_CHILDREN)
    } else {
        (attrs::VISIBLE_CHILDREN, attrs::CHILDREN)
    };
    let list = pick(first);
    if list.is_empty() { pick(second) } else { list }
}

impl Screen {
    pub fn build(dump: &Dump, opts: BuildOptions) -> Screen {
        let mut screen = Screen {
            width: 0.0,
            height: 0.0,
            apps: Vec::new(),
            elements: Vec::new(),
            locked: None,
            reader_restarted: false,
        };
        // The screen is as large as the largest application frame.
        for key in &dump.applications {
            if let Some(f) = dump.elements.get(key).and_then(frame_of) {
                screen.width = screen.width.max(f.x + f.w);
                screen.height = screen.height.max(f.y + f.h);
            }
        }

        let mut seen: HashSet<ObjKey> = HashSet::new();
        let mut used_ids: HashSet<String> = HashSet::new();
        // Depth-first from each application, in the phone's own child order.
        // (element, parent id, depth, pid of the application it hangs under)
        let mut stack: Vec<(ObjKey, Option<String>, u32, Option<i64>)> = dump
            .applications
            .iter()
            .rev()
            .map(|k| (*k, None, 0, Some(k.pid)))
            .collect();
        // Elements the phone described but no application reaches (rare).
        let mut orphans: Vec<ObjKey> = Vec::new();

        loop {
            let Some((key, parent, depth, app_pid)) = stack.pop() else {
                if orphans.is_empty() {
                    orphans = dump
                        .order
                        .iter()
                        .filter(|k| !seen.contains(k))
                        .copied()
                        .collect();
                    if orphans.is_empty() {
                        break;
                    }
                    for k in orphans.iter().rev() {
                        stack.push((*k, None, 1, None));
                    }
                    continue;
                }
                break;
            };
            if !seen.insert(key) {
                continue;
            }
            let Some(raw) = dump.elements.get(&key) else {
                continue;
            };
            let bits = raw
                .attrs
                .get(&attrs::TRAITS)
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let role_num = raw.attrs.get(&attrs::ROLE).and_then(|v| v.as_i64());
            let frame = frame_of(raw);

            let mut id = handle(&key);
            while !used_ids.insert(id.clone()) {
                id.push('x');
            }
            for child in children_of(raw, opts.include_offscreen).into_iter().rev() {
                stack.push((child, Some(id.clone()), depth + 1, app_pid));
            }
            if raw.is_application {
                screen.apps.push(AppInfo {
                    pid: key.pid,
                    name: text(raw.attrs.get(&attrs::LABEL))
                        .or_else(|| text(raw.attrs.get(&attrs::LABEL_PLAIN))),
                    bundle_id: None,
                });
            }
            let bounds = Rect { x: 0.0, y: 0.0, w: screen.width, h: screen.height };
            let on_screen = match (&frame, bounds.area() > 0.0) {
                (Some(f), true) => f.intersection(&bounds).is_some(),
                (Some(f), false) => f.area() > 0.0,
                (None, _) => raw.is_application,
            };
            if !on_screen && !opts.include_offscreen && !raw.is_application {
                continue;
            }
            let label = text(raw.attrs.get(&attrs::LABEL))
                .or_else(|| text(raw.attrs.get(&attrs::LABEL_PLAIN)));
            let value = value_text(raw.attrs.get(&attrs::VALUE));
            let has_text = label.is_some() || value.as_ref().is_some_and(|v| !v.trim().is_empty());
            screen.elements.push(Element {
                id,
                role: attrs::role_name(role_num, bits, raw.is_application, has_text).to_string(),
                label,
                value,
                identifier: text(raw.attrs.get(&attrs::IDENTIFIER)),
                hint: text(raw.attrs.get(&attrs::HINT)),
                frame,
                traits: attrs::trait_names(bits)
                    .into_iter()
                    .map(String::from)
                    .collect(),
                enabled: bits & traits::NOT_ENABLED == 0,
                selected: bits & traits::SELECTED != 0,
                focused: bits & traits::IS_EDITING != 0,
                parent,
                depth,
                pid: key.pid,
                key: Some(key),
                app_pid,
                on_screen,
                raw: opts.raw.then(|| {
                    let mut m = serde_json::Map::new();
                    for (n, v) in &raw.attrs {
                        m.insert(n.to_string(), v.to_json());
                    }
                    for (n, v) in &raw.singles {
                        m.insert(format!("single_{n}"), v.to_json());
                    }
                    serde_json::Value::Object(m)
                }),
            });
        }
        screen
    }

    /// What a comparison of two readings looks at: everything a user could
    /// see or an agent could act on, without handles.
    pub fn signature(&self) -> Vec<ElementSignature> {
        self.elements
            .iter()
            .map(|e| {
                (
                    e.role.clone(),
                    e.label.clone(),
                    e.value.clone(),
                    e.frame.map(|f| {
                        (
                            f.x.round() as i64,
                            f.y.round() as i64,
                            f.w.round() as i64,
                            f.h.round() as i64,
                        )
                    }),
                )
            })
            .collect()
    }

    /// Whether `el` belongs to the app in front: it was reached from that
    /// app's application element. A web view's elements come from its own web
    /// process, with another pid, but hang under the app (손택스, 2026-12-11).
    /// An element reached from no application counts by its own pid.
    pub fn in_front_app(&self, el: &Element) -> bool {
        self.apps
            .first()
            .is_some_and(|front| el.app_pid.unwrap_or(el.pid) == front.pid)
    }

    /// Keep only the app in front and what belongs to it.
    pub fn retain_front_app(&mut self) {
        let Some(front) = self.apps.first().map(|a| a.pid) else {
            return;
        };
        let keep: Vec<bool> = self.elements.iter().map(|e| self.in_front_app(e)).collect();
        let mut keep = keep.into_iter();
        self.elements.retain(|_| keep.next().unwrap_or(false));
        self.apps.retain(|a| a.pid == front);
    }

    pub fn by_id(&self, id: &str) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }

    /// The smallest on-screen element whose frame contains the point (in points).
    pub fn element_at(&self, x: f64, y: f64) -> Option<&Element> {
        self.elements
            .iter()
            .filter(|e| e.role != "application")
            .filter_map(|e| e.frame.map(|f| (e, f)))
            .filter(|(_, f)| f.contains(x, y))
            .min_by(|a, b| a.1.area().total_cmp(&b.1.area()))
            .map(|(e, _)| e)
    }

    /// Whether `el` belongs to one of the system's own surfaces (the Home Screen, Control
    /// Centre, alerts from the system): their applications have no name. Their frames are in
    /// the panel's own orientation, an app's in the screen's as it is turned.
    pub fn is_system(&self, el: &Element) -> bool {
        let pid = el.app_pid.unwrap_or(el.pid);
        self.apps.iter().any(|a| a.pid == pid && a.name.is_none())
    }

    /// A short description of the screen for error reports: app names and the
    /// first few labels.
    pub fn summary(&self, max_labels: usize) -> serde_json::Value {
        let labels: Vec<&str> = self
            .elements
            .iter()
            .filter(|e| e.role != "application")
            .filter_map(|e| e.label.as_deref())
            .take(max_labels)
            .collect();
        serde_json::json!({
            "apps": self.apps.iter().filter_map(|a| a.name.clone()).collect::<Vec<_>>(),
            "element_count": self.elements.len(),
            "labels": labels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_values_keep_empty_and_whitespace_distinct_from_missing() {
        for (raw, expected) in [
            (Ka::Str(String::new()), Some("")),
            (Ka::Str(" \n ".into()), Some(" \n ")),
            (Ka::Str("  hello  ".into()), Some("  hello  ")),
            (Ka::Int(0), Some("0")),
            (Ka::Null, None),
            (Ka::Bool(false), None),
            (
                Ka::Obj {
                    class: "Unknown".into(),
                    fields: vec![],
                },
                None,
            ),
        ] {
            assert_eq!(value_text(Some(&raw)).as_deref(), expected);
        }
        assert_eq!(value_text(None), None);
        // Labels keep their existing whitespace normalization.
        assert_eq!(
            text(Some(&Ka::Str("  hello  ".into()))).as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn screen_build_preserves_an_empty_field_value() {
        use crate::ax::dump::DumpKind;
        let key = ObjKey {
            pid: 10,
            object_id: 1,
        };
        let mut dump = Dump {
            kind: DumpKind::Initial,
            applications: vec![key],
            elements: [(
                key,
                RawElement {
                    is_application: true,
                    ..Default::default()
                },
            )]
            .into(),
            order: vec![key],
        };
        let missing = Screen::build(&dump, BuildOptions::default());
        dump.elements
            .get_mut(&key)
            .unwrap()
            .attrs
            .insert(attrs::VALUE, Ka::Str(String::new()));
        let empty = Screen::build(&dump, BuildOptions::default());
        assert_eq!(missing.elements[0].value, None);
        assert_eq!(empty.elements[0].value.as_deref(), Some(""));
        assert_ne!(missing.signature(), empty.signature());
    }

    #[test]
    fn parses_rect_strings() {
        let r = Rect::parse("{{20, 59}, {44, 44}}").unwrap();
        assert_eq!((r.x, r.y, r.w, r.h), (20.0, 59.0, 44.0, 44.0));
        let r = Rect::parse("{{168.66666666666669, 70.666666666666657}, {92.3, 20.67}}").unwrap();
        assert_eq!(r.x, 168.7);
        assert_eq!(r.center().0, 168.7 + 92.3 / 2.0);
        assert!(Rect::parse("{{nan, 0}, {1, 1}}").is_none());
        assert!(Rect::parse("{1, 2}").is_none());
    }

    #[test]
    fn intersection_detects_offscreen() {
        let screen = Rect { x: 0.0, y: 0.0, w: 430.0, h: 932.0 };
        let below = Rect { x: 20.0, y: 1000.0, w: 390.0, h: 50.0 };
        let partly = Rect { x: 20.0, y: 900.0, w: 390.0, h: 50.0 };
        assert!(below.intersection(&screen).is_none());
        assert!(partly.intersection(&screen).is_some());
    }

    /// An app whose web view content hangs under a container without a
    /// frame, the content in another process.
    #[test]
    fn web_view_content_under_a_frameless_container_belongs_to_the_app() {
        use crate::ax::dump::DumpKind;
        let rect = |x: f64, y: f64, w: f64, h: f64| Ka::Obj {
            class: "NSValue".into(),
            fields: vec![("NS.rectval".into(), Ka::Str(format!("{{{{{x}, {y}}}, {{{w}, {h}}}}}")))],
        };
        let key = |pid: i64, object_id: u64| ObjKey { pid, object_id };
        let child = |k: ObjKey| Ka::Obj {
            class: "AXPTranslationObject".into(),
            fields: vec![("pid".into(), Ka::Int(k.pid)), ("objectID".into(), Ka::UInt(k.object_id))],
        };
        let (app, container, button, other_app, other_button) =
            (key(2637, 1), key(2637, 2), key(2638, 3), key(37, 1), key(37, 2));
        let mut raw_app = RawElement { is_application: true, ..Default::default() };
        raw_app.attrs.insert(attrs::FRAME, rect(0.0, 0.0, 430.0, 932.0));
        raw_app.attrs.insert(attrs::LABEL, Ka::Str("국세청 홈택스".into()));
        raw_app.attrs.insert(attrs::CHILDREN, Ka::Array(vec![child(container)]));
        let mut raw_container = RawElement::default();
        raw_container.attrs.insert(attrs::CHILDREN, Ka::Array(vec![child(button)]));
        let mut raw_button = RawElement::default();
        raw_button.attrs.insert(attrs::FRAME, rect(115.0, 820.0, 200.0, 45.0));
        raw_button.attrs.insert(attrs::LABEL, Ka::Str("그만보기".into()));
        let mut raw_other = RawElement { is_application: true, ..Default::default() };
        raw_other.attrs.insert(attrs::FRAME, rect(0.0, 0.0, 430.0, 932.0));
        raw_other.attrs.insert(attrs::CHILDREN, Ka::Array(vec![child(other_button)]));
        let mut raw_other_button = RawElement::default();
        raw_other_button.attrs.insert(attrs::FRAME, rect(0.0, 0.0, 50.0, 50.0));
        raw_other_button.attrs.insert(attrs::LABEL, Ka::Str("Status".into()));
        let elements = [
            (app, raw_app),
            (container, raw_container),
            (button, raw_button),
            (other_app, raw_other),
            (other_button, raw_other_button),
        ];
        let order = elements.iter().map(|(k, _)| *k).collect();
        let dump = Dump {
            kind: DumpKind::Initial,
            applications: vec![app, other_app],
            elements: elements.into(),
            order,
        };
        let mut screen = Screen::build(&dump, BuildOptions::default());
        // The container has no frame and is left out; the button still names it.
        assert!(screen.elements.iter().all(|e| e.key != Some(container)));
        let button_el = labelled(&screen, "그만보기").expect("button read");
        assert_eq!((button_el.pid, button_el.app_pid), (2638, Some(2637)));
        assert!(screen.in_front_app(button_el));
        screen.retain_front_app();
        let labels: Vec<_> = screen.elements.iter().filter_map(|e| e.label.as_deref()).collect();
        assert_eq!(labels, vec!["국세청 홈택스", "그만보기"]);
    }

    fn labelled<'a>(screen: &'a Screen, label: &str) -> Option<&'a Element> {
        screen.elements.iter().find(|e| e.label.as_deref() == Some(label))
    }

}

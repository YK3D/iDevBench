---
name: idevbench
description: Use a real iPhone through iDevBench - see and control its screen (screenshot, tap, swipe, type, gestures, buttons) and set or move its GPS location (teleport, routes, tracks, joystick). Use when asked to test, use or automate an iOS app on a connected iPhone, or to check how an app behaves at another place or while moving.
---

# Using an iPhone through iDevBench

The `idevbench` tools control a real iPhone connected to this computer, through the iDevBench app (which must be open). The phone belongs to the user: act carefully.

## Location

- `device_connect` once (`driver: "mock"` tries things without a phone).
- Find coordinates with `location_search` (or `location_parse_link` for a Google Maps link), then `location_set`.
- Movement: `location_drive_route` with checkpoints and one leg per stretch (`car`, `bike`, `foot`, `sea` or `straight`); `location_play_track` for a list of points; `location_joystick` to move live. Control playback with `location_playback` (pause, resume, continue, stop) and `location_playback_options`; check progress with `device_status`.
- `location_clear` when done, unless the user wants the phone to stay there.

## Screen (iOS 27 and newer)

1. `screen_status`; if it isn't `on`, `screen_start`. If that fails (locked phone, no Developer Mode, older iOS, Camera or a recording app open), tell the user what the error says. Just after mirroring starts, the iPhone may show a banner across the top for a few seconds: wait for it to go before tapping there.
2. Work in a loop: look, decide one action, do it, look again. Use `wait` (500-2000 ms) after opening an app, navigating or submitting. Never chain several taps blind.
3. If nothing changed, the tap missed or the app is busy: wait once, then retry with an adjusted position. Don't repeat the same miss more than twice. If screenshots stop changing at all, `screen_refresh`.

**With the `ui_*` tools (standalone app), read and act by element:**

- Look with `ui_tree`: the app in front and its elements (role, label, value, `x`/`y` to touch). It is more exact than a screenshot and costs fewer tokens. If it has no elements (a game, video, the camera) or the layout matters, use `screen_screenshot`.
- Act with `ui_tap`, `ui_type`, `ui_scroll` (with `until` to find something in a long list) and `ui_wait_for` (loading screens). Name elements by label (`"General"`, `"label~=Wi-Fi"`), adding `role=`, `within=` or `index=` when several match (`"Display & Brightness role=button"`). Several matches or none is an error listing the candidates: pick one, never guess.
- Read each answer's `outcome`: `done` (sent; `screen_changed` and `app_changed` say what happened, `screen` is the new reading), `not_sent` (nothing reached the phone), `unknown` (it may or may not have happened: read the screen before trying again; never resend a message, purchase or post on `unknown`).
- `app.name` null means one of the system's surfaces is in front: the Home Screen, Control Centre, the lock screen, or a system alert (for example a permission prompt). Banners and notifications may not show in the tree; take a screenshot if a tap seems blocked.
- `locked: true` means the iPhone is locked (Lock Screen): ask the person to unlock it (see "The passcode" below).
- `coverage` is how much of the screen the labelled elements describe (0 to 1). When it is low, a note says so: the screen is drawn without elements (a game, a map), so take a screenshot to see it.
- If `ui_tree`, `apps_list` or `apps_launch` keep failing on an unlocked iPhone, tell the person to restart the iPhone: unplugging it doesn't bring these back.
- `ui_wait_for` keeps looking when one reading of the screen fails (the phone busy, an app loading) and answers `met: false` at its time limit, with the last error in `note`.
- After `ui_type`, `value_changed: false` means the field shows what it showed before, so the text may not have arrived: read the screen or take a screenshot rather than typing it again.
- Don't type passwords or codes the user hasn't given you, and confirm with the user before sending, buying, deleting or posting anything.

**The person can see and stop you.** In the standalone app, each step you take shows on their screen. A `not_sent` answer's `code` says why nothing was sent:

- `paused`: the person paused agents. Stop, tell them, and wait for them to resume; don't retry on your own.
- `user_active`: the person is using the iPhone's screen right now. `wait` a few seconds, read the screen again, then go on from what it shows.
- `reconnecting`: the iPhone went away for a moment (a cable or Wi-Fi), and mirroring is getting it back. `wait`, then read the screen again.

If you lose track of what you already did (a long task, a new conversation), read `agent_activity` before repeating anything.

Positions are fractions of the screenshot: `x = pixel x / width`, `y = pixel y / height` (0,0 top left). Aim for the centre of a control. Avoid the top ~5% (status bar) and bottom ~3% (home indicator) unless you mean a system gesture.

| Want | Tool |
|---|---|
| Press a button, link, field or cell | `screen_tap` |
| Scroll down | `screen_swipe` from `y: 0.75` to `y: 0.3` (the finger moves up); up is the reverse |
| Context menu, move icons | `screen_long_press` |
| Type | `screen_tap` the field, check the keyboard is up, then `screen_type` (accents and emoji work in the standalone app; read any `note` in the answer) |
| Submit | `screen_key` usage 40 (Return) |
| Select all / copy / paste | `screen_key` usage 4 / 6 / 25 with `command: true` |
| Home Screen, app switcher, Control Centre, notifications, back | `screen_gesture` |
| Open or close an app | `apps_launch` / `apps_terminate` with its name or bundle id (`apps_list` shows them), when you have these tools. Otherwise `screen_gesture` home, `screen_swipe` down from the middle to open Search, `screen_type` its name, `screen_tap` the result |
| Put text on the clipboard, or read it | `device_clipboard_write` / `device_clipboard_read`, when you have them |
| Volume, lock, Siri | `screen_button` |
| How hard the phone works | `device_performance` (ask twice; the first call starts measuring) |
| Something fails and the error isn't clear | `device_doctor`, when you have it: relay each `user_action` to the user, use an `agent_action` tool yourself |

## The passcode

If the phone is locked, ask the user to unlock it. Unlock it yourself only when the user asks you to and gives you the passcode in this conversation:

1. `screen_button` lock to wake the screen if it is dark, then `screen_swipe` up from the bottom edge (`x1` 0.5, `y1` 0.99, `x2` 0.5, `y2` 0.5) to show the keypad, and `screen_screenshot`.
2. `screen_type` the passcode (if nothing appears, `screen_tap` the keypad digits instead), then `screen_screenshot` to check it opened.
3. Use the passcode only to unlock. Never write it into files, notes, logs or other apps, and don't repeat it back.
4. Never guess a passcode, and stop after one failed attempt: wrong passcodes lock the iPhone for longer and longer and can erase it.

## Care

- Don't buy anything, send messages, post, delete data, change passwords or settings, or accept terms unless the user asked for exactly that; ask first when an action can't be undone.
- Screenshots can show private information (messages, notifications). Use only what the task needs and don't repeat the rest.
- Permission alerts (location, notifications, tracking): choose what the task needs; ask when unsure.
- When finished, say what you did and what you saw.

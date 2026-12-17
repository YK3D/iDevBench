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

1. `screen_status`; if it isn't `on`, `screen_start`. If that fails (locked phone, no Developer Mode, older iOS, Camera or a recording app open), tell the user what the error says.
2. Work in a loop: `screen_screenshot`, decide one action, do it, `screen_screenshot` again. Use `wait` (500-2000 ms) after opening an app, navigating or submitting. Never chain several taps blind.
3. If nothing changed, the tap missed or the app is busy: wait once, then retry with an adjusted position. Don't repeat the same miss more than twice. If screenshots stop changing at all, `screen_refresh`.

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

1. `screen_button` lock to wake the screen if it is dark, then `screen_gesture` home (swipe up) to show the keypad, and `screen_screenshot`.
2. `screen_type` the passcode (if nothing appears, `screen_tap` the keypad digits instead), then `screen_screenshot` to check it opened.
3. Use the passcode only to unlock. Never write it into files, notes, logs or other apps, and don't repeat it back.
4. Never guess a passcode, and stop after one failed attempt: wrong passcodes lock the iPhone for longer and longer and can erase it.

## Care

- Don't buy anything, send messages, post, delete data, change passwords or settings, or accept terms unless the user asked for exactly that; ask first when an action can't be undone.
- Screenshots can show private information (messages, notifications). Use only what the task needs and don't repeat the rest.
- Permission alerts (location, notifications, tracking): choose what the task needs; ask when unsure.
- When finished, say what you did and what you saw.

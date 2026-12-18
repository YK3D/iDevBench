# iDevBench local API

While iDevBench is open, other programs on the same computer can use the same HTTP API as its own window: connect to the iPhone, set its location, watch its screen and control it.

* **Address:** `http://127.0.0.1:8766` for the standalone app, `http://127.0.0.1:8765` for the browser edition. Start the app with `--port <number>` to choose another port; if the standalone app's port is taken by another program, it picks a free one at random.
* **Who can use it:** programs on this computer. Requests must use the host `127.0.0.1` or `localhost`. Requests from websites (any `Origin` header other than the app's own page) are refused with `403`, and the server is not reachable from other computers.
* **Format:** JSON in and out. Errors come back as `{"detail": "message"}` with status `400` (bad request), `409` (the device or mirroring is not ready) or `502` (an online service failed).
* **Stability:** these endpoints are what the app's own window uses. They are kept stable where possible, but check the [changelog](../CHANGELOG.md) when you update.

## Device and location

| Method and path | Body | What it does |
|---|---|---|
| `GET /api/status` | | App version, the connected device, playback state |
| `GET /api/devices?driver=pmd3` | | iPhones found over USB (`driver=mock` lists the simulator) |
| `POST /api/connect` | `{"driver": "pmd3", "udid": null}` | Connect (first iPhone when `udid` is null). Use `"mock"` to try things without a phone |
| `POST /api/disconnect` | `{}` | Disconnect |
| `POST /api/location/set` | `{"lat": 51.5007, "lon": -0.1246}` | Set the simulated location |
| `POST /api/location/clear` | `{}` | Back to the real GPS |

```bash
curl -X POST http://127.0.0.1:8766/api/connect -H "Content-Type: application/json" -d '{"driver":"pmd3"}'
```

```bash
curl -X POST http://127.0.0.1:8766/api/location/set -H "Content-Type: application/json" -d '{"lat":48.8584,"lon":2.2945}'
```

## Screen mirroring and control

Needs iOS 27 or newer. The phone only accepts touches and keys while mirroring runs, so start it first (the app's Mirroring section and other programs share one session).

| Method and path | Body | What it does |
|---|---|---|
| `GET /api/screen` | | Status: `state` (`off`, `starting`, `on`, `reconnecting`, `error`), `error`, `simulated`, `width`, `height` (screen pixels), `stream_width`, `stream_height` (the video's own size, which can be a little larger), `audio`, `note`, `rotation` (see below) |
| `POST /api/screen/start` | `{"driver": "pmd3", "udid": null, "audio": true}` | Start (all fields optional; defaults to the device the app is connected to). Returns the status once the picture is flowing |
| `POST /api/screen/stop` | `{}` | Stop |
| `POST /api/screen/input` | one input, see below | Tap, swipe, press a button or type |
| `GET /api/screen/screenshot` | | A PNG of the screen, taken by the phone. In the standalone app this works without mirroring (iOS 17 or newer) |
| `GET /api/screen/ws` | WebSocket | Live picture, sound and status; send inputs on it too |
| `POST /api/screen/save?name=<file>` | the file | Saves a screenshot, recording or export (`.png`, `.mp4`, `.webm`, `.json`, `.bin`) to the folder chosen in *Settings › Mirroring* (Downloads by default); answers `{"path": ...}` |
| `GET /api/screen/perf` | | The iPhone's `cpu` (% of all cores), `cores`, `memory_used` and `memory_total` (bytes), `gpu` (%), `fps` (its own frame rate), `battery` (%), `charging`, `battery_temp` (°C). Null until measured: the first request starts measuring |

### Inputs

Coordinates are fractions of the screen as the phone holds it natively (portrait on an iPhone): `0,0` is the top left, `1,1` the bottom right. Multiply by `width`/`height` from the status to work in pixels.

The picture always arrives in that native orientation. When the phone is turned, the status's `rotation` says how many degrees clockwise (0, 90, 180 or 270) to turn the picture to show it upright; turn your coordinates back the same way before sending them.

| Input | Example |
|---|---|
| Tap | `{"t": "tap", "x": 0.5, "y": 0.9}` |
| Swipe (`ms` 50–5000, default 300) | `{"t": "swipe", "x1": 0.5, "y1": 0.8, "x2": 0.5, "y2": 0.2, "ms": 300}` |
| One finger, step by step | `{"t": "touch", "phase": "down", "x": 0.5, "y": 0.5}`, then `"move"`, then `"up"` |
| Two fingers (pinch), step by step | the same with `"x2"` and `"y2"` for the second finger |
| Touch and hold (`ms` 100–5000, default 800) | `{"t": "long_press", "x": 0.5, "y": 0.5}` |
| System gesture, drawn the right way up for how the phone is turned | `{"t": "gesture", "name": "app_switcher"}`: `home`, `app_switcher`, `control_centre`, `notification_centre`, `back`. `home` presses the home button, which works inside apps too |
| Hardware button | `{"t": "button", "name": "home"}`: `home`, `lock`, `volume-up`, `volume-down`, `mute`, `siri` |
| Type text (up to 2000 characters). US-keyboard characters are typed key by key; in the standalone app, text with accents, emoji or other scripts is pasted through the phone's clipboard, which is put back afterwards (the answer has a `note` when it couldn't be). The browser edition skips those characters | `{"t": "text", "text": "Hello"}` |
| One key down or up ([HID keyboard usage](https://usb.org/sites/default/files/hut1_5.pdf), page 7) | `{"t": "key", "usage": 40, "down": true}` (40 is Return) |
| A key pressed and released, optionally with ⌘ | `{"t": "key", "usage": 4, "command": true}` (⌘A) |
| Ask for a fresh full frame | `{"t": "keyframe"}` |
| Restart the picture (if it froze; the app also does this by itself after a few seconds) | `{"t": "refresh"}` |

```bash
curl -X POST http://127.0.0.1:8766/api/screen/start -H "Content-Type: application/json" -d '{}'
```

```bash
curl -X POST http://127.0.0.1:8766/api/screen/input -H "Content-Type: application/json" -d '{"t":"tap","x":0.5,"y":0.5}'
```

```bash
curl -o screen.png http://127.0.0.1:8766/api/screen/screenshot
```

### The WebSocket

`ws://127.0.0.1:8766/api/screen/ws` sends:

* **text**: `{"type": "status", "status": {...}}` when the status changes (one straight away), and `{"type": "error", "detail": "..."}` when an input you sent failed;
* **binary**, first byte is the kind, numbers are big-endian:
  * `1` decoder setup: `width` (u16), `height` (u16), codec string length (u8), codec string (for example `hev1.1.6.L150.90`), then the HEVC decoder configuration record (`hvcC`);
  * `2` frame: keyframe flag (u8, 1 = key), timestamp in microseconds (u64), then the frame as HEVC NAL units, each with a 4-byte length;
  * `3` sound: timestamp in microseconds (u64), then PCM: 16-bit little-endian, 48 kHz, stereo, interleaved.

A new connection gets the decoder setup (if the picture has started) and frames from the next keyframe on. Send inputs as text messages with the same JSON as `POST /api/screen/input`.

To decode in a browser, use WebCodecs: `VideoDecoder.configure({codec, description: hvcC})`, then `new EncodedVideoChunk({type: key ? "key" : "delta", timestamp, data})` for each frame. To save the raw stream for a player, write the `hvcC` parameter sets and each NAL unit with `00 00 00 01` start codes instead of lengths; `ffplay` and VLC play the result.

### Example: Python

```python
import json, requests
from websockets.sync.client import connect  # pip install requests websockets

base = "http://127.0.0.1:8766"
print(requests.post(f"{base}/api/screen/start", json={}).json())
requests.post(f"{base}/api/screen/input", json={"t": "button", "name": "home"}).raise_for_status()
requests.post(f"{base}/api/screen/input", json={"t": "swipe", "x1": 0.5, "y1": 0.8, "x2": 0.5, "y2": 0.3})
open("screen.png", "wb").write(requests.get(f"{base}/api/screen/screenshot").content)

with connect("ws://127.0.0.1:8766/api/screen/ws") as ws:
    for _ in range(100):
        msg = ws.recv()
        if isinstance(msg, str):
            print(json.loads(msg))
        elif msg[0] == 2:
            print("frame", "key" if msg[1] else "delta", len(msg) - 10, "bytes")
```

## Apps, the clipboard and setup checks (standalone app)

These need iOS 17 or newer and no mirroring. The browser edition answers `501`.

| Method and path | Body | What it does |
|---|---|---|
| `GET /api/apps?all=true` | | The installed apps: `{"apps": [{"bundle_id", "name", "version", "kind"}]}`; `kind` is `system` (Apple's), `user` (App Store) or `developer`. `all=true` adds hidden system apps |
| `POST /api/apps/launch` | `{"app": "Settings", "restart": false, "arguments": [], "environment": {}}` | Opens an app by bundle id or Home Screen name (the phone must be unlocked); answers `{"bundle_id", "pid"}`. `arguments` and `environment` go to a new process, so they restart the app |
| `POST /api/apps/terminate` | `{"app": "com.apple.Preferences"}` | Force quits it; answers `{"bundle_id", "was_running", "pids"}` |
| `GET /api/clipboard` | | `{"kind": "text", "text"}`, `{"kind": "image", "type", "bytes", "data"}` (base64), `{"kind": "empty"}`, `{"kind": "app_content"}` for something copied in an app (rich text and the like), which is left unread because reading it from a computer can stall the phone's clipboard for about a minute, or `{"kind": "unknown", "note"}` when the phone didn't answer in time. With `?image=1` a PNG or JPEG comes back as the picture itself |
| `POST /api/clipboard` | `{"text": "..."}` or `{"image": "<base64 PNG or JPEG>"}` | Replaces what the clipboard holds |
| `GET /api/doctor` | | Setup checks in order: `apple_device_service`, `iphone_found`, `trusted`, `ios_version`, `developer_mode`, `unlocked`, `developer_image`, `developer_services`, `apps` (lists the apps), `screen_reading` (reads the screen once), `screen_control`. Each has `status` (`ok`, `warn`, `fail`, `skipped`), `detail`, and when it fails `user_action` (what the user does) and sometimes `agent_action` (a tool that fixes it). Only reads: it doesn't pair, mount or change anything |

## Screen elements (standalone app)

The screen as elements, read from the phone's accessibility service: no mirroring needed to read (iOS 17 or newer), mirroring on (iOS 27 or newer) to tap and type. The browser edition answers `501`. Each reading takes about a second (the phone waits for the screen to be still).

| Method and path | Body | What it does |
|---|---|---|
| `GET /api/ui/tree?full=true&all=true&offscreen=true` | | The app in front (`app.name` null: a system surface such as the Home Screen, Control Centre, the lock screen or a system alert), `focused` (the field with the keyboard) and `elements`: `id`, `role`, `label`, `value`, `identifier`, `hint`, `frame` (`[x, y, w, h]` in points), `x`, `y` (where to touch it, as fractions for `/api/screen/input`), `parent`, and `enabled`, `selected`, `focused` when they apply. `locked: true` when the iPhone is locked (Lock Screen). `coverage` (0 to 1): how much of the screen the labelled elements describe; when it is low (a screen drawn without elements, such as a game or a map), `note` suggests a screenshot. `x`, `y` are in the visible part of an element that is partly off the screen, below the status bar when they can be; an element entirely off the screen has none. When the phone's screen reader had stopped answering and was restarted, `note` says so. `full` waits for identifiers and hints; `all` adds the apps behind; `offscreen` keeps elements scrolled out of view |
| `POST /api/ui/find` | `{"selector": "label~=Wi"}` | Every element the selector matches: `{"count", "matches"}` |
| `POST /api/ui/tap` | `{"selector": "General", "long_press_ms": null, "read": true}` | Taps the one element the selector names, then reads the screen again: `{"outcome", "element", "screen_changed", "app_changed", "screen"}` |
| `POST /api/ui/type` | `{"text": "café", "selector": "Search", "clear": false, "submit": false}` | Types into the field the selector names (tapped first) or the focused one; answers its `value` afterwards, and `value_changed: false` when the field shows what it showed before (the text may not have arrived) |
| `POST /api/ui/scroll` | `{"direction": "down", "until": "Privacy", "within": null, "max": 8}` | Scrolls once, or until `until` is on screen: `{"found", "scrolls", "at_end", "element"}`. `at_end`: two swipes in a row changed nothing, or the last swipe allowed did (each checked twice, as the phone's description can lag a swipe). `direction` is where the content goes |
| `POST /api/ui/wait_for` | `{"selector": "Done", "gone": false, "timeout_ms": 10000}` | Waits until the element appears (or disappears): `{"met", "waited_ms", "element"}`. A reading that fails, or doesn't finish before the time is up, counts as not yet; at the time limit `met` is false and `note` has the last error |
| `POST /api/ui/capture` | | Saves what the phone sent for the screen as it is now (`ax-<time>-initial.bin`, `-additional.bin`) to the same folder as screenshots, for bug reports. The files hold the text on the screen |

**Selectors.** A plain string is a label: `General` (a row labelled `Wi-Fi, HomeNet` also matches `Wi-Fi`). Or terms joined by spaces: `label="exact"`, `label~=part` (any case), `label/regex/`, the same for `value` and `id` (an element's `id` from the tree, or the app's accessibility identifier), `role=button`, `within="<selector>"` (inside another element), `index=N` (the Nth match). A label can come first, followed by terms: `Display & Brightness role=button`. The same terms work as JSON: `{"label_contains": "Wi", "role": "button"}`.

**Outcomes.** Actions answer `outcome`: `done` (the input went out), `not_sent` (nothing reached the phone; HTTP 409 with `code`: `not_found`, `ambiguous`, `disabled`, `no_point`, `no_control`, `no_field`, `paused`, `user_active`, `reconnecting`, and `candidates` to choose from) or `unknown` (HTTP 502: an error while sending, so it may or may not have happened; read the screen before trying again). `/api/screen/input` answers `"outcome": "done"` too.

## Agent activity (standalone app)

What AI agents and other programs do with the iPhone shows live in the app (a banner, and *Agent activity* under Mirroring), and the person can pause them. The browser edition answers `501`.

| Method and path | Body | What it does |
|---|---|---|
| `GET /api/agent?limit=30` | | `{"paused", "entries"}`, oldest first (the newest 500 are kept, in memory only). An entry has `id`, `at` (ms since 1970), `source` (`agent` for MCP, `api` for another program, `app` for the app's notes such as "Paused by you" or "Mirroring reconnected after 12 s"), `tool`, `caption`, `args` (typed text and clipboard contents are replaced by their length, images left out), `outcome` (`done`, `not_sent`, `unknown`, `ok`, `error`, `note`), `code`, `detail`, `ms`, `changed` and `points` (where it touched, as fractions of the phone's screen) |
| `GET /api/agent/ws` | WebSocket | `{"type": "hello", "paused", "entries"}`, then `entry`, `state` (`paused`) and `cleared` messages |
| `POST /api/agent/pause` | `{"paused": true}` | Pauses agents or lets them go on |
| `POST /api/agent/clear` | | Empties the list |

**Who is an agent.** The app's own window marks its requests with the header `x-idevbench-client: app` (its screen WebSocket with `?client=app`). Everything else that uses a route an MCP tool uses counts as an agent's or another program's: logged, refused while paused (`409`, `"code": "paused"`, reads included), and for touches, typing and opening or closing apps, held back while the person is using the Mirroring view (`"code": "user_active"`: a finger down, or their last input less than 2 seconds ago). The header is a label for the app's own requests, not a security boundary. Pausing doesn't stop a route that is already playing.

**Mirroring that loses the iPhone.** If the iPhone goes away after mirroring started (a cable pulled, Wi-Fi gone), the status turns `reconnecting` and the app tries again after 2, 4 and 8 seconds, then every 15 seconds, for 2 minutes. Inputs meanwhile are refused (`"code": "reconnecting"`), never kept for later.

## AI agents (MCP)

iDevBench is a [Model Context Protocol](https://modelcontextprotocol.io) server: AI agents (Claude, Codex, Cursor, Gemini, VS Code and others) get tools for everything the app does with the phone. The tools come in groups, and each name starts with its group:

| Group | Tools |
|---|---|
| Always there | `guide` (teaches the agent how to work with the phone; no skill files to install), `device_status`, `device_doctor`\*, `agent_activity`\*, `wait` |
| `device` | `device_list`, `device_connect`, `device_disconnect`, `device_mount_image`, `device_reveal_developer_mode`, `device_performance`, `device_clipboard_read`\*, `device_clipboard_write`\* |
| `location` | `location_search`, `location_parse_link`, `location_set`, `location_clear`, `location_drive_route`, `location_play_track`, `location_playback`, `location_seek`, `location_playback_options`, `location_joystick`, `location_favourites` |
| `screen` | `screen_start`, `screen_stop`, `screen_status`, `screen_screenshot`, `screen_tap`, `screen_long_press`, `screen_swipe`, `screen_gesture`, `screen_button`, `screen_type`, `screen_key`, `screen_refresh` |
| `ui`\* | `ui_tree`, `ui_find`, `ui_tap`, `ui_type`, `ui_scroll`, `ui_wait_for` |
| `apps`\* | `apps_list`, `apps_launch`, `apps_terminate` |

\* Standalone app only: the browser edition doesn't offer these tools.

The list and descriptions are in [`ui/mcp-tools.json`](../ui/mcp-tools.json), the guide in [`ui/mcp-guide.md`](../ui/mcp-guide.md). The app must be open. The names the tools had before they were grouped (`tap`, `set_location`, `start_mirroring` …) still work for now, but agents only see the new ones, so AI apps that only call the tools they are shown (Claude Code, for one) need the new names. The Claude Code plugin uses them from version 1.1.0: update it if your agent still tries the old ones.

**Fewer tools.** Some AI apps work better with fewer tools. Choose the groups in *Settings › AI agents*, or put them in the address: `http://127.0.0.1:8766/mcp?toolsets=location,screen` (with `--mcp`: `--mcp --tools location,screen`). The tools that are always there come with any choice.

**The easy way:** *Settings › AI agents* (or *Connect an AI agent* in the Mirroring section) has a prompt to copy and paste into the agent once; the agent adds iDevBench to its own settings. Claude Desktop can't do that from a chat, so the same page has *Add to Claude Desktop*.

**Claude Code plugin:** this repository is a plugin marketplace.

```bash
claude plugin marketplace add YK3D/iDevBench
```

```bash
claude plugin install idevbench@idevbench
```

**By hand:** apps that connect to a URL use `http://127.0.0.1:8766/mcp` (the browser edition: port 8765), for example `claude mcp add --transport http --scope user idevbench http://127.0.0.1:8766/mcp`. Apps that start a program use the app itself with `--mcp`, for example in Claude Desktop's `claude_desktop_config.json`:

```json
{ "mcpServers": { "idevbench": { "command": "C:\\path\\to\\iDevBench.exe", "args": ["--mcp"] } } }
```

`--mcp` only passes messages to the app that is already open (either edition); it opens no window.

The agent sees what the screenshots show, and the AI service it runs on receives them, along with anything you tell the agent (for example a passcode you give it to unlock the phone). Keep an eye on what it does: its taps act on the real phone.

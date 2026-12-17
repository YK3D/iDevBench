<p align="center"><img src="assets/icon/icon-256.png" width="96" height="96" alt="iDevBench icon"></p>

<h1 align="center">iDevBench</h1>

<p align="center"><b>A free, open-source Windows workbench for your iPhone: fake its GPS location, mirror and control its screen, and let AI agents use it.</b><br>
Over USB, with no jailbreak and no Mac. No accounts, no telemetry.</p>

<p align="center"><sub>iDevBench was previously called <i>Location Spoofer</i>. Updating keeps your settings, favourites and routes.</sub></p>

<p align="center">
  <a href="https://github.com/YK3D/iDevBench/releases?q=standalone&expanded=true"><b>Download iDevBench</b></a> ·
  <a href="https://idevbench.vercel.app"><b>Website and live demo</b></a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="#ai-agents">AI agents</a> ·
  <a href="#features">All features</a> ·
  <a href="https://apps.microsoft.com/detail/9np83lwlpz9k">Apple Devices (required)</a>
</p>

<p align="center"><a href="https://idevbench.vercel.app/media/showreel-900p.mp4"><img src="docs/screenshots/tour-poster.webp" width="900" alt="Play the one-minute tour of iDevBench, with sound"></a><br>
<sub>Click to play the tour with sound. You can also try a smaller version of the app in your browser at <a href="https://idevbench.vercel.app">idevbench.vercel.app</a>.</sub></p>

## What it does

**Change your iPhone's location**
* Teleport anywhere: click the map, search for a place, or paste a Google Maps link.
* Drive, walk or cycle a route on real roads at realistic speeds.
* Replay GPX files, or move live with the W A S D keys.

**See and control your iPhone's screen** (iOS 27 and newer)
* See the screen live on your PC, with its sound.
* Use it with your mouse and keyboard: tap, swipe, scroll and type.
* Take screenshots and record videos.

**Let an AI agent use your iPhone**
* Works with Claude, Codex, Cursor, Gemini, GitHub Copilot and others.
* The agent can look at the screen, tap, type, set the location and drive routes.
* Set up with one copied prompt or one install command ([how](#ai-agents)).

> **Use it responsibly.** Location simulation is meant for testing apps, demos and privacy. Many games, dating, banking, school, work and delivery apps forbid fake locations and may suspend your account. Apps can also detect simulation or use Wi-Fi, IP address and motion sensors, which this tool does not change. See the [Terms of Use](TERMS.md).

## Which download should I use?

Use the **standalone app**. The browser edition is not recommended: it is bigger, slower to start and needs administrator permission. Use it only if your iPhone is on iOS 17.0–17.3.

| | **Standalone app** (recommended) | Browser edition (not recommended) |
|---|---|---|
| Download | [`iDevBench.exe`](https://github.com/YK3D/iDevBench/releases?q=standalone&expanded=true) | [`iDevBenchBrowser.exe`](https://github.com/YK3D/iDevBench/releases?q=browser&expanded=true) |
| Window | Its own app window | Opens in your web browser, plus a console window |
| Size and start-up | Under 20 MB, starts instantly | About 80 MB, 10–20 s to start |
| iOS 17.4 and newer, iOS 16 and older | ✅ | ✅ |
| iOS 17.0–17.3 | ❌ | ✅ (needs administrator permission once per session) |
| Screen mirroring and control (iOS 27 and newer) | ✅ with sound | ✅, sound only on a Mac |

Both update themselves. Copies installed under the old names (`LocationSpooferStandalone.exe`, `LocationSpooferBrowser.exe`) keep updating too.

## Getting started

1. **Install Apple's iPhone software.** Get [**Apple Devices** from the Microsoft Store](https://apps.microsoft.com/detail/9np83lwlpz9k) (free, made by Apple; iTunes also works). It lets Windows talk to an iPhone. You don't need to keep its window open.
2. **Download** the [standalone app](https://github.com/YK3D/iDevBench/releases?q=standalone&expanded=true). Save `iDevBench.exe` in a folder you own, such as Desktop or Documents, so it can update itself.
3. **Run it.** Windows may show "Windows protected your PC" because the app is not code-signed yet. Choose **More info → Run anyway**.
4. **Follow the setup guide** that opens on first run:
   1. Plug in the iPhone, unlock it and tap **Trust**.
   2. Press **Reveal Developer Mode**.
   3. On the iPhone, turn on *Settings › Privacy & Security › Developer Mode* and restart it.
   4. Press **Connect**.
5. **Pick a place and press Teleport here**, or build a route and press **Play**. Press **Stop spoofing** when you're done.
6. **Mirror the screen** (iOS 27 or newer): switch to **Mirroring** at the top of the side menu and press **Start mirroring** with the iPhone unlocked.

<details>
<summary><b>Requirements</b></summary>

* Windows 10 or 11 (64-bit) with the Microsoft Edge WebView2 Runtime, which is built into Windows 11 and installed on up-to-date Windows 10.
* An iPhone or iPad with Developer Mode. Screen mirroring needs iOS 27 or newer.
* A USB cable.
* An internet connection for maps and road routing.

</details>

<details>
<summary><b>Troubleshooting</b></summary>

| Message | What to do |
|---|---|
| "Cannot reach the Apple device service" | Install [Apple Devices](https://apps.microsoft.com/detail/9np83lwlpz9k) (or iTunes), then reconnect the cable |
| "Tap Trust on the iPhone" | Unlock the phone, tap Trust and enter the passcode |
| "Developer Mode is off" | Device tools › Reveal Developer Mode, then turn it on in Settings on the iPhone |
| Location doesn't change in an app | Check Apple Maps first, then fully close and reopen the app |
| A speedometer app on the iPhone shows 0, or the heading arrow doesn't turn | Apple's location simulation only carries a position, so iOS reports no speed or course for it. Apps that work out speed from movement (navigation apps, most games) are fine. The app's own map shows the simulated speed and heading |
| "My real location" says Windows blocked it | Turn on *Settings › Privacy & security › Location* and "Let desktop apps access your location" (the message has a button for it) |
| Location stays wrong after you finish | Press **Stop spoofing**, or restart the iPhone |
| The app shows an older version number | An older copy is still running in the background. Close every iDevBench window, end any **location-spoofer** or **LocationSpooferStandalone** task in Task Manager, then open the new file |
| Mirroring: "won't share its screen while an app uses the camera or microphone" | Close Camera, Voice Memos or any app that is recording, then press Start mirroring again |
| Mirroring: "can't decode the iPhone's video (HEVC)" | Update the graphics driver, or install *HEVC Video Extensions* from the Microsoft Store |
| Mirroring: the picture stays black | Unlock the iPhone. Some apps hide their content from screen mirroring, for example video streaming apps |
| Mirroring: the picture freezes | It restarts by itself after a few seconds; press **Restart stream** next to the screen to do it at once |
| Mirroring: the picture is sideways | Press **Rotate** next to the screen |
| Something else | [Open an issue](https://github.com/YK3D/iDevBench/issues/new) and describe what happened, with the app's version (*Settings › About*) |

</details>

## AI agents

Let an AI agent use your iPhone while iDevBench is open: it can see the screen, read its buttons and text, tap and type, open apps, set the location and drive routes.

<table align="center"><tr>
<td align="center" valign="top" width="120"><img src="docs/logos/claude.svg" width="36" height="36" alt=""><br>Claude Code<br>Claude Desktop</td>
<td align="center" valign="top" width="120"><img src="docs/logos/codex.svg" width="36" height="36" alt=""><br>OpenAI Codex</td>
<td align="center" valign="top" width="120"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/logos/cursor-dark.svg"><img src="docs/logos/cursor.svg" width="36" height="36" alt=""></picture><br>Cursor</td>
<td align="center" valign="top" width="120"><img src="docs/logos/gemini.svg" width="36" height="36" alt=""><br>Gemini CLI</td>
<td align="center" valign="top" width="120"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/logos/githubcopilot-dark.svg"><img src="docs/logos/githubcopilot.svg" width="36" height="36" alt=""></picture><br>GitHub Copilot</td>
<td align="center" valign="top" width="120"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/logos/windsurf-dark.svg"><img src="docs/logos/windsurf.svg" width="36" height="36" alt=""></picture><br>Windsurf</td>
</tr></table>

<p align="center">…and any other app that supports MCP servers.</p>

**The easy way (any agent):**

1. In iDevBench, open **Settings › AI agents** (or press **Connect an AI agent** in the Mirroring section).
2. Press **Copy prompt** and paste it into your agent once. The agent adds iDevBench to its own settings.
3. **Claude Desktop** can't do that from a chat: press **Add to Claude Desktop** instead, then quit Claude and open it again.

**Or install it directly:**

<details>
<summary><b>Claude Code</b></summary>

```bash
claude plugin marketplace add YK3D/iDevBench
```

```bash
claude plugin install idevbench@idevbench
```

</details>

<details>
<summary><b>OpenAI Codex</b></summary>

```bash
codex plugin marketplace add YK3D/iDevBench
```

```bash
codex plugin add idevbench@idevbench
```

</details>

<details>
<summary><b>Gemini CLI</b></summary>

```bash
gemini extensions install https://github.com/YK3D/iDevBench
```

</details>

<details>
<summary><b>GitHub Copilot CLI</b></summary>

```bash
copilot plugin marketplace add YK3D/iDevBench
```

```bash
copilot plugin install idevbench@idevbench
```

</details>

<details>
<summary><b>Cursor and VS Code</b></summary>

Open one of these links and confirm in the app:

* [Add to Cursor](https://cursor.com/en/install-mcp?name=idevbench&config=eyJ1cmwiOiJodHRwOi8vMTI3LjAuMC4xOjg3NjYvbWNwIn0%3D)
* [Add to VS Code](https://vscode.dev/redirect/mcp/install?name=idevbench&config=%7B%22type%22%3A%22http%22%2C%22url%22%3A%22http%3A%2F%2F127.0.0.1%3A8766%2Fmcp%22%7D) (GitHub Copilot in VS Code)

</details>

<details>
<summary><b>Any other app</b></summary>

Add an MCP server with the address `http://127.0.0.1:8766/mcp` (the browser edition uses port 8765). Apps that can only start a program can run `iDevBench.exe --mcp` instead. More in [docs/API.md](docs/API.md#ai-agents-mcp).

</details>

The agent reads a built-in guide on how to use the phone safely. It only enters your passcode if you ask it to and give it the passcode. In the standalone app, a bar at the top of the side menu shows what the agent is doing, with a **Pause** button; **Agent activity** under Mirroring lists each step. While you use the mirrored screen yourself, the agent waits. Screenshots go to the AI service the agent runs on. Details: [docs/API.md](docs/API.md#ai-agents-mcp).

## Features

<details>
<summary><b>Map and places</b></summary>

* **Map:** a sharp map with a true dark style (OpenFreeMap), plus OpenStreetMap, satellite and topographic maps. The map button in the top right corner switches maps and the map theme (dark, light, or matching the app). Click to pick a point; right-click to jump there instantly. Pinch or scroll on a trackpad to zoom smoothly.
* **Offline maps:** save the area on screen (about a city per download) in *Settings › Offline maps*, and the map keeps working without internet.
* **Find places:** search by name, paste coordinates (decimal or 40°42'46"N), or paste any **Google Maps link**, including `maps.app.goo.gl` short links and directions links with several stops.
* **Stop spoofing:** one click returns the iPhone to its real GPS and shows your computer's real location on the map.

</details>

<details>
<summary><b>Building routes</b></summary>

* Add checkpoints on the map, then drag them on the map or in the list to move and reorder them.
* Drag the route line to add a checkpoint there (the route rebuilds itself), double-click a checkpoint to delete it, or right-click it for **Delete**, **Insert after**, **Set wait** and **Make start**.
* A checkpoint can **hold until you press Continue** (or **N**), for example to wait at a door until your test is ready.
* Each leg follows roads, cycle paths, footpaths, sea lanes or a straight line, routed by OpenStreetMap or by Google with your own API key.
* Ask for up to three alternative routes, labelled on the map with their extra time, and pick one in the list or on the map.
* The Build route button shows each step as it happens (routing each leg, speed limits, turns, ETA) and how far along it is; Cancel (or Esc) stops it, and changing the route or its settings cancels it by itself.
* The route line is outlined so it stands out from the roads, and coloured by speed in a smooth gradient, with a speed chart.
* Hover a checkpoint in the list to highlight it on the map.

</details>

<details>
<summary><b>Speed and driving realism</b></summary>

* Set a speed per leg, an exact speed at chosen checkpoints, and wait times; acceleration and braking change speed smoothly.
* **Roundabouts:** always driven at a normal roundabout speed for their size (about 20–40 km/h by car), whatever the road's own speed.
* **Road-aware driving (experimental):**
  * follows each road's typical speed, and optionally public speed limits (not recommended: the public service is slow and often incomplete);
  * takes every bend at the speed its radius allows for the vehicle (cars, bikes, walkers and boats differ), and slows on private or gated roads;
  * aims for the same trip time (ETA) as Google Maps or OpenStreetMap, shown side by side.

</details>

<details>
<summary><b>GPX, playback and joystick</b></summary>

* **GPX files** (a common file format for recorded trips): drop a file in to replay it with its own timing, re-time it, reverse it, or edit it as checkpoints. Routes can be exported as GPX.
* **Playback:** play, pause, seek, 0.25×–30× speed, loop or back-and-forth with an optional number of laps, optional GPS jitter, and a live speed and heading display on the map.
* **Joystick:** walk or drive live with W A S D, the arrow keys or the on-screen pad.

</details>

<details>
<summary><b>Screen mirroring and control (Mirroring section)</b></summary>

* **See the iPhone's screen** live in its own section of the app (switch between *Location* and *Mirroring* at the top), over the USB cable. Needs iOS 27 or newer. The picture turns with the phone.
* **Control it:** click to tap, drag to swipe, scroll with the mouse wheel, Ctrl + wheel (or a trackpad pinch) to pinch and zoom, right-click for Home. Buttons next to the screen for Home, Lock, Volume, Mute and Siri, and for the gestures: app switcher, Control Centre, notifications and Back. Over the screen the pointer is a small dot that dips when you click, and a swipe leaves a faint trail.
* **Type:** click the screen and type on your keyboard (Ctrl works as the iPhone's ⌘). In the standalone app, Ctrl+V pastes what you copied on your computer (text or a picture), and *Copy from iPhone* brings the phone's clipboard to your computer.
* **Sound:** hear what the iPhone plays (standalone app).
* **Screenshots and recordings:** save a picture, or record the screen with its sound as a video file, to your Downloads folder or a folder you choose in *Settings › Mirroring*.
* **Stats** shows the stream's frame rate, data rate and delay, and the iPhone's CPU, memory, GPU, battery and temperature; **Restart stream** restarts a frozen picture (the app also does this by itself).
* **For developers:** other programs on your computer can watch the screen, tap, type and set the location through the [local API](docs/API.md).
* **AI agents:** connect Claude, Codex, Cursor or another AI app to iDevBench and the agent can use the phone: see the screen, tap and type, set the location and drive routes. *Settings › AI agents* has one prompt to paste into the agent, and a button for Claude Desktop. There are also [install commands and plugins](#ai-agents) for Claude Code, Codex, Gemini CLI, Copilot, Cursor and VS Code.

</details>

<details>
<summary><b>Comfort and customisation</b></summary>

* 17 colour themes (Graphite by default) and a dark or light map.
* Folding sections, and a side menu you can resize or hide.
* Single-key keyboard shortcuts that you can change (press **H** to see them).
* A setup guide on first run, and help icons that explain every tool.
* Favourites, saved routes, and backup or restore.

</details>

## Screenshots

<details>
<summary><b>Show screenshots</b></summary>

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/teleport.webp" alt="Teleport tab with a picked point and the spoofed position on the map"></td>
    <td width="50%"><img src="docs/screenshots/playback-hud.webp" alt="Playback waiting at a hold checkpoint, with the live speed and heading on the map"></td>
  </tr>
  <tr>
    <td valign="top"><b>Teleport:</b> pick a point, see the jump distance, teleport.</td>
    <td valign="top"><b>Playback:</b> waiting at a "hold until Continue" checkpoint; the map shows live speed and heading.</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/settings.webp" alt="Settings window with the theme picker and the map theme"></td>
    <td width="50%"><img src="docs/screenshots/route-alternatives.webp" alt="Route tab: the main route and three alternatives, labelled on the map with their extra time"></td>
  </tr>
  <tr>
    <td valign="top"><b>Settings:</b> 17 colour themes and a dark or light map.</td>
    <td valign="top"><b>Alternatives:</b> up to three other routes, labelled with their extra time.</td>
  </tr>
</table>

<table>
  <tr>
    <td align="center" valign="bottom"><img src="docs/screenshots/build-progress.png" height="340" alt="Build route button showing its progress and current step"></td>
    <td align="center" valign="bottom"><img src="docs/screenshots/drag-reorder.png" height="340" alt="A checkpoint being dragged to a new place in the list"></td>
    <td align="center" valign="bottom"><img src="docs/screenshots/context-menu.png" height="340" alt="Right-click menu on a checkpoint: Delete, Insert after, Set wait, Make start"></td>
  </tr>
  <tr>
    <td valign="top" width="33%"><b>Building a route:</b> the button shows each step and how far along it is.</td>
    <td valign="top" width="33%"><b>Reordering:</b> drag a checkpoint by its handle; the others slide out of the way.</td>
    <td valign="top" width="33%"><b>Checkpoint menu:</b> right-click a checkpoint on the map or in the list.</td>
  </tr>
</table>

The screenshots are made by [`docs/screenshots/capture.js`](docs/screenshots/capture.js) with the default look (Graphite theme, dark OpenFreeMap map).

</details>

## Updates and test builds

<details>
<summary><b>How updates work</b></summary>

The app checks for updates when it starts and every few hours. It downloads them in the background, checks that the download is intact and installs them when you press **Restart now**, or the next time you open the app.

Want new features early? In **Settings › Updates** you can switch to **Test builds**. They may contain bugs; switch back to *Stable releases* at any time.

</details>

## Optional: Google Maps

<details>
<summary><b>Use Google for routing</b></summary>

Routes can come from Google Maps if you add your own API key in **Settings › Google Maps**:

1. Create a project and an API key in the [Google Cloud console](https://console.cloud.google.com/).
2. Enable the **Routes API** and the **Map Tiles API**.
3. Restrict the key to those two APIs.

Google bills per request after its free monthly allowance. As Google's terms require, Google routes are shown on Google's map and cannot be exported as GPX. Without a key, routing uses free OpenStreetMap services, and Google Maps links still work.

</details>

## Privacy

The app has no accounts, no analytics and no telemetry. Your favourites, routes and settings stay on your computer. Maps, searches and routes are requested directly from the services listed in the [Privacy Policy](PRIVACY.md).

## Licence

iDevBench is **open source**: © 2026 YK3D, under the [MIT License](LICENSE).

* The browser edition is licensed under the [GNU GPL v3 or later](browser/LICENSE) with an attribution requirement ([browser/NOTICE](browser/NOTICE)), because it includes GPL-licensed libraries.
* Third-party components keep their own licences: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). The AI app logos above come from [LobeHub Icons](https://github.com/lobehub/lobe-icons) and belong to their owners.
* Security problems: see [SECURITY.md](SECURITY.md). Want to help? See [CONTRIBUTING.md](CONTRIBUTING.md).

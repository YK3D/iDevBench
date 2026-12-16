# Website

The project's site, [idevbench.vercel.app](https://idevbench.vercel.app): what the app does
(location, screen mirroring, AI agents), the downloads, a smaller version of the app that runs in the browser (teleport, road routes with the
app's speed engine, playback and a joystick, with a simulated iPhone), and the Terms, Privacy Policy,
Licence, Third-party notices and Changelog as pages. Vite + React, Lenis smooth scrolling, GSAP
ScrollTrigger animations, a React Bits component (`src/components/reactbits`). Dark only.

```bash
cd website
npm install
npm run dev        # http://localhost:5173
npm test           # speed-engine port, document rendering, release data, the /api/releases function
npm run build      # static site in dist/
```

## What comes from the repository

Nothing on the site that the repository already says is typed in by hand:

| On the site | Comes from | Updates |
|---|---|---|
| Version numbers, file sizes, release dates, download links | GitHub's releases, through `api/releases.js` (a Vercel function cached for 5 minutes), or straight from GitHub if that fails | Live, within minutes of a release |
| `/terms`, `/privacy`, `/licence`, `/third-party-notices`, `/changelog` | `TERMS.md`, `PRIVACY.md`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `CHANGELOG.md` | Each deployment |
| The number of colour themes | `THEMES` in `ui/app.js` | Each deployment |

`scripts/repo-data.mjs` reads these before every build and dev start (`src/generated/`, not committed).
Links between the documents become site pages; other repository paths link to GitHub. Vercel rebuilds the
site when anything under `website/` or one of those files changes (`ignoreCommand` in `vercel.json`).

## Layout

| Path | Contents |
|---|---|
| `src/sections/` | Home page sections, top to bottom |
| `src/pages/DocPage.jsx` | The document pages (Vercel rewrites their paths to the app) |
| `src/sim/engine.js` | A compact port of the app's speed engine (`browser/spoofer/profile.py`): cornering limits, acceleration and braking. Keep its constants in step with the app |
| `src/sim/routing.js` | Routes from the same public OSRM servers the app uses, at most one request per second |
| `src/sim/Simulator.jsx` | The in-browser demo (MapLibre, OpenFreeMap tiles with the app's dark-map colours). Once the visitor starts scrolling, the map's data for its first view downloads in the background (`src/sim/prefetch.js`) and its code loads when the browser is idle; the map is created at a pause in the scrolling within about a screen of the demo |
| `api/releases.js` | Latest stable release of each edition. An optional `GITHUB_TOKEN` environment variable raises GitHub's rate limit |
| `public/media/` | Clips of the real app made by `scripts/record-clips.cjs`, and the showreel made by `scripts/showreel/` |
| `public/llms.txt`, `robots.txt`, `sitemap.xml` | A summary of the app for AI assistants ([llmstxt.org](https://llmstxt.org)), and the page list for search engines. Keep `llms.txt` in step with the README |
| `scripts/make-contours.py` | Draws the topographic lines behind the hero (`src/assets/contours.svg`) |

## Clips

`scripts/record-clips.cjs` records the real app with its simulated iPhone (Graphite theme, dark map), the
same way `docs/screenshots/capture.js` takes the README screenshots. Start the browser edition first:

```bash
cd browser && SPOOFER_DATA_DIR=$(mktemp -d) python -m spoofer --port 8765 --no-browser --no-update
node website/scripts/record-clips.cjs                 # all clips; needs Playwright and ffmpeg
ONLY=themes node website/scripts/record-clips.cjs     # just some of them
```

## Showreel

The video at the top of the page (`public/media/showreel.*`) is an edited tour of the real app:
camera moves that zoom in on what the pointer does, title cards between the features, and the name at
the end. It is made in two steps, both from source:

```bash
node website/scripts/showreel/record.cjs   # raw footage: starts the app itself (Python with the browser edition's packages)
node website/scripts/showreel/edit.cjs     # cuts it together: showreel-1200p/-900p/-600p.mp4, showreel-poster.webp
```

`record.cjs` captures the app one frame at a time at 3x scale, with the page's clock and the app
server's clock (`app-server.py`, which runs the browser edition unchanged) both moving exactly 1/30 s
per frame, so nothing stutters however slow the capture is. The shots are listed in
`scripts/showreel/shots.cjs`; `SHEET=1 node website/scripts/showreel/edit.cjs` writes contact sheets
instead of the videos, for checking an edit quickly. Both need Playwright and ffmpeg, and the recording
needs an internet connection (map tiles, routes and place search).

The last takes show screen mirroring and an AI agent. The app's Simulator accepts mirroring and
every touch but has no picture, so `scripts/showreel/phone-demo.js` draws a stand-in iPhone screen where
the app shows the mirrored picture, a terminal styled like Claude Code, and the agent's pointer. The
agent's tool calls are real calls to the app's MCP server (`/mcp`), apart from `screenshot` (the Simulator
has nothing to capture); the site says the phone screen is a stand-in wherever these clips appear.
The same footage can make the site's mirroring and agent clips, without the title cards:

```bash
CLIP=1 ONLY=mirror,agent-folders NAME=mirroring OUT_W=1280 node website/scripts/showreel/edit.cjs
CLIP=1 ONLY=agent-route NAME=agent OUT_W=1280 node website/scripts/showreel/edit.cjs
```

### Words and sound

The title cards and the voiceover come from `scripts/showreel/script.json`: each title card's title is
said over the card, and one line is said over the footage after it. `vo/<key>.mp3` is each recorded line
(ElevenLabs, voice "Eric", model Eleven v4) and `vo/<key>.json` its word timings, which the edit uses to
make each card last as long as its title takes to say (and a little more) and to show the footage lines as
subtitles, with the word being said lit up. To record a line again, keep its text in `script.json` and its
`.json` in step. `edit.cjs` also writes `plan.json` (when each line starts), and `mix.py` lays the voice
over a music track, dips the music under it, fades it out over the name and puts the sound into the
video files:

```bash
KEEP_MASTER=/tmp/master.mp4 PLAN=/tmp/plan.json node website/scripts/showreel/edit.cjs
python3 website/scripts/showreel/mix.py /tmp/plan.json /tmp/master.mp4 MUSIC.mp3 website/public/media
python3 website/scripts/showreel/mix.py /tmp/plan.json /tmp/master.mp4 MUSIC.mp3 /tmp/showreel.mp4
```

The first adds the sound to the site's `showreel-*.mp4` (the picture is copied, not encoded again); the
second makes one video to share. The title cards' background is drawn with fine noise (`editor.html`) so
the dark gradient doesn't band once encoded; H.264 keeps that noise where VP9 smooths it away, so the
tour has no `.webm`.

On the site (`src/components/Showreel.jsx`) the tour tries to start with sound and, where the browser
doesn't allow that, plays muted with a "Tap for sound" button; a click pauses or plays it, and it pauses
while it is off screen or the tab isn't in front. It picks a size for the screen and connection (or the
visitor picks one). The music is credited in `THIRD_PARTY_NOTICES.md`.

## Hosting

Vercel, with `website` as the project's root directory (`vercel.json` holds the build settings, rewrites,
caching and security headers). Production deploys from `main`; `dev` deploys to
[idevbench-dev.vercel.app](https://idevbench-dev.vercel.app). The site sets no cookies and loads
no analytics; it talks only to OpenFreeMap (map tiles), routing.openstreetmap.de (demo routes) and GitHub
(release versions, through its own `/api/releases`). Pushes that only touch `website/` don't publish app
test builds (see `paths-ignore` in `.github/workflows/release.yml`).

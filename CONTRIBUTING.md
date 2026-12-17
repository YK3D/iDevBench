# Contributing

Bug reports and ideas are welcome as [GitHub issues](https://github.com/YK3D/iDevBench/issues). You don't need to know how to code: describe what you did, what you expected and what happened, and include the app's version (*Settings › About*).

## Licence of contributions

iDevBench is open source: the MIT License ([LICENSE](LICENSE)) for everything except `browser/`, which is GPL-3.0-or-later with attribution terms ([browser/LICENSE](browser/LICENSE), [browser/NOTICE](browser/NOTICE)). By opening a pull request you confirm that you have the right to submit the change and that it is licensed under the licence of the files it changes. You keep the copyright in your contribution and are credited in the history.

## Feature tests

Feature tests are experiments in pull requests. For every pull request from this repository into the `feature-testing` branch, `.github/workflows/feature-tests.yml` builds the standalone app, encrypts it with the developer password and uploads it, with an encrypted list of builds, to the `feature-tests` pre-release. Any other pull request (open or merged) can be built from the *Actions* tab: *Feature-test builds › Run workflow*, with its number.

In the app, click the *About* tab in Settings 7 times to turn on developer mode. *Settings › Updates › Developer access* then unlocks the list with the password and downloads every build in the background; *Open* checks a build and starts it as a separate app in its own window (own data folder, own port, no self-update). The builds are Windows apps.

**Setup (once):** add a repository secret named `FEATURE_TEST_PASSWORD` (GitHub › Settings › Secrets and variables › Actions) with a long password. Without it the workflow builds nothing. Changing it later makes older builds unreadable with the new password; push to the pull requests again to rebuild them.

What this protects: the builds and the list of builds. The pull requests and their source code stay public, like the rest of the repository.

To try a feature test from source instead:

```bash
git clone https://github.com/YK3D/iDevBench.git
cd iDevBench
git fetch origin pull/<number>/head:test && git checkout test

# standalone app (needs Rust: https://rustup.rs)
cd standalone
cargo run --release

# or the browser edition (needs Python 3.12): double-click browser/run_windows.bat, or
cd browser
pip install -r requirements.txt
python -m spoofer                  # opens http://127.0.0.1:8765
```

Set `SPOOFER_DATA_DIR` to an empty folder first if you don't want the experiment to touch your saved routes and settings.

## Branches

- **`main`**: stable releases. Changes reach it from `dev` through a release pull request.
- **`dev`**: standard features and fixes. Open pull requests against `dev`. Every push to `dev` publishes test builds (pre-releases), which installed apps receive only when *Settings › Updates* is set to *Test builds*.
- **`feature-testing`**: risky or experimental work, such as changes to the speed or physics engine, the playback engine or the way the app talks to the iPhone. Pull requests into `feature-testing` use auto-merge; they move on to `dev` once they have been tried.

## Repository layout

| Folder | Contents |
|---|---|
| `standalone/` | Standalone app (Rust): local server, iPhone driver, routing, speed engine, native window |
| `browser/` | Browser edition (Python, FastAPI) |
| `ui/` | The interface both editions serve (HTML, CSS, JavaScript; no build step) |
| `plugins/idevbench/`, `.claude-plugin/marketplace.json`, `.agents/plugins/marketplace.json`, `gemini-extension.json` | The AI agent plugin: one folder shared by Claude Code and GitHub Copilot CLI (`.claude-plugin/`) and OpenAI Codex (`.codex-plugin/`); Gemini CLI installs the repository as an extension. The Claude Code plugin (MCP server at `http://127.0.0.1:8766/mcp` plus the guide as a skill). The MCP server itself is built into both editions (`/mcp`, `--mcp`); its tools are listed once in `ui/mcp-tools.json` as calls to the local API, and `ui/mcp-guide.md` is the guide (the plugin's `SKILL.md` must match it; a test checks). Claude Code and Codex keep a plugin until its version changes, so any change to a file in `plugins/idevbench/` needs a new version in both `.claude-plugin/plugin.json` and `.codex-plugin/plugin.json`; `browser/tests/test_mcp.py` fails until the version is raised and its files' fingerprint is added to `PLUGIN_VERSIONS`. Check the plugin with `claude plugin validate ./plugins/idevbench --strict` |
| `assets/icon/` | Icon artwork; `make_icons.py` regenerates every icon file from `source.jpg` |
| `docs/screenshots/` | README screenshots; `capture.js` makes them. `tour-poster.webp` is the README's link to the website's tour video (`website/public/media/showreel-*.mp4`) |
| `website/` | The showcase website with an in-browser demo (Vite + React, hosted on Vercel); see `website/README.md` |

## Before you open a pull request

- Both editions share the interface in `ui/`. A change to the server API or the speed engine needs the same change in `browser/` and `standalone/`, with tests in both.
- Exception: the AI-agent and automation features (apps, the screen's element tree, element-based actions, workflows, the agent activity view, logs, developer tools) are only in the standalone app. Mark their tools with `"editions": ["standalone"]` in `ui/mcp-tools.json`; the browser edition then leaves them out of its tool list and answers their routes with `501`. The shared MCP layer (tool names, `aliases`, `toolset`) still changes in both.
- Every MCP tool needs a `caption` (shown in the standalone app's agent activity list: `"Tap {selector}"`, `{key|fallback}`, `[optional part {key}]`). Requests from the app's own page carry `x-idevbench-client: app` (`api()` in `ui/app.js` adds it; a direct `fetch` must send `APP_CLIENT`), otherwise the standalone app treats them as an agent's: logged, and refused while agents are paused (`standalone/src/agent.rs`).
- MCP tool names start with their group (`device_`, `location_`, `screen_`, …; letters, digits and `_` only) and each tool has a `toolset`. When you rename a tool, keep the old name in its `aliases` for one release.
- Run the tests:

  ```bash
  cd browser && pip install -r requirements-dev.txt && python -m pytest -q
  cd standalone && cargo test --locked
  ```

  On Linux the standalone app needs `libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev`.
- Keep `assets/icon/source.jpg` as it is; regenerate icons with `python assets/icon/make_icons.py`.
- Describe user-visible changes in `CHANGELOG.md` under *Unreleased*, in plain language.

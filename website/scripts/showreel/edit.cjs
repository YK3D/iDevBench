// Cuts the raw footage from record.cjs into the website's showreel: website/public/media/showreel-1200p,
// -900p and -600p.mp4 (30 fps) and showreel-poster.webp. mix.py then adds the sound. Only H.264: VP9
// smooths away the fine noise that keeps the title cards' dark gradient from banding.
//
//   node website/scripts/showreel/edit.cjs           (needs Playwright and ffmpeg with libvpx-vp9, libx264, libwebp)
//
// The edit is the list of shots in shots.cjs. A shot is a stretch of one take with camera
// keyframes (where the camera looks and how far it is zoomed in, in the app's own 1280x800 page
// coordinates), a title card, or the closing logo. Each output frame is drawn by editor.html in
// headless Chromium: the take's frame (captured at 3x) placed under the camera, drawn several times
// across the shutter when the camera moves fast so the move blurs, then the pointer, then any text.
//
// FROM=12 TO=20 renders only that part; SHEET=1 writes a contact sheet of every 10th frame instead
// of the videos (for checking an edit quickly); ONLY=route,playback leaves the other takes out. The frames are rendered at 1920x1200 into a nearly
// lossless master; the site gets three sizes of it (KEEP_MASTER=file keeps the master, MASTER=file
// encodes an existing one again without rendering; OUT_W=1600 makes one size, NAME.webm/.mp4, instead).
const path = require("path");
const fs = require("fs");
const os = require("os");
const { spawn, execFileSync } = require("child_process");
const { chromium } = require("playwright");

const RAW = process.env.RAW || path.join(os.tmpdir(), "showreel-raw");
const SITE = path.join(__dirname, "..", "..");
const OUT = process.env.OUT || path.join(SITE, "public", "media");
const W = 1920, H = 1200, FPS = 30;
const VIEW = { width: 1280, height: 800 };
const OS = W / VIEW.width; // output pixels per page pixel at zoom 1

// ---------------------------------------------------------------- takes
const takes = {};
function take(name) {
  if (takes[name]) return takes[name];
  const dir = path.join(RAW, name);
  const t = JSON.parse(fs.readFileSync(path.join(dir, "take.json"), "utf8"));
  t.dir = dir;
  t.mark = (m) => {
    const found = t.marks.find((x) => x.name === m);
    if (!found) throw new Error(`take ${name} has no mark "${m}"`);
    return found;
  };
  // frames where the pointer is pressed down
  t.presses = t.frames.map((f, i) => (f.down && !(t.frames[i - 1] || {}).down ? i : -1)).filter((i) => i >= 0);
  return (takes[name] = t);
}

// takes that are missing are left out of the edit (with a warning), for trying out a partial recording
const ONLY = process.env.ONLY ? new Set(process.env.ONLY.split(",")) : null;
function has(name) {
  const ok = (!ONLY || ONLY.has(name)) && fs.existsSync(path.join(RAW, name, "take.json"));
  if (!ok) console.warn(`leaving out the ${name} take`);
  return ok;
}

// ---------------------------------------------------------------- camera
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
const E = {
  linear: (x) => x,
  out: (x) => 1 - (1 - x) ** 3,
  in: (x) => x ** 3,
  inOut: (x) => (x < 0.5 ? 4 * x ** 3 : 1 - (-2 * x + 2) ** 3 / 2),
  // a whip: slow off the mark, very fast through the middle, a long soft landing
  whip: (x) => (x < 0.5 ? 16 * x ** 5 : 1 - (-2 * x + 2) ** 5 / 2),
  expoOut: (x) => (x >= 1 ? 1 : 1 - 2 ** (-10 * x)),
};
// a camera that shows `r` (page px) with `pad` around it, and never looks past the page's edges
function fit(r, { pad = 36, z = null, dx = 0, dy = 0, maxZ = 3.6 } = {}) {
  const zz = z || clamp(Math.min(VIEW.width / (r.w + 2 * pad), VIEW.height / (r.h + 2 * pad)), 1, maxZ);
  return bound({ x: r.x + r.w / 2 + dx, y: r.y + r.h / 2 + dy, z: zz });
}
function bound(c) {
  const z = Math.max(1, c.z);
  const hw = VIEW.width / 2 / z, hh = VIEW.height / 2 / z;
  return { ...c, z, x: clamp(c.x, hw, VIEW.width - hw), y: clamp(c.y, hh, VIEW.height - hh) };
}
const FULL = { x: VIEW.width / 2, y: VIEW.height / 2, z: 1 };
// keyframes: [{ t (ms), x, y, z, r (degrees), ease (into this keyframe) }]
function camAt(keys, t) {
  if (t <= keys[0].t) return keys[0];
  for (let i = 1; i < keys.length; i++) {
    const a = keys[i - 1], b = keys[i];
    if (t > b.t) continue;
    const f = (E[b.ease || "inOut"])((t - a.t) / Math.max(1, b.t - a.t));
    return {
      x: a.x + (b.x - a.x) * f,
      y: a.y + (b.y - a.y) * f,
      z: Math.exp(Math.log(a.z) + (Math.log(b.z) - Math.log(a.z)) * f), // zoom changes evenly to the eye
      r: (a.r || 0) + ((b.r || 0) - (a.r || 0)) * f,
    };
  }
  return keys[keys.length - 1];
}
// page px -> output px for a camera, as a canvas transform [a, b, c, d, e, f]
function camMatrix(c, unit) {
  const s = c.z * OS;
  const rad = ((c.r || 0) * Math.PI) / 180, cos = Math.cos(rad), sin = Math.sin(rad);
  // translate the camera centre to the origin, scale, rotate, then move to the frame's centre
  const a = s * cos, b = s * sin, cc = -s * sin, d = s * cos;
  const e = W / 2 - (a * c.x + cc * c.y), f = H / 2 - (b * c.x + d * c.y);
  return [a * unit, b * unit, cc * unit, d * unit, e, f];
}

// ---------------------------------------------------------------- shots
// footage(take, { from: frame or mark, speed, dur, cam: [...], fadeIn, fadeOut, pointer })
function footage(name, o) {
  const t = take(name);
  const from = typeof o.from === "string" ? t.mark(o.from).f : o.from || 0;
  const s = { kind: "footage", take: t, from, speed: o.speed || 1, ramp: o.ramp || null, cam: o.cam || [FULL],
    fadeIn: o.fadeIn || 0, fadeOut: o.fadeOut || 0, pointer: o.pointer !== false, shutter: o.shutter || 1 };
  const to = o.to == null ? t.frames.length - 1 : typeof o.to === "string" ? t.mark(o.to).f : o.to;
  s.dur = o.dur != null ? o.dur : timeOf(s, to);
  return s;
}
// The words (script.json) and the voiceover's word timings (vo/<key>.json, seconds into vo/<key>.mp3).
const SCRIPT = require("./script.json");
const VO_DIR = path.join(__dirname, "vo");
const VO = {};
for (const f of fs.existsSync(VO_DIR) ? fs.readdirSync(VO_DIR) : []) {
  if (f.endsWith(".json")) VO[f.slice(0, -5)] = JSON.parse(fs.readFileSync(path.join(VO_DIR, f), "utf8"));
}
// how long a line takes to say (to the end of its last word), in ms
const spoken = (key) => (VO[key] ? VO[key].words[VO[key].words.length - 1].t1 * 1000 : 0);
const CARD_VO_AT = 120, LOGO_VO_AT = 600;

// title card (`key` in script.json): lines of words; words in [brackets] are in the accent colour. It
// stays up while its title is said, and a little longer.
function card(key, { dur = 1100, gap = 120, outMs = 320, start = 60 } = {}) {
  dur = Math.max(dur, CARD_VO_AT + spoken(key) + 380);
  let at = start, inside = false;
  const lines = SCRIPT[key].screen.split("\n").map((line) => line.split(" ").map((w) => {
    if (w.startsWith("[")) inside = true;
    const word = { text: w.replace(/[[\]]/g, ""), accent: inside, at };
    if (w.endsWith("]")) inside = false;
    at += gap;
    return word;
  }));
  return { kind: "card", key, dur, outMs, lines, id: key };
}
const logo = (key) => ({ kind: "logo", key, dur: Math.max(3300, LOGO_VO_AT + spoken(key) + 1300), tagline: SCRIPT[key].screen });

// source frame for a time in a footage shot; `ramp` is [[ms, speed], ...] (piecewise constant)
function srcFrame(s, t) {
  if (!s.ramp) return s.from + (t / 1000) * FPS * s.speed;
  let f = s.from, last = 0, v = s.speed;
  for (const [at, sp] of s.ramp) {
    if (t <= at) break;
    f += ((at - last) / 1000) * FPS * v;
    last = at; v = sp;
  }
  return f + ((t - last) / 1000) * FPS * v;
}

// the time in a footage shot at which it shows a given source frame
function timeOf(s, frame) {
  const segs = [[0, s.speed], ...(s.ramp || [])];
  let f = s.from;
  for (let i = 0; i < segs.length; i++) {
    const [at, v] = segs[i];
    const next = i + 1 < segs.length ? segs[i + 1][0] : Infinity;
    const df = ((next - at) / 1000) * FPS * v;
    if (frame <= f + df) return at + ((frame - f) / (FPS * v)) * 1000;
    f += df;
  }
  return Infinity;
}

// ---------------------------------------------------------------- one output frame
// The pointer at a fractional source frame: its position interpolated between recorded frames and
// lightly averaged (centred, so it never lags a click), and a press that shrinks the dot smoothly and
// springs it back with a slight overshoot when released.
function pointerAt(tk, sf) {
  const n = tk.frames.length;
  const at = (k) => tk.frames[clamp(k, 0, n - 1)];
  const i0 = Math.floor(sf), fr = sf - i0;
  if (!at(i0)) return null;
  let x = 0, y = 0, w = 0;
  for (let k = -2; k <= 2; k++) {
    const a = at(i0 + k), b = at(i0 + k + 1), wt = 3 - Math.abs(k);
    x += wt * (a.x + (b.x - a.x) * fr);
    y += wt * (a.y + (b.y - a.y) * fr);
    w += wt;
  }
  // press: frames since the button last changed state
  const down = at(Math.round(sf)).down;
  let k = Math.round(sf);
  while (k > 0 && k > sf - 40 && at(k - 1).down === down) k--;
  const since = Math.max(0, sf - k);
  let squeeze;
  if (down) squeeze = 1 - Math.exp(-since / 1.1); // in over ~3 frames
  else {
    let held = 0; // how far it had shrunk when released
    for (let j = k - 1; j >= 0 && j > k - 40 && at(j).down; j--) held = 1 - Math.exp(-(k - j) / 1.1);
    squeeze = held * Math.exp(-since / 3.2) * Math.cos(since * 0.62); // back out, a little past, and settle
  }
  const r = 13.5 - 3.8 * squeeze;
  const rings = [];
  for (const p of tk.presses) {
    const age = (sf - p) / FPS;
    if (age < 0 || age > 0.45) continue;
    const q = age / 0.45;
    rings.push({ r: 12 + 30 * (1 - (1 - q) ** 3), a: 0.75 * (1 - q) });
  }
  return { x: x / w, y: y / w, r, rings };
}
// The subtitle at a moment (ms from the start): its page of words and the word being said.
function captionAt(pages, T) {
  const p = pages.find((x) => T >= x.t0 && T < x.t1);
  if (!p) return null;
  let now = p.words.length;
  for (let i = 0; i < p.words.length; i++) {
    const next = p.words[i + 1];
    if (T < p.words[i].t0) { now = i - 1; break; }
    if (next ? T < next.t0 : T < p.words[i].t1 + 200) { now = i; break; }
  }
  const a = Math.min(E.out(clamp((T - p.t0) / 200, 0, 1)), 1 - E.in(clamp((T - (p.t1 - 180)) / 180, 0, 1)));
  return { id: p.id, words: p.words.map((w) => w.w), now, a };
}
function frameSpec(s, t, T, pages) {
  if (s.kind === "card") return { vignette: 0, layers: [], card: { id: s.id, t, dur: s.dur, outMs: s.outMs, lines: s.lines } };
  if (s.kind === "logo") return { vignette: 0, layers: [], logo: { t, dur: s.dur, tagline: s.tagline, wordWidth: s.wordWidth } };
  const tk = s.take;
  const fi = clamp(Math.round(srcFrame(s, t)), 0, tk.frames.length - 1);
  const shutterMs = (1000 / FPS) * s.shutter;
  // how far the camera moved during this frame's shutter, in output pixels
  const c0 = camAt(s.cam, t), c1 = camAt(s.cam, t - shutterMs);
  const move = Math.hypot((c0.x - c1.x) * c0.z * OS, (c0.y - c1.y) * c0.z * OS) + Math.abs(Math.log(c0.z / c1.z)) * W * 0.5
    + Math.abs((c0.r || 0) - (c1.r || 0)) * 12;
  const n = t <= 0 ? 1 : clamp(Math.ceil(move / 2.2), 1, 40);
  const samples = [], ptMats = [];
  for (let k = 0; k < n; k++) {
    const c = n === 1 ? c0 : camAt(s.cam, t - (shutterMs * k) / (n - 1));
    samples.push(camMatrix(c, 1 / tk.scale));
    ptMats.push(camMatrix(c, 1));
  }
  const fin = s.fadeIn ? E.out(clamp(t / s.fadeIn, 0, 1)) : 1;
  const fout = s.fadeOut ? 1 - E.in(clamp((t - (s.dur - s.fadeOut)) / s.fadeOut, 0, 1)) : 1;
  const vis = Math.min(fin, fout);
  return {
    caption: captionAt(pages, T),
    vignette: clamp((c0.z - 1) / 2, 0, 1) * 0.22 * vis,
    layers: [{
      url: `/raw/${tk.name}/f${String(fi).padStart(5, "0")}.jpg`,
      samples, ptMats,
      pointer: s.pointer ? pointerAt(tk, clamp(srcFrame(s, t), 0, tk.frames.length - 1)) : null,
      alpha: vis,
      blur: (1 - vis) * 16,
      bright: (0.55 + 0.45 * vis).toFixed(3),
    }],
  };
}

// ---------------------------------------------------------------- the edit
function edit() {
  const shots = require("./shots.cjs")({ take, has, footage, card, logo, fit, bound, timeOf, FULL, VIEW, FPS, spoken, script: SCRIPT });
  return shots;
}

// A line's words in pages of about the same length (up to ~50 characters, one row each), preferring to
// break after a comma or full stop and never right after a small word ("or", "your", ...).
const SMALL = new Set(["a", "an", "and", "can", "for", "in", "it", "like", "of", "on", "or", "the", "to", "with", "your"]);
function paginate(words) {
  const total = words.reduce((n, w) => n + w.w.length + 1, -1);
  const k = Math.max(1, Math.ceil(total / 46)), target = total / k;
  const len = (i, j) => words.slice(i, j).reduce((n, w) => n + w.w.length + 1, -1);
  // best[j][m]: the cheapest way to put the first j words on m pages
  const best = Array.from({ length: words.length + 1 }, () => Array(k + 1).fill([Infinity, -1]));
  best[0][0] = [0, -1];
  for (let j = 1; j <= words.length; j++) {
    for (let m = 1; m <= k; m++) {
      for (let i = m - 1; i < j; i++) {
        const L = len(i, j);
        if (L > 52 || best[i][m - 1][0] === Infinity) continue;
        const last = words[j - 1].w;
        const c = best[i][m - 1][0] + (L - target) ** 2 - (/[.,]$/.test(last) ? 400 : 0) + (j < words.length && SMALL.has(last.toLowerCase()) ? 400 : 0);
        if (c < best[j][m][0]) best[j][m] = [c, i];
      }
    }
  }
  const pages = [];
  for (let j = words.length, m = k; m > 0; m--) { const i = best[j][m][1]; pages.unshift(words.slice(i, j)); j = i; }
  return pages;
}

// The voiceover and the subtitles on the edit's clock: each title card's title as the card appears (the
// name's as it appears), each footage line where its shot puts it (`vo: [{ key, at }]`, ms into the
// shot). Lines never overlap; a subtitle page shows from just before its first word until just after its
// last (or the next page), and never over a title card.
function timeline(shots) {
  const vo = [], cards = [];
  let at = 0;
  for (const s of shots) {
    if (s.kind === "card" || s.kind === "logo") {
      cards.push(at);
      if (VO[s.key]) vo.push({ t: at + (s.kind === "logo" ? LOGO_VO_AT : CARD_VO_AT), key: s.key, title: true });
    }
    for (const l of s.vo || []) vo.push({ t: at + l.at, key: l.key });
    at += s.dur;
  }
  vo.sort((a, b) => a.t - b.t);
  for (let i = 1; i < vo.length; i++) {
    const end = vo[i - 1].t + spoken(vo[i - 1].key);
    if (vo[i].t < end + 120) throw new Error(`the "${vo[i].key}" line (${(vo[i].t / 1000).toFixed(2)} s) starts before "${vo[i - 1].key}" ends (${(end / 1000).toFixed(2)} s)`);
  }
  const pages = [];
  for (const v of vo) {
    if (v.title) continue;
    const words = VO[v.key].words.map((w) => ({ w: w.w, t0: v.t + w.t0 * 1000, t1: v.t + w.t1 * 1000 }));
    const split = paginate(words);
    if (split.flat().length !== words.length || split.some((p) => !p.length)) throw new Error(`could not split the "${v.key}" line into subtitles`);
    for (const p of split) pages.push({ id: pages.length, words: p, t0: p[0].t0 - 180, t1: p[p.length - 1].t1 + 650 });
  }
  for (let i = 0; i < pages.length; i++) {
    const p = pages[i], nextCard = cards.find((c) => c > p.t0);
    if (i + 1 < pages.length) p.t1 = Math.min(p.t1, pages[i + 1].t0);
    if (nextCard != null) p.t1 = Math.min(p.t1, nextCard);
  }
  return { total: at, vo: vo.map(({ t, key }) => ({ t, key })), pages };
}

// ---------------------------------------------------------------- render
// The site's sizes of the showreel: [width, VP9 quality (0: no .webm), H.264 quality, file name suffix]
// (lower quality numbers are better). The smaller sizes are scaled with dithering (zscale) and kept at a
// higher quality, or the scaled-down title-card noise is smoothed away and the gradient bands again.
const LADDER = [[1920, 0, 22, "-1200p"], [1440, 0, 21, "-900p"], [960, 0, 20, "-600p"]];
async function encode(master) {
  const name = process.env.NAME || "showreel";
  const ladder = process.env.OUT_W ? [[+process.env.OUT_W, +(process.env.VP9_CRF || 40), +(process.env.X264_CRF || 29), ""]] : LADDER;
  const enc = (...args) => execFileSync("ffmpeg", ["-y", "-loglevel", "error", "-i", master, ...args]);
  const outs = [];
  for (const [w, vp9, x264, suffix] of ladder) {
    const vf = w === W ? "null" : ladder === LADDER
      ? `zscale=w=${w}:h=${Math.round((w * H) / W / 2) * 2}:filter=lanczos:dither=error_diffusion,format=yuv420p`
      : `scale=${w}:-2:flags=lanczos`;
    if (vp9) {
      enc("-vf", vf, "-c:v", "libvpx-vp9", "-b:v", "0", "-crf", String(vp9), "-row-mt", "1", "-deadline", "good", "-cpu-used", "2", "-an", path.join(OUT, `${name}${suffix}.webm`));
      outs.push(`${name}${suffix}.webm`);
    }
    enc("-vf", vf, "-c:v", "libx264", "-preset", "slow", "-crf", String(x264), "-profile:v", "high", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-an", path.join(OUT, `${name}${suffix}.mp4`));
    outs.push(`${name}${suffix}.mp4`);
  }
  const posterAt = edit().posterAt || 0;
  enc("-ss", String(posterAt), "-frames:v", "1", "-vf", "scale=1600:-2:flags=lanczos", "-c:v", "libwebp", "-quality", "82", path.join(OUT, `${name}-poster.webp`));
  for (const f of [...outs, `${name}-poster.webp`].map((x) => path.join(OUT, x))) {
    console.log(`${path.relative(process.cwd(), f)}: ${(fs.statSync(f).size / 1e6).toFixed(2)} MB`);
  }
}

(async () => {
  if (process.env.MASTER) return encode(process.env.MASTER);
  const shots = edit();
  const plan = timeline(shots);
  fs.writeFileSync(process.env.PLAN || path.join(RAW, "plan.json"), JSON.stringify(plan, null, 1));
  if (process.env.PLAN_ONLY) {
    let at = 0;
    for (const s of shots) { console.log(`${(at / 1000).toFixed(2).padStart(6)}  ${(s.dur / 1000).toFixed(2).padStart(5)}  ${s.kind} ${s.key || s.take.name}`); at += s.dur; }
    for (const v of plan.vo) console.log(`  vo ${(v.t / 1000).toFixed(2)}-${((v.t + spoken(v.key)) / 1000).toFixed(2)} ${v.key}`);
    for (const p of plan.pages) console.log(`  cap ${(p.t0 / 1000).toFixed(2)}-${(p.t1 / 1000).toFixed(2)} ${p.words.map((w) => w.w).join(" ")}`);
    console.log(`${(plan.total / 1000).toFixed(2)} s, ${plan.vo.length} lines`);
    return;
  }
  const starts = [];
  let total = 0;
  for (const s of shots) { starts.push(total); total += s.dur; }
  const nFrames = Math.round((total / 1000) * FPS);
  const from = Math.round((+process.env.FROM || 0) * FPS), to = Math.min(nFrames, process.env.TO ? Math.round(+process.env.TO * FPS) : nFrames);
  const sheet = !!process.env.SHEET;
  console.log(`${shots.length} shots, ${(total / 1000).toFixed(2)} s, ${nFrames} frames`);

  const browser = await chromium.launch();
  const page = await (await browser.newContext({ viewport: { width: W, height: H }, deviceScaleFactor: 1 })).newPage();
  const files = {
    "/": path.join(__dirname, "editor.html"),
    "/icon.png": path.join(SITE, "..", "assets", "icon", "icon-512.png"),
    "/font/ibm-plex-sans-latin-wght-normal.woff2": path.join(SITE, "node_modules", "@fontsource-variable", "ibm-plex-sans", "files", "ibm-plex-sans-latin-wght-normal.woff2"),
  };
  await page.route("http://showreel.edit/**", (route) => {
    const p = new URL(route.request().url()).pathname;
    const file = p.startsWith("/raw/") ? path.join(RAW, p.slice(5)) : files[p];
    if (!file || !fs.existsSync(file)) return route.fulfill({ status: 404 });
    return route.fulfill({ body: fs.readFileSync(file), contentType: file.endsWith(".html") ? "text/html" : undefined });
  });
  await page.goto("http://showreel.edit/");
  await page.evaluate(() => window.ready());
  const wordWidth = await page.evaluate(() => window.wordWidth());
  for (const s of shots) if (s.kind === "logo") s.wordWidth = wordWidth;
  const cdp = await page.context().newCDPSession(page);

  fs.mkdirSync(OUT, { recursive: true });
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "showreel-edit-"));
  const master = path.join(work, "master.mp4");
  const ff = sheet ? null : spawn("ffmpeg", ["-y", "-loglevel", "error", "-f", "image2pipe", "-framerate", String(FPS), "-c:v", "mjpeg", "-i", "-",
    "-c:v", "libx264", "-preset", "medium", "-crf", "10", "-pix_fmt", "yuv420p", master], { stdio: ["pipe", "inherit", "inherit"] });
  const sheetFrames = [];
  const t0 = Date.now();
  let si = 0;
  for (let i = from; i < to; i++) {
    if (sheet && i % 10) continue;
    const t = (i * 1000) / FPS;
    while (si + 1 < shots.length && t >= starts[si + 1]) si++;
    while (si > 0 && t < starts[si]) si--;
    await page.evaluate((f) => window.render(f), frameSpec(shots[si], t - starts[si], t, plan.pages));
    const { data } = await cdp.send("Page.captureScreenshot", { format: "jpeg", quality: 95, optimizeForSpeed: true });
    const buf = Buffer.from(data, "base64");
    if (sheet) { const f = path.join(work, `s${String(sheetFrames.length).padStart(4, "0")}.jpg`); fs.writeFileSync(f, buf); sheetFrames.push(f); }
    else if (!ff.stdin.write(buf)) await new Promise((r) => ff.stdin.once("drain", r));
    if (i % 60 === 0) console.log(`frame ${i}/${to} (${((Date.now() - t0) / 1000).toFixed(0)} s)`);
  }
  await browser.close();

  if (sheet) {
    const out = path.join(process.env.SHEET_DIR || work, "sheet-%02d.jpg");
    execFileSync("ffmpeg", ["-y", "-loglevel", "error", "-framerate", "1", "-i", path.join(work, "s%04d.jpg"), "-vf", "scale=480:-1,tile=4x5:padding=4", out]);
    console.log(`contact sheets: ${out}`);
    return;
  }
  ff.stdin.end();
  await new Promise((r) => ff.on("close", r));
  if (process.env.KEEP_MASTER) fs.copyFileSync(master, process.env.KEEP_MASTER);
  await encode(master);
  fs.rmSync(work, { recursive: true, force: true });
})().catch((e) => { console.error(e); process.exit(1); });

// The showreel's shots, in order (used by edit.cjs). Times are milliseconds from the start of a shot;
// camera positions are in the app's page pixels (1280x800), with z the zoom (1 = the whole window).
// Camera keyframes are placed at moments the recorder saved (pointer presses, marks), so a new
// recording with slightly different timing still cuts together.
//
// A promo, about a minute: each feature gets a short title card and a few seconds of the best of its
// footage, sped up where nothing new happens. The voiceover (script.json, vo/) says the title and one
// line over the card and the footage after it; the features are examples, not a how-to.
module.exports = ({ take, has, footage, card, logo, fit, bound, timeOf, FULL, FPS, script }) => {
  const shots = [];
  const zoom = (c, k) => bound({ ...c, z: c.z * k });
  const shift = (c, dx, dy) => bound({ ...c, x: c.x + dx, y: c.y + dy });
  const bbox = (pts) => {
    const xs = pts.map((p) => p.x), ys = pts.map((p) => p.y);
    const x = Math.min(...xs), y = Math.min(...ys);
    return { x, y, w: Math.max(...xs) - x, h: Math.max(...ys) - y };
  };
  const union = (a, b) => bbox([{ x: a.x, y: a.y }, { x: a.x + a.w, y: a.y + a.h }, { x: b.x, y: b.y }, { x: b.x + b.w, y: b.y + b.h }]);
  const ptRect = (p, w, h) => ({ x: p.x - w / 2, y: p.y - h / 2, w, h });
  const lower = (r, h) => ({ x: r.x, y: r.y + r.h - h, w: r.w, h });
  // a camera that follows the spoofed position (smoothed over ±win frames), as keyframes
  function follow(s, tk, f0, f1, z, { dx = 0, dy = 0, every = 3, win = 12 } = {}) {
    const keys = [];
    for (let f = f0; f <= f1; f += every) {
      let sx = 0, sy = 0, n = 0;
      for (let k = f - win; k <= f + win; k++) {
        const p = (tk.frames[Math.max(0, Math.min(tk.frames.length - 1, k))] || {}).p;
        if (p) { sx += p.dx; sy += p.dy; n++; }
      }
      if (n) keys.push({ t: timeOf(s, f), ...bound({ x: sx / n + dx, y: sy / n + dy, z }), ease: "linear" });
    }
    return keys;
  }
  const deviceAt = (tk, f) => (tk.frames[f] && tk.frames[f].p) || null;

  // A shot's playback speed by source frame ([[frame, speed], ...], real speed before the first), its
  // length (to `endF`; past the take's end its last frame holds) and its one line under the footage.
  function pace(s, points, endF, cap) {
    const pts = [...points].sort((x, y) => x[0] - y[0]);
    let v = 1;
    for (const [f, sp] of pts) if (f <= s.from) v = sp;
    s.speed = v;
    s.ramp = [];
    let t = 0, f0 = s.from;
    for (const [f, sp] of pts) {
      if (f <= s.from) continue;
      t += ((f - f0) / FPS) * 1000 / v;
      s.ramp.push([t, sp]);
      f0 = f; v = sp;
    }
    s.dur = timeOf(s, endF);
    if (cap) s.captions = [{ key: cap, text: script[cap].screen, t0: 150, t1: s.dur - 120 }];
    return s.dur;
  }

  // ---- what this is
  shots.push(card("intro", { dur: 4000, gap: 110 }));

  // ---- Teleport: type a place, pick it, jump there
  if (has("teleport")) {
    shots.push(card("anywhere", { dur: 950 }));
    const tk = take("teleport");
    const [, pSearch, pResult, pTeleport] = tk.presses;
    const s = footage("teleport", { from: Math.max(0, pSearch - 6), fadeIn: 200 });
    const dur = pace(s, [[pSearch - 6, 2.2], [tk.mark("results").f - 2, 1.4], [pTeleport - 8, 1.1]], pTeleport + 34, "anywhere-cap");
    const search = fit(ptRect(tk.frames[pSearch], 360, 40), { pad: 56 });
    const results = fit(tk.mark("results").rect, { pad: 30, maxZ: 2.8 });
    const paris = fit({ x: 836 - 230, y: 400 - 140, w: 460, h: 280 }, { pad: 0 });
    s.cam = [
      { t: 0, ...zoom(search, 0.95) },
      { t: timeOf(s, tk.mark("results").f) - 200, ...search, ease: "out" },
      { t: timeOf(s, tk.mark("results").f) + 60, ...results, ease: "whip" },
      { t: timeOf(s, pResult) + 40, ...zoom(results, 1.04), ease: "linear" },
      { t: timeOf(s, pResult) + 380, ...paris, ease: "whip" },
      { t: timeOf(s, pTeleport) + 200, ...zoom(paris, 1.06), ease: "linear" },
      { t: dur, ...FULL, ease: "inOut" },
    ];
    s.fadeOut = 200;
    shots.push(s);
  }

  // ---- Routes: three stops on the map, cut to the route being built, then the iPhone driving it
  if (has("route")) {
    shots.push(card("roads", { dur: 1050 }));
    const tk = take("route");
    const [pa, pb, pc, , , pBuild] = tk.presses;
    const clicks = [pa, pb, pc].map((f) => tk.frames[f]);
    const all = fit(bbox(clicks), { pad: 110 });
    const a = footage("route", { from: Math.max(0, pa - 8), to: pc + 10, fadeIn: 200 });
    pace(a, [[pa - 8, 1.7]], pc + 10);
    a.cam = [{ t: 0, ...zoom(all, 1.12) }, { t: a.dur, ...all, ease: "out" }];
    shots.push(a);
    const builtF = tk.mark("built").f;
    const b = footage("route", { from: pBuild - 10 });
    const dur = pace(b, [[pBuild - 10, 1.4], [tk.mark("build-start").f + 4, 4], [builtF - 3, 1.2]], builtF + 34);
    const build = fit(tk.mark("build").rect, { pad: 64 });
    b.cam = [
      { t: 0, ...zoom(build, 1.05) },
      { t: timeOf(b, builtF) - 80, ...build, ease: "linear" },
      { t: dur, ...FULL, ease: "whip" },
    ];
    shots.push(b);
  }
  if (has("playback")) {
    const tk = take("playback");
    const play = tk.presses[0];
    const s = footage("playback", { from: Math.max(0, play - 6) });
    const hudF = tk.mark("hud").f;
    const dur = pace(s, [[play - 6, 1.6]], hudF + 54, "roads-cap");
    const trail = follow(s, tk, play + 10, play + 70, 1.8, { dy: 40 });
    const hud = fit(tk.mark("hud").rect, { pad: 70, maxZ: 3.2 });
    s.cam = [
      ...trail.map((k, i) => (i === 0 ? { ...k, t: 0 } : k)),
      { t: Math.max(timeOf(s, play + 72), timeOf(s, hudF) - 200), ...hud, ease: "whip" },
      { t: dur, ...zoom(hud, 1.05), ease: "linear" },
    ];
    s.fadeOut = 200;
    shots.push(s);
  }

  // ---- Joystick: the pad and the iPhone moving on the map in one frame
  if (has("joystick")) {
    shots.push(card("wheel", { dur: 900 }));
    const tk = take("joystick");
    const pads = tk.presses;
    const pPreset = pads[1];
    const last = pads[pads.length - 1];
    const s = footage("joystick", { from: Math.max(0, pPreset - 4), fadeIn: 200 });
    const dur = pace(s, [[pPreset - 4, 1.7]], last + 24, "wheel-cap");
    const pad = tk.mark("pad").rect;
    const path = [];
    for (let f = pPreset; f < tk.frames.length; f += 3) { const d = deviceAt(tk, f); if (d) path.push({ x: d.dx, y: d.dy }); }
    const both = fit(union(pad, bbox(path.length ? path : [{ x: 600, y: 400 }])), { pad: 34 });
    s.cam = [{ t: 0, ...zoom(both, 1.1) }, { t: dur, ...both, ease: "out" }];
    s.fadeOut = 200;
    shots.push(s);
  }

  // ---- Mirroring: Start mirroring, the screen; a click taps the iPhone (Weather), Home goes back
  if (has("mirror")) {
    shots.push(card("screen", { dur: 1000 }));
    const tk = take("mirror");
    const [, pStart, pWeather, pHome] = tk.presses;
    const s = footage("mirror", { from: Math.max(0, pStart - 10), fadeIn: 200 });
    const dur = pace(s, [[pStart - 10, 1.15], [pWeather - 16, 1], [pWeather + 6, 1.25]], pHome + 24, "screen-cap");
    const side = fit(union(tk.mark("modes").rect, tk.mark("start").rect), { pad: 40, dy: 50 });
    const ph = tk.mark("phone").rect;
    const phone = bound({ x: ph.x + ph.w / 2, y: 400, z: 1.06 });
    const phoneTop = fit({ x: ph.x, y: ph.y + 30, w: ph.w, h: ph.h * 0.6 }, { pad: 24 });
    const tools = fit(union(ph, tk.mark("home").rect), { pad: 20 });
    const tOn = timeOf(s, tk.mark("phone").f);
    s.cam = [
      { t: 0, ...side },
      { t: tOn - 60, ...zoom(side, 1.03), ease: "linear" },
      { t: tOn + 420, ...phone, ease: "whip" },
      { t: timeOf(s, pWeather) - 200, ...phone, ease: "linear" },
      { t: timeOf(s, pWeather) + 320, ...phoneTop, ease: "inOut" },
      { t: timeOf(s, pHome) - 260, ...phoneTop, ease: "linear" },
      { t: dur, ...tools, ease: "inOut" },
    ];
    s.fadeOut = 200;
    shots.push(s);
  }

  // ---- AI: the prompt typed in the terminal, the tool calls, Find My on the phone; then the folders
  if (has("agent-route")) {
    shots.push(card("ai", { dur: 1000 }));
    const tk = take("agent-route");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-route", { from: m("input") - 4, fadeIn: 200, pointer: false });
    const dur = pace(s, [[m("input") - 4, 2.2], [m("sent"), 3], [m("tap-line") - 2, 1.3], [m("found") + 10, 1.5]], m("found") + 64, "ai-cap");
    const termR = tk.mark("term").rect, inputR = tk.mark("input").rect, ph = tk.mark("phone").rect;
    const typing = fit({ x: termR.x, y: inputR.y - 150, w: termR.w, h: inputR.h + 190 }, { pad: 16 });
    const log = fit(lower(termR, 470), { pad: 14 });
    const phoneTop = fit({ x: ph.x, y: ph.y + 40, w: ph.w, h: ph.h * 0.56 }, { pad: 24 });
    const t = (k, d = 0) => timeOf(s, m(k)) + d;
    s.cam = [
      { t: 0, ...zoom(typing, 0.96) },
      { t: t("typed"), ...typing, ease: "out" },
      { t: t("sent", 300), ...log, ease: "whip" },
      { t: t("tap-line", -40), ...zoom(log, 1.03), ease: "linear" },
      { t: t("tap-line", 360), ...phoneTop, ease: "whip" },
      { t: dur, ...zoom(phoneTop, 1.06), ease: "linear" },
    ];
    s.poster = t("found", 300);
    s.fadeOut = 160;
    shots.push(s);
  }
  if (has("agent-folders")) {
    const tk = take("agent-folders");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-folders", { from: m("home-line") - 2, fadeIn: 160, pointer: false });
    const dur = pace(s, [[m("home-line") - 2, 1.8], [m("jiggle") + 4, 2.2], [m("fast"), 8], [m("slow"), 2]], m("tidy") + 24, "ai-cap2");
    const ph = tk.mark("phone").rect;
    const phone = fit({ x: ph.x, y: ph.y, w: ph.w, h: ph.h }, { pad: 16 });
    const grid = fit({ x: ph.x, y: ph.y + 20, w: ph.w, h: ph.h * 0.72 }, { pad: 18 });
    const t = (k, d = 0) => timeOf(s, m(k)) + d;
    s.cam = [
      { t: 0, ...phone },
      { t: t("jiggle", -100), ...phone, ease: "linear" },
      { t: t("jiggle", 250), ...grid, ease: "inOut" },
      { t: t("slow"), ...zoom(grid, 1.04), ease: "linear" },
      { t: dur, ...phone, ease: "inOut" },
    ];
    s.fadeOut = 220;
    shots.push(s);
  }

  // ---- Maps and colours: the map menu (satellite, light), then a run through the colour themes
  if (has("themes")) {
    shots.push(card("yours", { dur: 850 }));
    const tk = take("themes");
    const p = tk.presses;
    const [pMenu, pSat, pVector, pLight, pDark, pSettings] = p;
    const themeClicks = p.slice(7);
    const lastTheme = themeClicks[themeClicks.length - 1];
    const s = footage("themes", { from: Math.max(0, pMenu - 6), fadeIn: 200 });
    const dur = pace(s, [[pMenu - 6, 2], [pSat + 10, 2.6], [themeClicks[0] - 8, 2.2]], lastTheme + 16, "yours-cap");
    const menu = fit(bbox([pMenu, pSat, pVector, pLight, pDark].map((f) => tk.frames[f])), { pad: 150 });
    const grid = fit(bbox(themeClicks.map((f) => tk.frames[f])), { pad: 150 });
    s.cam = [
      { t: 0, ...zoom(menu, 1.06) },
      { t: timeOf(s, pSat) + 200, ...zoom(menu, 0.75), ease: "inOut" },
      { t: timeOf(s, pSettings) - 100, ...shift(zoom(grid, 0.8), 0, -40), ease: "whip" },
      { t: timeOf(s, themeClicks[0]), ...grid, ease: "inOut" },
      { t: dur, ...zoom(grid, 1.05), ease: "linear" },
    ];
    s.fadeOut = 300;
    shots.push(s);
  }

  // ---- the name
  shots.push(logo("logo"));

  // the poster: a frame of the agent at work, as the site shows it before the video plays
  let at = 0;
  for (const s of shots) { if (s.poster != null) shots.posterAt = (at + s.poster) / 1000; at += s.dur; }
  // CLIP=1: just the footage (no title cards or name), for the site's feature clips; poster halfway in
  if (!process.env.CLIP) return shots;
  const clip = shots.filter((s) => s.kind === "footage");
  clip.posterAt = clip.reduce((t, s) => t + s.dur, 0) * 0.55 / 1000;
  return clip;
};

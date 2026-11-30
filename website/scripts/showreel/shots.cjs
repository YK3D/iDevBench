// The showreel's shots, in order (used by edit.cjs). Times are milliseconds from the start of a shot;
// camera positions are in the app's page pixels (1280x800), with z the zoom (1 = the whole window).
// Camera keyframes are placed at moments the recorder saved (pointer presses, marks), so a new
// recording with slightly different timing still cuts together.
//
// The story goes from the simplest idea to the most advanced: what the app is, a jump to a place,
// a trip on real roads, driving it live, the iPhone's screen, an AI assistant using both, and last
// the look of the app. Each title card and subtitle comes from script.json; a scene lasts at least
// as long as its longer (described) voiceover, so the three versions share one picture.
module.exports = ({ take, has, footage, card, logo, fit, bound, timeOf, FULL, FPS, need, script }) => {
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

  // Playback speed through a shot and its subtitles. `points` are speed changes by source frame
  // ([[frame, speed], ...], real speed before the first); `caps` are the subtitles ([[frame, key]]),
  // each shown until the next one, the last until `endF`. Where a subtitle's voiceover needs longer
  // than the footage under it, that stretch plays slower (down to half speed).
  function pace(s, points, caps, endF) {
    const speedAt = (f) => { let v = 1; for (const [pf, pv] of points) if (f >= pf) v = pv; return v; };
    const ends = [...caps.slice(1).map((c) => c[0]), endF];
    const breaks = [...new Set([s.from, ...points.map((p) => p[0]), ...caps.map((c) => c[0]), endF])]
      .filter((f) => f >= s.from && f <= endF).sort((a, b) => a - b);
    const natural = (a, b) => {
      let ms = 0;
      for (let i = 0; i < breaks.length - 1; i++) {
        const lo = Math.max(a, breaks[i]), hi = Math.min(b, breaks[i + 1]);
        if (hi > lo) ms += ((hi - lo) / FPS) * 1000 / speedAt(breaks[i]);
      }
      return ms;
    };
    const factor = caps.map(([f, key], i) => {
      const have = natural(f, ends[i]), want = need(key) * 1000 + 450;
      return have >= want ? 1 : Math.max(0.5, have / want);
    });
    const slowAt = (f) => { let k = 1; caps.forEach(([cf], i) => { if (f >= cf && f < ends[i]) k = factor[i]; }); return k; };
    let t = 0;
    s.ramp = [];
    for (let i = 0; i < breaks.length - 1; i++) {
      const v = speedAt(breaks[i]) * slowAt(breaks[i]);
      if (i === 0) s.speed = v; else s.ramp.push([t, v]);
      t += ((breaks[i + 1] - breaks[i]) / FPS) * 1000 / v;
    }
    s.ramp.push([t, speedAt(endF)]);
    s.dur = timeOf(s, endF) + 250;
    s.captions = caps.map(([f, key], i) => ({ key, text: script[key].screen, t0: timeOf(s, f), t1: i + 1 < caps.length ? timeOf(s, caps[i + 1][0]) : s.dur - 120 }));
    return s.dur;
  }
  const lastFrame = (tk, f) => Math.min(tk.frames.length - 1, f);

  // ---- what this is
  shots.push(card("intro", { gap: 140 }));

  // ---- 1. Teleport: the Teleport tab, type a place, pick the result, Teleport here
  if (has("teleport")) {
    shots.push(card("anywhere"));
    const tk = take("teleport");
    const [pTab, pSearch, pResult, pTeleport] = tk.presses;
    const s = footage("teleport", { from: Math.max(0, pTab - 14), fadeIn: 260 });
    const dur = pace(s, [[pSearch + 4, 1.3], [tk.mark("results").f - 4, 1]], [[pTab - 6, "t1"], [pTeleport - 12, "t2"]], pTeleport + 90); // past the take's end: its last frame holds
    const tabs = fit({ x: 10, y: 140, w: 372, h: 230 }, { pad: 14 });
    const search = fit(ptRect(tk.frames[pSearch], 360, 40), { pad: 56 });
    const results = fit(tk.mark("results").rect, { pad: 30, maxZ: 2.8 });
    const paris = fit({ x: 836 - 230, y: 400 - 140, w: 460, h: 280 }, { pad: 0 });
    const teleport = fit(tk.mark("teleport").rect, { pad: 90 });
    s.cam = [
      { t: 0, ...zoom(tabs, 1.08) },
      { t: timeOf(s, pTab) + 200, ...tabs, ease: "out" },
      { t: timeOf(s, pSearch) - 380, ...tabs, ease: "linear" },
      { t: timeOf(s, pSearch) - 40, ...search, ease: "whip" },
      { t: timeOf(s, tk.mark("results").f) - 300, ...zoom(search, 1.04), ease: "linear" },
      { t: timeOf(s, tk.mark("results").f) + 60, ...results, ease: "whip" },
      { t: timeOf(s, pResult) + 60, ...zoom(results, 1.04), ease: "linear" },
      { t: timeOf(s, pResult) + 420, ...paris, ease: "whip" },
      { t: timeOf(s, pTeleport) - 420, ...zoom(paris, 1.06), ease: "linear" },
      { t: timeOf(s, pTeleport) - 60, ...teleport, ease: "whip" },
      { t: timeOf(s, pTeleport) + 420, ...teleport, ease: "linear" },
      { t: Math.min(dur - 200, timeOf(s, pTeleport) + 1150), ...FULL, ease: "inOut" },
    ];
    s.fadeOut = 280;
    shots.push(s);
  }

  // ---- 2. Route: three checkpoints on the map, two dragged in the list, Build route, the result
  if (has("route")) {
    shots.push(card("trip"));
    const tk = take("route");
    const [pa, pb, pc, , , pBuild] = tk.presses;
    const s = footage("route", { from: Math.max(0, pa - 16), fadeIn: 380 });
    const builtF = tk.mark("built").f;
    const dur = pace(s, [[tk.mark("list").f + 4, 1.25], [pBuild - 8, 1], [tk.mark("build-start").f + 4, 2.4], [builtF - 3, 1]],
      [[pa - 10, "r1"], [tk.mark("scroll").f, "r2"], [pBuild - 10, "r3"]], lastFrame(tk, builtF + 48));
    const clicks = [pa, pb, pc].map((f) => tk.frames[f]);
    const near = (p) => fit(ptRect(p, 560, 350), { pad: 0 });
    const all = fit(bbox(clicks), { pad: 90 });
    const list = fit(tk.mark("list").rect, { pad: 18 });
    const build = fit(tk.mark("build").rect, { pad: 64 });
    const built = timeOf(s, builtF);
    const scroll = timeOf(s, tk.mark("scroll").f);
    s.cam = [
      { t: 0, ...zoom(near(clicks[0]), 0.86) },
      { t: timeOf(s, pa) - 40, ...near(clicks[0]), ease: "out" },
      { t: timeOf(s, pa) + 160, ...near(clicks[0]), ease: "linear" },
      { t: timeOf(s, pb) - 40, ...near(clicks[1]), ease: "inOut" },
      { t: timeOf(s, pb) + 160, ...near(clicks[1]), ease: "linear" },
      { t: timeOf(s, pc) - 40, ...near(clicks[2]), ease: "inOut" },
      { t: timeOf(s, pc) + 200, ...near(clicks[2]), ease: "linear" },
      { t: timeOf(s, pc) + 650, ...all, ease: "inOut" },
      { t: scroll - 40, ...zoom(all, 1.03), ease: "linear" },
      { t: scroll + 340, ...list, ease: "whip" },
      { t: timeOf(s, pBuild) - 520, ...zoom(list, 1.05), ease: "linear" },
      { t: timeOf(s, pBuild) - 90, ...build, ease: "whip" },
      { t: built + 450, ...zoom(build, 1.06), ease: "linear" },
      { t: Math.min(dur - 100, built + 1250), ...FULL, ease: "inOut" },
    ];
    s.fadeOut = 280;
    shots.push(s);
  }

  // ---- 3. Playback: Play, then follow the iPhone along the route, the live speed, pull out
  if (has("playback")) {
    const tk = take("playback");
    const play = tk.presses[0];
    const s = footage("playback", { from: Math.max(0, play - 20), fadeIn: 260 });
    const hudF = tk.mark("hud").f;
    const dur = pace(s, [], [[play - 12, "p1"], [hudF - 6, "p2"]], lastFrame(tk, hudF + 120));
    const player = fit(tk.mark("player").rect, { pad: 16 });
    const hud = fit(tk.mark("hud").rect, { pad: 70, maxZ: 3.2 });
    const tPlay = timeOf(s, play);
    const f0 = play + 14, f1 = play + 14 + 66;
    const trail = follow(s, tk, f0, f1, 1.8, { dy: 40 });
    const tHud = Math.max(timeOf(s, f1) + 330, timeOf(s, hudF));
    s.cam = [
      { t: 0, ...zoom(player, 1.1) },
      { t: tPlay + 100, ...player, ease: "out" },
      { t: tPlay + 260, ...player, ease: "linear" },
      ...trail.map((k, i) => (i === 0 ? { ...k, t: Math.max(k.t, tPlay + 600), ease: "whip" } : k)),
      { t: tHud, ...hud, ease: "whip" },
      { t: tHud + 1700, ...zoom(hud, 1.06), ease: "linear" },
      { t: Math.min(dur - 300, tHud + 2600), ...FULL, ease: "inOut" },
    ];
    s.fadeOut = 280;
    shots.push(s);
  }

  // ---- 4. Joystick: the pad and the iPhone moving on the map in one frame
  if (has("joystick")) {
    shots.push(card("steer"));
    const tk = take("joystick");
    const pads = tk.presses;
    const pPreset = pads[1];
    const last = pads[pads.length - 1];
    const s = footage("joystick", { from: Math.max(0, pPreset - 16), fadeIn: 260 });
    const dur = pace(s, [], [[pPreset - 10, "j1"]], lastFrame(tk, last + 40));
    const pad = tk.mark("pad").rect;
    const path = [];
    for (let f = pPreset; f < tk.frames.length; f += 3) { const d = deviceAt(tk, f); if (d) path.push({ x: d.dx, y: d.dy }); }
    const both = fit(union(pad, bbox(path.length ? path : [{ x: 600, y: 400 }])), { pad: 34 });
    s.cam = [
      { t: 0, ...zoom(both, 1.12) },
      { t: timeOf(s, last), ...both, ease: "inOut" },
      { t: Math.min(dur - 200, timeOf(s, last) + 900), ...zoom(both, 0.98), ease: "linear" },
    ];
    s.fadeOut = 280;
    shots.push(s);
  }

  // ---- 5. Mirroring: the Mirroring section, Start mirroring, the screen; a click on it taps the
  //         iPhone (Weather opens), and the Home button beside it goes back
  if (has("mirror")) {
    shots.push(card("screen"));
    const tk = take("mirror");
    const [pTab, pStart, pWeather, pHome] = tk.presses;
    const s = footage("mirror", { from: Math.max(0, pTab - 14), fadeIn: 260 });
    const dur = pace(s, [], [[pTab - 8, "m1"], [pWeather - 12, "m2"], [pHome - 12, "m3"]], pHome + 66);
    const side = fit(union(tk.mark("modes").rect, tk.mark("start").rect), { pad: 40, dy: 50 });
    const ph = tk.mark("phone").rect;
    const phone = bound({ x: ph.x + ph.w / 2, y: 400, z: 1.06 });
    const phoneTop = fit({ x: ph.x, y: ph.y + 30, w: ph.w, h: ph.h * 0.6 }, { pad: 24 });
    const tools = fit(union(ph, tk.mark("home").rect), { pad: 20 });
    const tOn = timeOf(s, tk.mark("phone").f);
    s.cam = [
      { t: 0, ...zoom(side, 1.06) },
      { t: timeOf(s, pTab) + 160, ...side, ease: "out" },
      { t: tOn - 60, ...zoom(side, 1.04), ease: "linear" },
      { t: tOn + 520, ...phone, ease: "whip" },
      { t: timeOf(s, pWeather) - 260, ...zoom(phone, 1.02), ease: "linear" },
      { t: timeOf(s, pWeather) + 380, ...phoneTop, ease: "inOut" },
      { t: timeOf(s, pHome) - 700, ...zoom(phoneTop, 1.04), ease: "linear" },
      { t: timeOf(s, pHome) - 120, ...tools, ease: "inOut" },
      { t: dur, ...zoom(tools, 1.03), ease: "linear" },
    ];
    s.fadeOut = 260;
    shots.push(s);
  }

  // The agent's terminal and the iPhone: read the prompt as it's typed, follow the tool calls, then
  // look at the phone when the agent touches it.
  // ---- 6. "create a route ... confirm from screen mirroring"
  if (has("agent-route")) {
    shots.push(card("ai"));
    const tk = take("agent-route");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-route", { from: 0, fadeIn: 260, pointer: false });
    const dur = pace(s, [[m("input") + 4, 1.15], [m("sent") + 6, 1.2], [m("tap-line") - 4, 1], [m("found") + 20, 1.1], [m("answer") - 2, 1]],
      [[m("input"), "a1"], [m("sent") + 6, "a2"], [m("tap-line") - 4, "a3"], [m("answer") - 2, "a4"]], lastFrame(tk, m("answer") + 50));
    const termR = tk.mark("term").rect, inputR = tk.mark("input").rect, ph = tk.mark("phone").rect;
    const typing = fit({ x: termR.x, y: inputR.y - 150, w: termR.w, h: inputR.h + 190 }, { pad: 16 });
    const log = fit(lower(termR, 470), { pad: 14 });
    const phoneTop = fit({ x: ph.x, y: ph.y + 40, w: ph.w, h: ph.h * 0.56 }, { pad: 24 });
    const both = fit({ x: termR.x, y: termR.y, w: ph.x + ph.w - termR.x, h: termR.h }, { pad: 10 });
    const t = (k, d = 0) => timeOf(s, m(k)) + d;
    s.cam = [
      { t: 0, ...both },
      { t: t("input", -40), ...both, ease: "linear" },
      { t: t("input", 520), ...typing, ease: "inOut" },
      { t: t("typed"), ...zoom(typing, 1.03), ease: "linear" },
      { t: t("sent", 420), ...log, ease: "whip" },
      { t: t("tap-line", -40), ...zoom(log, 1.03), ease: "linear" },
      { t: t("tap-line", 420), ...phoneTop, ease: "whip" },
      { t: t("found", 1200), ...zoom(phoneTop, 1.05), ease: "linear" },
      { t: t("answer", -30), ...zoom(phoneTop, 1.05), ease: "linear" },
      { t: t("answer", 420), ...log, ease: "whip" },
      { t: dur, ...zoom(log, 1.03), ease: "linear" },
    ];
    s.poster = t("found", 900);
    shots.push(s);
  }

  // ---- 7. "now organize my home screen into folders" (the drags after the first at 3x)
  if (has("agent-folders")) {
    const tk = take("agent-folders");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-folders", { from: 0, pointer: false });
    const dur = pace(s, [[m("input") + 4, 1.15], [m("home-line") - 4, 1], [m("jiggle") + 6, 1.25], [m("fast"), 3], [m("slow"), 1], [m("answer") - 2, 1]],
      [[m("input"), "f1"], [m("jiggle") - 20, "f2"], [m("tidy") - 10, "f3"]], lastFrame(tk, m("answer") + 60));
    const inputR = tk.mark("input").rect, ph = tk.mark("phone").rect;
    const term = take("agent-route").mark("term").rect;
    const typing = fit({ x: term.x, y: inputR.y - 150, w: term.w, h: inputR.h + 190 }, { pad: 16 });
    const log = fit(lower(term, 470), { pad: 14 });
    const phone = fit({ x: ph.x, y: ph.y, w: ph.w, h: ph.h }, { pad: 16 });
    const grid = fit({ x: ph.x, y: ph.y + 20, w: ph.w, h: ph.h * 0.72 }, { pad: 18 });
    const both = fit({ x: term.x, y: term.y, w: ph.x + ph.w - term.x, h: term.h }, { pad: 10 });
    const t = (k, d = 0) => timeOf(s, m(k)) + d;
    s.cam = [
      { t: 0, ...zoom(typing, 0.97) },
      { t: t("input", 300), ...typing, ease: "out" },
      { t: t("home-line", -60), ...zoom(typing, 1.03), ease: "linear" },
      { t: t("home-line", 380), ...phone, ease: "whip" },
      { t: t("jiggle", -200), ...phone, ease: "linear" },
      { t: t("jiggle", 250), ...grid, ease: "inOut" },
      { t: t("slow"), ...zoom(grid, 1.04), ease: "linear" },
      { t: t("tidy", 500), ...phone, ease: "inOut" },
      { t: t("answer", -30), ...phone, ease: "linear" },
      { t: t("answer", 420), ...both, ease: "inOut" },
      { t: dur, ...zoom(both, 1.02), ease: "linear" },
    ];
    s.fadeOut = 380;
    shots.push(s);
  }

  // ---- 8. Maps and colours: the map menu (satellite, then the light vector map), then colour themes
  if (has("themes")) {
    shots.push(card("yours"));
    const tk = take("themes");
    const p = tk.presses;
    const [pMenu, pSat, pVector, pLight, pDark, pSettings] = p;
    const themeClicks = p.slice(7);
    const lastTheme = themeClicks[themeClicks.length - 1];
    const s = footage("themes", { from: Math.max(0, pMenu - 12), fadeIn: 260 });
    const dur = pace(s, [[pSat + 15, 1.6], [pLight - 6, 1], [pLight + 16, 1.8], [themeClicks[0] - 8, 1.25], [lastTheme + 6, 1]],
      [[pMenu - 8, "c1"]], lastFrame(tk, lastTheme + 40));
    const menu = fit(bbox([pMenu, pSat, pVector, pLight, pDark].map((f) => tk.frames[f])), { pad: 150 });
    const grid = fit(bbox(themeClicks.map((f) => tk.frames[f])), { pad: 150 });
    s.cam = [
      { t: 0, ...zoom(menu, 1.1) },
      { t: timeOf(s, pSat), ...menu, ease: "out" },
      { t: timeOf(s, pSat) + 200, ...menu, ease: "linear" },
      { t: timeOf(s, pSat) + 700, ...zoom(menu, 0.75), ease: "inOut" },
      { t: timeOf(s, pDark) + 100, ...zoom(menu, 0.75), ease: "linear" },
      { t: timeOf(s, pSettings) - 120, ...shift(zoom(grid, 0.8), 0, -40), ease: "whip" },
      { t: timeOf(s, themeClicks[0]) - 60, ...grid, ease: "inOut" },
      { t: timeOf(s, lastTheme), ...zoom(grid, 1.05), ease: "linear" },
      { t: Math.min(dur - 100, timeOf(s, lastTheme) + 800), ...FULL, ease: "inOut" },
    ];
    s.fadeOut = 420;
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

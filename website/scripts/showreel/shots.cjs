// The showreel's shots, in order (used by edit.cjs). Times are milliseconds from the start of a shot;
// camera positions are in the app's page pixels (1280x800), with z the zoom (1 = the whole window).
// Camera keyframes are placed at moments the recorder saved (pointer presses, marks), so a new
// recording with slightly different timing still cuts together.
//
// A promo, about a minute: each feature gets a title card (its title said over it) and a few seconds of
// the best of its footage, sped up where nothing new happens, with one line said over it and shown as
// the subtitle (script.json, vo/). The features are examples, not a how-to.
module.exports = ({ take, has, footage, card, logo, fit, bound, timeOf, FULL, FPS, spoken }) => {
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

  // ---- the voiceover's clock: where the edit is, and where the last line said ends
  const now = () => shots.reduce((n, s) => n + s.dur, 0);
  let voEnd = 0;
  // a title card: before it, the line said over the footage must have finished (the last shot holds)
  function addCard(c) {
    const short = voEnd + 250 - now();
    if (short > 0 && shots.length) shots[shots.length - 1].dur += short;
    voEnd = now() + 120 + spoken(c.key);
    shots.push(c);
  }
  // a line said over footage shot `s` (about to be added), `at` ms into it, or as soon as the line before ends
  function say(s, key, at = 200) {
    const start = Math.max(now() + at, voEnd + 120) - now();
    (s.vo = s.vo || []).push({ key, at: start });
    voEnd = now() + start + spoken(key);
    return start;
  }

  // A shot's playback speed by source frame ([[frame, speed], ...], real speed before the first) and its
  // length (to `endF`; past the take's end its last frame holds). With `minDur`, all of it plays slower
  // so it lasts that long.
  function pace(s, points, endF, minDur = 0) {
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
    if (minDur > s.dur) {
      const k = s.dur / minDur;
      s.speed *= k;
      s.ramp = s.ramp.map(([at, sp]) => [at / k, sp * k]);
      s.dur = timeOf(s, endF);
    }
    return s.dur;
  }
  const lineDur = (key, at = 200) => at + spoken(key) + 300;

  // ---- what this is
  addCard(card("intro", { dur: 3600, gap: 110 }));

  // ---- Teleport: type a place, pick it, jump there
  if (has("teleport")) {
    addCard(card("anywhere", { dur: 1500 }));
    const tk = take("teleport");
    const [, pSearch, pResult, pTeleport] = tk.presses;
    const s = footage("teleport", { from: Math.max(0, pSearch - 6), fadeIn: 200 });
    say(s, "anywhere-line");
    const dur = pace(s, [[pSearch - 6, 2.4], [tk.mark("results").f - 2, 1.5], [pTeleport - 8, 1.2]], pTeleport + 30, lineDur("anywhere-line"));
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
    addCard(card("roads", { dur: 1500 }));
    const tk = take("route");
    const [pa, pb, pc, , , pBuild] = tk.presses;
    const clicks = [pa, pb, pc].map((f) => tk.frames[f]);
    const all = fit(bbox(clicks), { pad: 110 });
    const a = footage("route", { from: Math.max(0, pa - 8), to: pc + 10, fadeIn: 200 });
    say(a, "roads-line");
    pace(a, [[pa - 8, 1.9]], pc + 10);
    a.cam = [{ t: 0, ...zoom(all, 1.12) }, { t: a.dur, ...all, ease: "out" }];
    shots.push(a);
    const builtF = tk.mark("built").f;
    const b = footage("route", { from: pBuild - 10 });
    const dur = pace(b, [[pBuild - 10, 1.5], [tk.mark("build-start").f + 4, 4], [builtF - 3, 1.3]], builtF + 30,
      lineDur("roads-line") - a.dur);
    const build = fit(tk.mark("build").rect, { pad: 64 });
    b.cam = [
      { t: 0, ...zoom(build, 1.05) },
      { t: timeOf(b, builtF) - 80, ...build, ease: "linear" },
      { t: dur, ...FULL, ease: "whip" },
    ];
    shots.push(b);
  }

  // ---- Road-aware driving: the option turned on, the trip built again, the line's new colours
  if (has("road-aware")) {
    addCard(card("aware", { dur: 1500 }));
    const tk = take("road-aware");
    const m = (k) => tk.mark(k).f;
    const [pSection, pToggle, pBuild] = tk.presses;
    const s = footage("road-aware", { from: Math.max(0, pSection - 6), fadeIn: 200 });
    say(s, "aware-line");
    const dur = pace(s, [[pSection - 6, 1.7], [m("build-start") + 4, 4], [m("built") - 3, 1.2]], m("legend") + 30, 3400);
    const side = fit(union(tk.mark("section").rect, tk.mark("toggle").rect), { pad: 30, maxZ: 2.4 });
    const build = fit(tk.mark("build").rect, { pad: 70, maxZ: 2.6 });
    const mapView = fit({ x: 400, y: 30, w: 870, h: 750 }, { pad: 0 });
    const t = (f, d = 0) => timeOf(s, f) + d;
    s.cam = [
      { t: 0, ...zoom(side, 0.94) },
      { t: t(pToggle, 120), ...side, ease: "out" },
      { t: t(pBuild, -220), ...build, ease: "inOut" },
      { t: t(m("built"), -120), ...build, ease: "linear" },
      { t: t(m("built"), 380), ...mapView, ease: "whip" },
      { t: dur, ...zoom(mapView, 1.05), ease: "linear" },
    ];
    s.fadeOut = 200;
    shots.push(s);
  }
  // the trip driven: the car slows for each bend (the speed in the corner)
  if (has("playback")) {
    const tk = take("playback");
    const play = tk.presses[0];
    const s = footage("playback", { from: Math.max(0, play - 6), fadeIn: 160 });
    const hudF = tk.mark("hud").f;
    const dur = pace(s, [[play - 6, 1.9]], hudF + 44);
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

  // ---- Mirroring: Start mirroring, the screen; a swipe to the second page, Weather, Home
  if (has("mirror")) {
    addCard(card("screen", { dur: 1500 }));
    const tk = take("mirror");
    const m = (k) => tk.mark(k).f;
    const [, pStart, pSwipe, pWeather, pHome] = tk.presses;
    const s = footage("mirror", { from: Math.max(0, pStart - 10), fadeIn: 200 });
    say(s, "screen-line");
    const dur = pace(s, [[pStart - 10, 1.3], [m("phone") + 4, 1.15], [pWeather + 6, 1.3]], pHome + 22, lineDur("screen-line"));
    const side = fit(union(tk.mark("modes").rect, tk.mark("start").rect), { pad: 40, dy: 50 });
    const ph = tk.mark("phone").rect;
    const phone = bound({ x: ph.x + ph.w / 2, y: 400, z: 1.06 });
    const phoneTop = fit({ x: ph.x, y: ph.y + 30, w: ph.w, h: ph.h * 0.6 }, { pad: 24 });
    const tools = fit(union(ph, tk.mark("home").rect), { pad: 20 });
    const tOn = timeOf(s, m("phone"));
    s.cam = [
      { t: 0, ...side },
      { t: tOn - 60, ...zoom(side, 1.03), ease: "linear" },
      { t: tOn + 420, ...phone, ease: "whip" },
      { t: timeOf(s, pSwipe), ...phone, ease: "linear" },
      { t: timeOf(s, pWeather) - 150, ...zoom(phone, 1.08), ease: "linear" },
      { t: timeOf(s, pWeather) + 320, ...phoneTop, ease: "inOut" },
      { t: timeOf(s, pHome) - 260, ...phoneTop, ease: "linear" },
      { t: dur, ...tools, ease: "inOut" },
    ];
    s.fadeOut = 200;
    shots.push(s);
  }

  // ---- AI: the trip in the Location section, Find My on the phone, the battery, the folders, more asks
  if (has("agent-route")) {
    addCard(card("ai", { dur: 1500 }));
    const tk = take("agent-route");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-route", { from: m("input") - 4, fadeIn: 200, pointer: false });
    say(s, "ai-mcp");
    const dur = pace(s, [[m("input") - 4, 1.6], [m("sent"), 2.2], [m("routed") + 2, 0.85]], m("watched"));
    const termR = tk.mark("term").rect, inputR = tk.mark("input").rect;
    const typing = fit({ x: termR.x, y: inputR.y - 150, w: termR.w, h: inputR.h + 190 }, { pad: 16 });
    const log = fit(lower(termR, 400), { pad: 14 });
    const t = (k, d = 0) => timeOf(s, m(k)) + d;
    s.cam = [
      { t: 0, ...zoom(typing, 0.96) },
      { t: t("typed"), ...typing, ease: "out" },
      { t: t("sent", 300), ...log, ease: "whip" },
      { t: t("routed", -60), ...zoom(log, 1.03), ease: "linear" },
      { t: t("routed", 420), ...FULL, ease: "whip" },
      { t: dur, ...shift(zoom(FULL, 1.06), -20, 20), ease: "linear" },
    ];
    s.fadeOut = 160;
    shots.push(s);
  }
  if (has("agent-findmy")) {
    const tk = take("agent-findmy");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-findmy", { from: 0, fadeIn: 160, pointer: false });
    const speeds = [[0, 2.2], [m("tap-line") - 2, 1.2], [m("found") + 10, 1.4]];
    pace(s, speeds, m("found") + 46);
    const at = say(s, "ai-trip", timeOf(s, m("tapped")) - 200);
    pace(s, speeds, m("found") + 46, at + spoken("ai-trip") + 450);
    const termR = tk.mark("term").rect, ph = tk.mark("phone").rect;
    const log = fit(lower(termR, 400), { pad: 14 });
    const phoneTop = fit({ x: ph.x, y: ph.y + 40, w: ph.w, h: ph.h * 0.56 }, { pad: 24 });
    const t = (k, d = 0) => timeOf(s, m(k)) + d;
    s.cam = [
      { t: 0, ...log },
      { t: t("tap-line", -40), ...zoom(log, 1.03), ease: "linear" },
      { t: t("tap-line", 360), ...phoneTop, ease: "whip" },
      { t: s.dur, ...zoom(phoneTop, 1.06), ease: "linear" },
    ];
    s.poster = t("found", 300);
    s.fadeOut = 160;
    shots.push(s);
  }
  if (has("agent-battery")) {
    const tk = take("agent-battery");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-battery", { from: m("input") - 4, fadeIn: 160, pointer: false });
    say(s, "ai-fix");
    const dur = pace(s, [[m("input") - 4, 2.4], [m("sent"), 3.2], [m("settings") - 4, 1.8], [m("battery") + 2, 1.2], [m("found") + 8, 1.6]], m("found") + 40, lineDur("ai-fix"));
    const inputR = tk.mark("input").rect, ph = tk.mark("phone").rect;
    const typing = fit({ x: inputR.x - 10, y: inputR.y - 90, w: inputR.w + 20, h: inputR.h + 120 }, { pad: 16, maxZ: 2.4 });
    const phone = fit(ph, { pad: 16 });
    const lowerPhone = fit({ x: ph.x, y: ph.y + ph.h * 0.42, w: ph.w, h: ph.h * 0.56 }, { pad: 20 });
    const t = (k, d = 0) => timeOf(s, m(k)) + d;
    s.cam = [
      { t: 0, ...typing },
      { t: t("sent", 200), ...zoom(typing, 1.03), ease: "linear" },
      { t: t("phone", 300), ...phone, ease: "whip" },
      { t: t("battery", 100), ...phone, ease: "linear" },
      { t: t("battery", 500), ...lowerPhone, ease: "inOut" },
      { t: dur, ...zoom(lowerPhone, 1.05), ease: "linear" },
    ];
    s.fadeOut = 160;
    shots.push(s);
  }
  if (has("agent-folders")) {
    const tk = take("agent-folders");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-folders", { from: m("home-line") - 2, fadeIn: 160, pointer: false });
    say(s, "ai-tidy", 300);
    const dur = pace(s, [[m("home-line") - 2, 2.2], [m("jiggle") + 4, 2.6], [m("fast"), 9], [m("slow"), 2.2]], m("tidy") + 20, lineDur("ai-tidy", 300));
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
    s.fadeOut = 200;
    shots.push(s);
  }
  if (has("agent-more")) {
    const tk = take("agent-more");
    const m = (k) => tk.mark(k).f;
    const s = footage("agent-more", { from: m("input") - 2, fadeIn: 200, pointer: false });
    say(s, "ai-more");
    const dur = pace(s, [[m("input") - 2, 1.5]], m("done") + 6, lineDur("ai-more"));
    const inputR = tk.mark("input").rect;
    const box = fit({ x: inputR.x - 10, y: inputR.y - 40, w: inputR.w + 20, h: inputR.h + 80 }, { pad: 10, maxZ: 2.4 });
    s.cam = [{ t: 0, ...zoom(box, 0.96) }, { t: dur, ...zoom(box, 1.04), ease: "linear" }];
    s.fadeOut = 260;
    shots.push(s);
  }

  // ---- the name
  addCard(logo("logo"));

  // the poster: a frame of the agent at work, as the site shows it before the video plays
  let at = 0;
  for (const s of shots) { if (s.poster != null) shots.posterAt = (at + s.poster) / 1000; at += s.dur; }
  // CLIP=1: just the footage (no title cards or name), for the site's feature clips; poster halfway in
  if (!process.env.CLIP) return shots;
  const clip = shots.filter((s) => s.kind === "footage");
  clip.posterAt = clip.reduce((t, s) => t + s.dur, 0) * 0.55 / 1000;
  return clip;
};

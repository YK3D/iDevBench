import { useEffect, useRef, useState } from "react";
import AppWindow from "./AppWindow.jsx";
import Icon from "./Icon.jsx";
import { prefersReducedMotion } from "../lib/motion.js";

// The tour at the top of the page (website/scripts/showreel), with its voiceover and music inside the
// video file, so sound and picture can't drift apart. It tries to start with sound; browsers usually
// allow that only once the visitor has interacted with the site, so otherwise it plays muted with a
// clear "Tap for sound" button (turning the sound on starts it again from the beginning). A click on it
// pauses or plays it. It also pauses while it is off screen or the tab or window isn't in front, and
// carries on when it is (unless the visitor paused it). The controls sit over the video, or under it on
// phones, where full screen also turns it sideways where the browser allows.
const SIZES = ["1200p", "900p", "600p"];
// the size that suits this screen and connection
function autoSize() {
  const c = navigator.connection;
  if (c && (c.saveData || /2g$/.test(c.effectiveType || ""))) return "600p";
  const px = Math.min(window.innerWidth, 1240) * (window.devicePixelRatio || 1);
  if (px >= 1400 && !(c && c.downlink && c.downlink < 5)) return "1200p";
  return px >= 900 ? "900p" : "600p";
}

export default function Showreel({ label, startDelay = 0, className = "" }) {
  const ref = useRef(null);
  const reduce = prefersReducedMotion();
  const [quality, setQuality] = useState("auto");
  const [muted, setMuted] = useState(true);
  const [paused, setPaused] = useState(true);
  const [held, setHeld] = useState(reduce); // paused by the visitor (or waiting for them, with reduced motion)
  const [menu, setMenu] = useState(false);
  const heldRef = useRef(held);
  const heardRef = useRef(false); // sound has been on at least once
  const syncRef = useRef(() => {});
  const size = quality === "auto" ? autoSize() : quality;

  // the file for the chosen size; switching keeps the place and whether it was playing
  useEffect(() => {
    const v = ref.current;
    const url = `/media/showreel-${size}.mp4`;
    if (!v || v.getAttribute("src") === url) return;
    const t = v.currentTime, playing = !v.paused;
    v.setAttribute("src", url);
    if (t > 0) v.addEventListener("loadedmetadata", () => { v.currentTime = t; if (playing) v.play().catch(() => {}); }, { once: true });
  }, [size]);

  // play while it can be seen; the first start tries sound
  useEffect(() => {
    const v = ref.current;
    if (!v) return undefined;
    const onState = () => { setPaused(v.paused); setMuted(v.muted); if (!v.muted) heardRef.current = true; };
    ["play", "pause", "volumechange"].forEach((e) => v.addEventListener(e, onState));
    let visible = false, ready = startDelay <= 0, tried = false;
    const front = () => !document.hidden && document.hasFocus();
    const sync = () => {
      if (!(visible && ready && front() && !heldRef.current)) { if (!v.paused) v.pause(); return; }
      if (!v.paused) return;
      if (!tried) {
        tried = true;
        v.muted = false;
        v.play().catch(() => { v.muted = true; v.play().catch(() => {}); });
      } else v.play().catch(() => {});
    };
    syncRef.current = sync;
    const io = new IntersectionObserver(([e]) => { visible = e.isIntersecting; sync(); }, { threshold: 0 });
    io.observe(v);
    const t = ready ? 0 : setTimeout(() => { ready = true; sync(); }, startDelay);
    document.addEventListener("visibilitychange", sync);
    window.addEventListener("blur", sync);
    window.addEventListener("focus", sync);
    return () => {
      io.disconnect(); clearTimeout(t);
      document.removeEventListener("visibilitychange", sync);
      window.removeEventListener("blur", sync);
      window.removeEventListener("focus", sync);
      ["play", "pause", "volumechange"].forEach((e) => v.removeEventListener(e, onState));
    };
  }, [startDelay]);

  const hold = (on) => { heldRef.current = on; setHeld(on); };
  const toggle = () => {
    const v = ref.current;
    if (!v.paused) { hold(true); v.pause(); return; }
    if (reduce && !heardRef.current) v.muted = false; // with reduced motion nothing starts on its own: the visitor's play has sound
    hold(false);
    v.play().catch(() => {});
  };
  const restart = () => {
    const v = ref.current;
    v.currentTime = 0;
    hold(false);
    v.play().catch(() => {});
  };
  const toggleSound = () => {
    const v = ref.current;
    if (!v.muted) { v.muted = true; return; }
    v.muted = false;
    restart(); // from the start, to hear it all
  };
  const fullscreen = async () => {
    const v = ref.current;
    hold(false);
    v.play().catch(() => {});
    try {
      if (v.requestFullscreen) await v.requestFullscreen();
      else if (v.webkitEnterFullscreen) v.webkitEnterFullscreen(); // iPhone: the system player, which turns with the phone
      await screen.orientation.lock("landscape"); // Android, in full screen
    } catch (_) { /* not allowed here: full screen without turning */ }
  };
  useEffect(() => {
    if (!menu) return undefined;
    const close = (e) => { if (e.type === "keydown" ? e.key === "Escape" : !e.target.closest(".reel-q")) setMenu(false); };
    document.addEventListener("pointerdown", close);
    document.addEventListener("keydown", close);
    return () => { document.removeEventListener("pointerdown", close); document.removeEventListener("keydown", close); };
  }, [menu]);

  return (
    <div className={`reel-wrap ${className}`}>
      <AppWindow>
        <div className="reel">
          <video
            ref={ref}
            className="clip"
            loop
            muted
            playsInline
            preload="metadata"
            poster="/media/showreel-poster.webp"
            aria-label={label}
            width="1280"
            height="800"
            onClick={toggle}
          />
          {paused && held && (
            <button type="button" className="reel-big" onClick={toggle} aria-label="Play the tour"><Icon name="play" /></button>
          )}
        </div>
      </AppWindow>
      <div className="reel-bar">
        <button type="button" className="reel-btn" onClick={toggle} aria-label={paused ? "Play" : "Pause"}>
          <Icon name={paused ? "play" : "pause"} />
        </button>
        <button type="button" className="reel-btn" onClick={restart} aria-label="Play from the start">
          <Icon name="restart" />
        </button>
        <button type="button" className={`reel-sound${muted ? " off" : ""}`} onClick={toggleSound} aria-pressed={!muted}
          aria-label={muted ? "Turn the sound on" : "Mute"}>
          <Icon name={muted ? "volumeOff" : "volume"} />
          {muted && <span>Tap for sound</span>}
        </button>
        <div className="reel-q">
          <button type="button" className="mono" onClick={() => setMenu(!menu)} aria-haspopup="true" aria-expanded={menu}
            aria-label={`Video quality: ${quality === "auto" ? `automatic (${size})` : size}`}>
            {quality === "auto" && <span className="reel-auto">Auto · </span>}{size}
          </button>
          {menu && (
            <ul>
              {["auto", ...SIZES].map((q) => (
                <li key={q}>
                  <button type="button" aria-pressed={quality === q} onClick={() => { setQuality(q); setMenu(false); syncRef.current(); }}>
                    {q === "auto" ? "Auto" : q}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
        <button type="button" className="reel-btn" onClick={fullscreen} aria-label="Full screen">
          <Icon name="fullscreen" />
        </button>
      </div>
    </div>
  );
}

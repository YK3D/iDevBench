import { useEffect, useRef, useState } from "react";
import SplitText from "../components/reactbits/SplitText.jsx";
import AppWindow from "../components/AppWindow.jsx";
import Clip from "../components/Clip.jsx";
import Icon from "../components/Icon.jsx";
import { go } from "../components/Header.jsx";
import { gsap, prefersReducedMotion } from "../lib/motion.js";
import { formatSize, useReleases } from "../lib/releases.js";

// The tour plays silently; these play its soundtracks alongside it (public/media/showreel-*.m4a).
const SOUNDS = [["", "Off"], ["effects", "Effects"], ["voice", "Voice"], ["told", "Voice + description"]];

// One soundtrack, kept in step with the silent video: it follows play, pause and the loop back to
// the start, and the tour starts again from the top when a soundtrack is picked.
function useSoundtrack(root, sound) {
  const audio = useRef(null);
  useEffect(() => {
    const v = root.current && root.current.querySelector(".hero-window video");
    if (!v || !sound) return undefined;
    const a = audio.current || (audio.current = new Audio());
    a.src = `/media/showreel-${sound}.m4a`;
    const sync = () => { if (Math.abs(a.currentTime - v.currentTime) > 0.25) a.currentTime = v.currentTime; };
    const play = () => { sync(); a.play().catch(() => {}); };
    const pause = () => a.pause();
    v.currentTime = 0;
    a.currentTime = 0;
    v.play().catch(() => {});
    if (!v.paused) play();
    v.addEventListener("play", play);
    v.addEventListener("pause", pause);
    v.addEventListener("timeupdate", sync);
    return () => {
      a.pause();
      v.removeEventListener("play", play);
      v.removeEventListener("pause", pause);
      v.removeEventListener("timeupdate", sync);
    };
  }, [root, sound]);
}

export default function Hero() {
  const releases = useReleases();
  const root = useRef(null);
  const [sound, setSound] = useState("");
  useSoundtrack(root, sound);
  const s = releases.status === "ok" ? releases.standalone : null;

  useEffect(() => {
    if (prefersReducedMotion()) return undefined;
    const ctx = gsap.context(() => {
      gsap.from(".hero-lede, .cta-row, .hero-facts", { y: 14, opacity: 0, duration: 0.55, ease: "power3.out", stagger: 0.05, delay: 0.2 });
      gsap.from(".hero-visual", { y: 48, opacity: 0, duration: 0.8, ease: "power3.out", delay: 0.3 });
      gsap.fromTo(
        ".hero-window",
        { rotateX: 16, scale: 0.93, transformOrigin: "50% 0%" },
        { rotateX: 0, scale: 1, ease: "none", scrollTrigger: { trigger: ".hero-visual", start: "top 85%", end: "top 20%", scrub: 0.6 } }
      );
      gsap.to(".hero-contours", { yPercent: 18, ease: "none", scrollTrigger: { trigger: root.current, start: "top top", end: "bottom top", scrub: true } });
    }, root);
    return () => ctx.revert();
  }, []);

  return (
    <section className="hero" id="top" ref={root}>
      <div className="hero-contours" aria-hidden="true" />
      <div className="container">
        <p className="kicker"><span className="idx">Windows → iPhone</span> over a USB cable</p>
        <SplitText
          tag="h1"
          className="hero-title"
          text="Put your iPhone anywhere. Then hand it to an AI."
          splitType="words"
          effect="rise"
          mask
          delay={32}
          duration={0.7}
          trigger="load"
          textAlign="left"
        />
        <div className="hero-sub">
          <p className="hero-lede">
            Set the GPS location of an iPhone or iPad from your Windows PC: jump anywhere, follow real roads at
            realistic speeds, replay GPX files or walk around live. Mirror and control its screen, and let AI agents
            like Claude use it for you.
          </p>
          <div className="hero-actions">
            <div className="cta-row">
              <a className="btn btn-primary" href="#install" onClick={go("install")}>
                <Icon name="windows" /> Download for Windows
                {s && <span className="sub">v{s.version} · {formatSize(s.size)}</span>}
              </a>
              <a className="btn btn-ghost" href="#simulator" onClick={go("simulator")}>
                Try it here <Icon name="arrowRight" />
              </a>
            </div>
            <ul className="hero-facts mono">
              <li>Free · open source</li>
              <li>No jailbreak</li>
              <li>No account, no telemetry</li>
              <li>Windows 10 &amp; 11</li>
            </ul>
          </div>
        </div>
        <div className="hero-visual">
          <AppWindow className="hero-window">
            <Clip
              name="showreel"
              startDelay={900}
              preload="metadata"
              label="A tour of the app, with subtitles: a search for the Eiffel Tower and a jump there; a car route planned across London and played at real speeds; driving with the joystick; the iPhone's screen mirrored and tapped from the PC; Claude, connected to the app, driving the iPhone to Heathrow, checking it in Find My and sorting the home screen into folders (the phone screen is a stand-in drawn for the recording); map styles and colour themes"
            />
          </AppWindow>
          <div className="sound-pick mono" role="group" aria-label="Sound for the tour">
            <span>Sound</span>
            {SOUNDS.map(([id, label]) => (
              <button key={label} type="button" aria-pressed={sound === id} onClick={() => setSound(id)}>{label}</button>
            ))}
          </div>
        </div>
      </div>
    </section>
  );
}

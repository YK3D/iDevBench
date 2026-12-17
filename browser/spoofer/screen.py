"""Screen mirroring: the iPhone's screen and sound in the app, and mouse/keyboard control.

Same behaviour, messages and WebSocket format as the standalone app (standalone/src/screen).
iOS 27+ streams its display through ``com.apple.coredevice.displayservice`` as HEVC over RTP
and its sound as AAC-ELD; touches, buttons and keys go back through the CoreDevice HID
services, which only accept input while a stream runs. pymobiledevice3 provides the services.

WebSocket messages to clients (``/api/screen/ws``):

* ``[1][width u16][height u16][codec length u8][codec][hvcC]``: decoder setup;
* ``[2][key u8][timestamp µs u64][frame as 4-byte length-prefixed NAL units]``;
* ``[3][timestamp µs u64][PCM s16le, 48 kHz, stereo]``;
* text: the status JSON whenever it changes.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import random
import struct
import sys
import time
import uuid
from contextlib import AsyncExitStack
from typing import Any, Optional

log = logging.getLogger(__name__)

# name -> (HID usage page, usage, hold in seconds). Siri needs a long press.
BUTTONS = {
    "home": (0x0C, 0x40, 0.05),
    # shortcut: lock uses the side button's usage with a longer press; unconfirmed on a real iPhone, change the usage if it still does nothing.
    "lock": (0x0C, 0x30, 0.25),
    "volume-up": (0x0C, 0xE9, 0.05),
    "volume-down": (0x0C, 0xEA, 0.05),
    "mute": (0x0C, 0xE2, 0.05),
    "siri": (0x0C, 0xCF, 1.0),
}


# System gestures: start and end (fractions of the upright screen), drag time and hold in seconds.
GESTURES = {
    "home": ((0.5, 0.995), (0.5, 0.55), 0.2, 0),
    "app_switcher": ((0.5, 0.995), (0.5, 0.62), 0.26, 0.45),
    "control_centre": ((0.92, 0.004), (0.92, 0.45), 0.26, 0),
    "notification_centre": ((0.3, 0.004), (0.3, 0.6), 0.26, 0),
    "back": ((0.004, 0.5), (0.65, 0.5), 0.26, 0),
}
COMMAND = 0xE3


class ScreenError(Exception):
    """Shown to the user as is (HTTP 409)."""


def _coord(v: dict, k: str) -> int:
    f = v.get(k)
    if isinstance(f, bool) or not isinstance(f, (int, float)):
        raise ValueError(f"'{k}' must be a number from 0 to 1")
    if not 0 <= f <= 1:
        raise ValueError(f"'{k}' must be from 0 to 1 (a fraction of the screen)")
    return round(f * 65535)


def parse_input(v: Any) -> tuple:
    """Parse one input message (coordinates are fractions of the screen, top left 0,0).

    ``{"t":"touch","phase":"down|move|up","x":..,"y":..}`` (plus ``"x2","y2"`` for a second finger),
    ``{"t":"tap","x":..,"y":..}``, ``{"t":"swipe","x1":..,"y1":..,"x2":..,"y2":..,"ms":300}``,
    ``{"t":"long_press","x":..,"y":..,"ms":800}``, ``{"t":"gesture","name":"app_switcher"}``, ``{"t":"button","name":"home"}``,
    ``{"t":"key","usage":40,"down":true}`` (no ``down``: press and release; ``"command":true`` holds ⌘),
    ``{"t":"text","text":"hi"}``, ``{"t":"keyframe"}``, ``{"t":"refresh"}``.
    Raises ValueError with a message for the user.
    """
    if not isinstance(v, dict):
        raise ValueError(_KINDS)
    t = v.get("t")
    if t == "touch":
        if v.get("phase") not in ("down", "move", "up"):
            raise ValueError("'phase' must be down, move or up")
        second = (_coord(v, "x2"), _coord(v, "y2")) if "x2" in v or "y2" in v else None
        return ("touch", v["phase"], _coord(v, "x"), _coord(v, "y"), second)
    if t == "tap":
        return ("tap", _coord(v, "x"), _coord(v, "y"))
    if t == "swipe":
        ms = v.get("ms", 300)
        ms = min(max(int(ms), 50), 5000) if isinstance(ms, int) and not isinstance(ms, bool) else 300
        return ("swipe", _coord(v, "x1"), _coord(v, "y1"), _coord(v, "x2"), _coord(v, "y2"), ms)
    if t == "long_press":
        ms = v.get("ms", 800)
        ms = min(max(int(ms), 100), 5000) if isinstance(ms, int) and not isinstance(ms, bool) else 800
        return ("long_press", _coord(v, "x"), _coord(v, "y"), ms)
    if t == "gesture":
        if v.get("name") not in GESTURES:
            raise ValueError(f"Unknown gesture '{v.get('name', '')}'. Use one of: home, app_switcher, control_centre, notification_centre, back")
        if v["name"] == "home":
            # Inside apps the phone ignored the swipe up from the bottom edge (a test on iOS 27);
            # the home button goes home from any app.
            return ("button", "home")
        return ("gesture", v["name"])
    if t == "button":
        name = v.get("name", "")
        if name not in BUTTONS:
            raise ValueError(f"Unknown button '{name}'. Use one of: home, lock, volume-up, volume-down, mute, siri")
        return ("button", name)
    if t == "key":
        usage = v.get("usage")
        if isinstance(usage, bool) or not isinstance(usage, int) or not 4 <= usage <= 0xE7:
            raise ValueError("'usage' must be a HID keyboard usage (4–231)")
        if "down" in v and not isinstance(v["down"], bool):
            raise ValueError("'down' must be true or false")
        return ("key", usage, v.get("down"), v.get("command") is True)
    if t == "text":
        text = v.get("text")
        if not isinstance(text, str):
            raise ValueError("'text' must be a string")
        if len(text) > 2000:
            raise ValueError("Type at most 2000 characters at a time")
        return ("text", text)
    if t in ("keyframe", "refresh"):
        return (t,)
    raise ValueError(_KINDS)


_KINDS = "'t' must be touch, tap, swipe, long_press, gesture, button, key, text, keyframe or refresh"


def is_move(i: tuple) -> bool:
    """A finger moving: when moves pile up, only the newest needs sending."""
    return i[0] == "touch" and i[1] == "move"


def upright_to_native(u: float, v: float, rotation: int) -> tuple[int, int]:
    """A point on the upright picture (fractions) -> the phone's native touch coordinates."""
    x, y = {90: (v, 1 - u), 180: (1 - u, 1 - v), 270: (1 - v, u)}.get(rotation, (u, v))
    return round(min(max(x, 0), 1) * 65535), round(min(max(y, 0), 1) * 65535)


_SHIFTED_DIGITS = "!@#$%^&*()"
_PUNCT = {"-": "_", "=": "+", "[": "{", "]": "}", "\\": "|", ";": ":", "'": '"', "`": "~", ",": "<", ".": ">", "/": "?"}
_PUNCT_USAGE = dict(zip(_PUNCT, (0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38)))


def char_usage(c: str) -> Optional[tuple[int, bool]]:
    """HID keyboard usage and whether Shift is needed, for one character (US layout)."""
    if "a" <= c <= "z":
        return 0x04 + ord(c) - ord("a"), False
    if "A" <= c <= "Z":
        return 0x04 + ord(c) - ord("A"), True
    if "1" <= c <= "9":
        return 0x1E + ord(c) - ord("1"), False
    fixed = {"0": (0x27, False), "\n": (0x28, False), "\t": (0x2B, False), " ": (0x2C, False)}
    if c in fixed:
        return fixed[c]
    if c and c in _SHIFTED_DIGITS:
        return 0x1E + _SHIFTED_DIGITS.index(c), True
    for plain, shifted in _PUNCT.items():
        if c in (plain, shifted):
            return _PUNCT_USAGE[plain], c == shifted
    return None


# ---------------------------------------------------------------- HEVC
NAL_VPS, NAL_SPS, NAL_PPS, NAL_AUD, NAL_AP, NAL_FU = 32, 33, 34, 35, 48, 49
# Apple's display service ends every coded slice with this footer; it is not HEVC data.
APPLE_SLICE_FOOTER = bytes.fromhex("04f00ac0000003000004ec0ab003")


def nal_type(nal: bytes) -> int:
    return (nal[0] >> 1) & 0x3F if nal else 0xFF


def _strip_footer(nal: bytes) -> bytes:
    if nal_type(nal) <= 31 and nal.endswith(APPLE_SLICE_FOOTER):
        return nal[: -len(APPLE_SLICE_FOOTER)]
    return nal


class Depacketizer:
    """RTP/HEVC (RFC 7798) to whole frames: ``push`` returns ``[(rtp_ts, key, [nal, ...])]``."""

    def __init__(self) -> None:
        self.expect_seq: Optional[int] = None
        self.fu: Optional[bytearray] = None
        self.cur: list[bytes] = []
        self.cur_ts: Optional[int] = None
        self.cur_key = False
        self.waiting_for_key = True  # after a loss, frames are held back until a keyframe
        self.vps = self.sps = self.pps = None
        self.config_changed = False
        self.lost_packets = 0

    def push(self, seq: int, ts: int, marker: bool, payload: bytes) -> list:
        done: list = []
        if self.expect_seq is not None:
            gap = (seq - self.expect_seq) & 0xFFFF
            if gap >= 0x8000:
                return done  # a late duplicate
            if gap:
                self.lost_packets += gap
                self.fu, self.cur, self.cur_key, self.cur_ts = None, [], False, None
                self.waiting_for_key = True
        self.expect_seq = (seq + 1) & 0xFFFF
        if self.cur_ts is not None and self.cur_ts != ts:
            self._finish(done)
        self.cur_ts = ts
        if len(payload) < 2:
            return done
        t = nal_type(payload)
        if t == NAL_AP:
            i = 2
            while i + 2 <= len(payload):
                n = int.from_bytes(payload[i : i + 2], "big")
                i += 2
                if n == 0 or i + n > len(payload):
                    break
                self._add(payload[i : i + n])
                i += n
        elif t == NAL_FU:
            if len(payload) < 3:
                return done
            h = payload[2]
            if h & 0x80:
                self.fu = bytearray([(payload[0] & 0x81) | ((h & 0x3F) << 1), payload[1]]) + payload[3:]
            elif self.fu is not None:
                self.fu += payload[3:]
            if h & 0x40 and self.fu is not None:
                self._add(_strip_footer(bytes(self.fu)))
                self.fu = None
        else:
            self._add(_strip_footer(bytes(payload)))
        if marker:
            self._finish(done)
        return done

    def _add(self, nal: bytes) -> None:
        t = nal_type(nal)
        names = {NAL_VPS: "vps", NAL_SPS: "sps", NAL_PPS: "pps"}
        if t in names:
            if getattr(self, names[t]) != nal:
                setattr(self, names[t], nal)
                self.config_changed = True
            return
        if t == NAL_AUD:
            return
        if 16 <= t <= 21:
            self.cur_key = True
        self.cur.append(nal)

    def _finish(self, done: list) -> None:
        nals, key, ts = self.cur, self.cur_key, self.cur_ts or 0
        self.cur, self.cur_key, self.cur_ts, self.fu = [], False, None, None
        if not nals:
            return
        if self.waiting_for_key:
            if not key or None in (self.vps, self.sps, self.pps):
                return
            self.waiting_for_key = False
        done.append((ts, key, nals))

    def decoder_config(self) -> Optional[dict]:
        if None in (self.vps, self.sps, self.pps):
            return None
        info = parse_sps(self.sps)
        if info is None:
            return None
        return {"codec": codec_string(info), "hvcc": hvcc(info, self.vps, self.sps, self.pps), "width": info["width"], "height": info["height"]}


def rbsp(nal: bytes) -> bytes:
    """Remove emulation-prevention bytes (00 00 03 -> 00 00) after the 2-byte NAL header."""
    out, zeros = bytearray(), 0
    for b in nal[2:]:
        if zeros >= 2 and b == 3:
            zeros = 0
            continue
        zeros = zeros + 1 if b == 0 else 0
        out.append(b)
    return bytes(out)


class _Bits:
    def __init__(self, d: bytes) -> None:
        self.d, self.pos = d, 0

    def bits(self, n: int) -> int:
        v = 0
        for _ in range(n):
            byte = self.d[self.pos // 8]  # IndexError on a short SPS: caught by parse_sps
            v = (v << 1) | ((byte >> (7 - self.pos % 8)) & 1)
            self.pos += 1
        return v

    def ue(self) -> int:
        zeros = 0
        while self.bits(1) == 0:
            zeros += 1
            if zeros > 31:
                raise ValueError("bad exp-Golomb code")
        return (1 << zeros) - 1 + self.bits(zeros)


def parse_sps(sps: bytes) -> Optional[dict]:
    """What the SPS says: the 12-byte general profile_tier_level, size, chroma and bit depths."""
    if nal_type(sps) != NAL_SPS:
        return None
    d = rbsp(sps)
    b = _Bits(d)
    try:
        b.bits(4)
        sub = b.bits(3)
        nested = b.bits(1)
        ptl = d[b.pos // 8 : b.pos // 8 + 12]
        if len(ptl) != 12:
            return None
        b.pos += 96
        flags = [(b.bits(1), b.bits(1)) for _ in range(sub)]
        if sub > 0:
            for _ in range(sub, 8):
                b.bits(2)
        for profile, level in flags:
            b.pos += 88 * profile + 8 * level
        b.ue()
        chroma = b.ue()
        if chroma == 3:
            b.bits(1)
        width, height = b.ue(), b.ue()
        if b.bits(1):
            left, right, top, bottom = b.ue(), b.ue(), b.ue(), b.ue()
            sx, sy = {1: (2, 2), 2: (2, 1)}.get(chroma, (1, 1))
            width, height = max(0, width - sx * (left + right)), max(0, height - sy * (top + bottom))
        depth_luma, depth_chroma = b.ue() + 8, b.ue() + 8
    except (IndexError, ValueError):
        return None
    return {"ptl": bytes(ptl), "max_sub_layers": sub + 1, "nested": bool(nested), "chroma": chroma,
            "depth_luma": depth_luma, "depth_chroma": depth_chroma, "width": width, "height": height}


def codec_string(info: dict) -> str:
    """WebCodecs / RFC 6381 codec string (ISO/IEC 14496-15 Annex E), e.g. ``hev1.1.6.L180.90``."""
    p = info["ptl"]
    compat = int("{:032b}".format(int.from_bytes(p[1:5], "big"))[::-1], 2)
    s = f"hev1.{['', 'A', 'B', 'C'][p[0] >> 6]}{p[0] & 0x1F}.{compat:X}.{'H' if p[0] & 0x20 else 'L'}{p[11]}"
    constraints = p[5:11].rstrip(b"\0")
    return s + "".join(f".{c:X}" for c in constraints)


def hvcc(info: dict, vps: bytes, sps: bytes, pps: bytes) -> bytes:
    """HEVCDecoderConfigurationRecord (``hvcC``), the WebCodecs ``description`` for HEVC."""
    r = bytearray([1]) + info["ptl"]
    r += bytes([0xF0, 0x00, 0xFC, 0xFC | (info["chroma"] & 3), 0xF8 | ((info["depth_luma"] - 8) & 7),
                0xF8 | ((info["depth_chroma"] - 8) & 7), 0, 0])
    r.append(((info["max_sub_layers"] & 7) << 3) | (int(info["nested"]) << 2) | 3)
    r.append(3)
    for t, nal in ((NAL_VPS, vps), (NAL_SPS, sps), (NAL_PPS, pps)):
        r += bytes([0x80 | t]) + (1).to_bytes(2, "big") + len(nal).to_bytes(2, "big") + nal
    return bytes(r)


def config_message(c: dict) -> bytes:
    codec = c["codec"].encode()
    return bytes([1]) + struct.pack(">HHB", min(c["width"], 65535), min(c["height"], 65535), len(codec)) + codec + c["hvcc"]


def frame_message(key: bool, nals: list, ts_us: int) -> bytes:
    return bytes([2, int(key)]) + struct.pack(">Q", ts_us) + b"".join(len(n).to_bytes(4, "big") + n for n in nals)


def audio_message(pcm: bytes, ts_us: int) -> bytes:
    return bytes([3]) + struct.pack(">Q", ts_us) + pcm


# ---------------------------------------------------------------- RTCP (RFC 3550 / 4585)
def _rr_sdes(ours: int, phone: int, highest_seq: int) -> bytes:
    """Receiver report plus an empty CNAME, as Xcode sends them; keeps a stream alive."""
    rr = struct.pack(">BBHII4xIIII", 0x81, 201, 7, ours, phone, highest_seq, 0, 0, 0)
    return rr + struct.pack(">BBHIBBBB", 0x81, 202, 2, ours, 1, 0, 0, 0)


def _keyframe_request(ours: int, phone: int, highest_seq: int, fir_seq: int) -> bytes:
    pli = struct.pack(">BBHII", 0x81, 206, 2, ours, phone)
    fir = struct.pack(">BBHIIIB3x", 0x84, 206, 4, ours, 0, phone, fir_seq & 0xFF)
    return _rr_sdes(ours, phone, highest_seq) + pli + fir


def _frame_ack(ours: int, rtp_ts: int) -> bytes:
    return struct.pack(">BBHIII", 0x80, 204, 3, ours, 5, rtp_ts)


def _rtp(data: bytes) -> Optional[tuple[int, int, bool, bytes]]:
    """(seq, timestamp, marker, payload) of an RTP packet, or None for RTCP or junk."""
    if len(data) < 12 or data[0] >> 6 != 2 or 200 <= data[1] <= 206:
        return None
    off = 12 + 4 * (data[0] & 0x0F)
    if data[0] & 0x10:
        if off + 4 > len(data):
            return None
        off += 4 + 4 * int.from_bytes(data[off + 2 : off + 4], "big")
    end = len(data) - (data[-1] if data[0] & 0x20 else 0)
    if off > end:
        return None
    seq, ts = struct.unpack(">HI", data[2:8])
    return seq, ts, bool(data[1] & 0x80), data[off:end]


class _SeqCounter:
    """Extended highest RTP sequence number; a late packet from before a wrap is ignored."""

    def __init__(self) -> None:
        self.value: Optional[int] = None

    def add(self, seq: int) -> None:
        if self.value is None:
            self.value = seq
            return
        d = (seq - self.value) & 0xFFFF
        if 0 < d < 0x8000:
            self.value = (self.value + d) & 0xFFFFFFFF


def _stream_config(answer: Any) -> tuple[int, int, int]:
    """(phone RTP port, our SSRC, phone SSRC); the answer names them from the phone's side."""
    try:
        cfg = answer["connection"]["streamConfig"]
    except (KeyError, TypeError):
        return 0, 0, 0
    return int(cfg.get("SourcePort", 0)), int(cfg.get("RemoteSSRC", 0)), int(cfg.get("LocalSSRC", 0))


def _status(**kw) -> dict:
    s = {"state": "off", "error": None, "simulated": False, "width": None, "height": None,
         "stream_width": None, "stream_height": None, "audio": False, "note": None,
         "rotation": 0, "device_name": None, "ios": None}
    s.update(kw)
    return s


class _Client:
    def __init__(self) -> None:
        self.queue: asyncio.Queue = asyncio.Queue(maxsize=512)
        self.need_key = True


class Screen:
    def __init__(self) -> None:
        self.status = _status()
        self.session = 0
        self.config: Optional[bytes] = None
        self.clients: set[_Client] = set()
        self.sim_inputs: list[tuple] = []
        self.perf: dict = empty_perf()
        self._live: Optional["_Live"] = None
        self._task: Optional[asyncio.Task] = None

    # ---- clients
    def subscribe(self) -> _Client:
        c = _Client()
        self.clients.add(c)
        return c

    def unsubscribe(self, c: _Client) -> None:
        self.clients.discard(c)

    def _broadcast(self, msg: Any) -> None:
        for c in list(self.clients):
            if isinstance(msg, (bytes, bytearray)) and msg[0] == 2:
                if c.need_key and not msg[1]:
                    continue
                c.need_key = False
            try:
                c.queue.put_nowait(msg)
            except asyncio.QueueFull:  # a slow viewer: start it again from the next keyframe
                while not c.queue.empty():
                    c.queue.get_nowait()
                c.need_key = True
                if self._live:
                    self._live.want_key = True

    def _set(self, session: int, **kw) -> None:
        if session != self.session:
            return
        self.status.update(kw)
        self._broadcast(json.dumps({"type": "status", "status": self.status}))

    def _ended(self, session: int, error: Optional[str]) -> None:
        if session != self.session:
            return
        self._live, self.config = None, None
        self.status = _status(state="error" if error else "off", error=error)
        self._broadcast(json.dumps({"type": "status", "status": self.status}))

    # ---- control
    async def start(self, simulated: bool, udid: Optional[str], audio: bool) -> dict:
        await self._cancel()
        self.session += 1
        session = self.session
        self.config, self.sim_inputs, self.perf = None, [], empty_perf()
        self.status = _status(state="starting", simulated=simulated)
        self._set(session)
        if simulated:
            self._live = None
            self._set(session, state="on", width=1170, height=2532, stream_width=1170, stream_height=2532,
                      device_name="Simulated iPhone", ios="27.0",
                      note="Simulator: there is no real screen; input is accepted and ignored.")
            return dict(self.status)
        ready: asyncio.Future = asyncio.get_running_loop().create_future()
        self._task = asyncio.create_task(self._run(session, udid, audio, ready))
        try:
            await asyncio.wait_for(asyncio.shield(ready), 60)
        except asyncio.TimeoutError:
            await self.stop()
            raise ScreenError("Timed out starting screen mirroring. Unlock the iPhone and try again.") from None
        return dict(self.status)

    async def _cancel(self) -> None:
        task, self._task = self._task, None
        if task and not task.done():
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError, Exception):
                await task

    async def stop(self) -> dict:
        session = self.session
        await self._cancel()
        self._ended(session, None)
        return dict(self.status)

    def _require(self) -> Optional["_Live"]:
        if self.status["state"] == "reconnecting":
            raise ScreenError(RECONNECTING)
        if self.status["state"] != "on":
            raise ScreenError("Screen mirroring is not running. Start it first.")
        return self._live

    async def input(self, i: tuple) -> None:
        live = self._require()
        if self.status["simulated"]:
            if len(self.sim_inputs) < 1000:
                self.sim_inputs.append(i)
            return
        if live is None:
            raise ScreenError("Reconnecting to the iPhone's screen. Try again in a moment.")
        await live.apply(i)

    def get_perf(self) -> dict:
        """The phone's latest performance figures; the first call starts measuring them."""
        live = self._require()
        if live is not None:
            live.start_perf()
        return dict(self.perf)

    async def screenshot(self) -> bytes:
        live = self._require()
        if self.status["simulated"]:
            raise ScreenError("The simulator has no screen to capture.")
        if live is None:
            raise ScreenError("Reconnecting to the iPhone's screen. Try again in a moment.")
        return await live.screenshot()

    async def _run(self, session: int, udid: Optional[str], audio: bool, ready: asyncio.Future) -> None:
        error = None
        restarts, last_restart = 0, 0.0
        lost: Optional[list] = None  # [since, tries] once the stream had run and then lost the iPhone
        try:
            while True:
                try:
                    async with AsyncExitStack() as stack:
                        live = _Live(self, session)
                        await live.open(stack, udid, audio)
                        self._live = live
                        if lost is not None:
                            log.info("Mirroring reconnected after %d s.", time.monotonic() - lost[0])
                            lost = None
                        if not ready.done():
                            ready.set_result(None)
                        await live.loop()
                except _Restart as r:
                    self._live, self.perf = None, empty_perf()
                    if r.auto:
                        restarts = restarts + 1 if time.monotonic() - last_restart < 60 else 1
                        last_restart = time.monotonic()
                        if restarts > MAX_RESTARTS:
                            raise ScreenError("The iPhone stopped sending its screen. Unlock it, then start mirroring again.") from None
                    self._set(session, note="Reconnecting to the iPhone's screen…")
                except asyncio.CancelledError:
                    raise
                except Exception as e:  # noqa: BLE001 - it ran and then lost the iPhone: keep trying for a while
                    self._live = None
                    if not ready.done():
                        raise  # it never ran: say why at once, as before
                    message = _message(e).rstrip(".")
                    if lost is None:
                        lost = [time.monotonic(), 0]
                        log.info("Mirroring lost the iPhone: %s", message)
                    lost[1] += 1
                    wait = retry_after(lost[1], time.monotonic() - lost[0])
                    if wait is None:
                        raise ScreenError(f"Lost the iPhone and couldn't reconnect within {int(RECONNECT_FOR) // 60} minutes ({message}). "
                                          "Plug it in, unlock it and start mirroring again.") from None
                    self.perf = empty_perf()
                    self._set(session, state="reconnecting", note="Reconnecting… Plug the iPhone back in and unlock it.")
                    await asyncio.sleep(wait)
        except asyncio.CancelledError:
            raise
        except Exception as e:  # noqa: BLE001 - shown to the user
            if not isinstance(e, ScreenError):
                log.exception("screen mirroring failed")
            error = _message(e)
        finally:
            if not ready.done():
                ready.set_exception(ScreenError(error or "Screen mirroring stopped."))
            self._ended(session, error)


# How long the phone gets to start sending a stream. A locked phone can keep the request waiting;
# without a limit, a restart or a try to reconnect could wait for ever.
START_LIMIT = 30.0


async def _within_start_limit(what: str, start) -> Any:
    try:
        return await asyncio.wait_for(start, START_LIMIT)
    except asyncio.TimeoutError:
        raise ScreenError(f"The iPhone didn't start sending its {what} within {int(START_LIMIT)} s. Unlock it and try again.") from None


def _message(e: BaseException) -> str:
    if isinstance(e, ScreenError):
        return str(e)
    from .device.pmd3 import _friendly

    return _friendly(e)


RECONNECT_FOR = 120.0  # seconds a session that ran keeps trying to get the iPhone back
RECONNECTING = "The iPhone's screen is reconnecting, so nothing was sent. Try again in a moment."


def retry_after(attempt: int, lost_for: float) -> Optional[float]:
    """After the iPhone went away (``lost_for`` seconds ago): seconds to wait before try number
    ``attempt`` (from 1), or None to give up. 2, 4, 8, then every 15 s, for RECONNECT_FOR."""
    if lost_for >= RECONNECT_FOR:
        return None
    return float(min(2 ** min(max(attempt, 1), 4), 15))


MEDIA_IN_USE_CODE = 9022
# Unanswered keyframe requests (while the picture is broken) before the stream is restarted;
# iOS 27's encoder sometimes stops answering them, and a fresh stream always opens with one.
MAX_KEY_REQUESTS = 3
SILENCE = 6.0  # seconds without any datagram (the phone's RTCP reports come every second)
MAX_RESTARTS = 3  # automatic restarts in a row (less than a minute apart) before giving up


class _Restart(Exception):
    """Start the stream again: ``auto`` when it froze, False when the user asked (Refresh)."""

    def __init__(self, auto: bool) -> None:
        super().__init__("restart")
        self.auto = auto


def empty_perf() -> dict:
    """The phone's performance figures, all None until measured: ``cpu`` (% of all cores), ``cores``,
    ``memory_used``/``memory_total`` (bytes), ``gpu`` (%), ``fps`` (the phone's own frame rate),
    ``battery_temp`` (°C), ``battery`` (%), ``charging``."""
    return dict.fromkeys(("cpu", "cores", "memory_used", "memory_total", "gpu", "fps", "battery_temp", "battery", "charging"))


def memory(sys_values: dict) -> tuple[Optional[float], Optional[float]]:
    """Memory in use and in total (bytes) from sysmontap's system figures (page counts, 16 KB pages)."""
    page = 16384

    def get(k):
        v = sys_values.get(k)
        return float(v) if isinstance(v, (int, float)) and not isinstance(v, bool) else None

    active, wired = get("vmActiveCount"), get("vmWireCount")
    used = (active + wired + (get("vmCompressorPageCount") or 0)) * page if active is not None and wired is not None else None
    total = get("physMemSize")
    if total is None:
        found = [x for x in (get(k) for k in ("vmFreeCount", "vmActiveCount", "vmInactiveCount", "vmWireCount",
                                               "vmCompressorPageCount", "vmSpeculativeCount")) if x is not None]
        total = sum(found) * page if len(found) >= 4 else None
    return used, total


def _chosen_display(info: Any) -> dict:
    """The display a ``getdisplayinfo`` answer is about: the built-in one in use, else the primary one."""
    displays = info.get("displays", []) if isinstance(info, dict) else []
    displays = [d for d in displays if isinstance(d, dict)]
    built_in = [d for d in displays if not d.get("external")]
    return (next((d for d in built_in if d.get("active")), None)
            or next((d for d in built_in if d.get("backlightState", "off") != "off"), None)
            or next((d for d in displays if d.get("primary")), None)
            or (displays[0] if displays else {}))


def display_rotation(info: Any) -> int:
    """Clockwise degrees (0, 90, 180, 270) that turn the streamed picture upright, from a
    ``getdisplayinfo`` answer."""
    return {"rot90": 90, "rot180": 180, "rot270": 270}.get(_chosen_display(info).get("currentOrientation"), 0)


def display_size(info: Any) -> Optional[tuple[int, int]]:
    """The screen's size in pixels from a ``getdisplayinfo`` answer: the display's ``bounds``
    (``[[x, y], [w, h]]``, already in pixels; ``pointScale`` divides them into points)."""
    d = _chosen_display(info)
    num = (int, float)
    bounds = d.get("bounds")
    if not isinstance(bounds, (list, tuple)):
        return None
    if len(bounds) == 2 and isinstance(bounds[1], (list, tuple)) and len(bounds[1]) >= 2:
        w, h = bounds[1][0], bounds[1][1]
    elif len(bounds) == 4:
        w, h = bounds[2], bounds[3]
    else:
        return None
    if not all(isinstance(v, num) and not isinstance(v, bool) for v in (w, h)):
        return None
    w, h = round(w), round(h)
    return (int(w), int(h)) if 1 <= w < 100_000 and 1 <= h < 100_000 else None


class _Live:
    """One mirroring session with a real iPhone."""

    def __init__(self, m: Screen, session: int) -> None:
        self.m, self.session = m, session
        self.want_key = True
        self.refresh = False  # a still screen gets a keyframe now and then; doesn't count towards a restart
        self.restart_asked = False
        self.key_requests = 0
        self.depack = Depacketizer()
        self.lock = asyncio.Lock()  # one input at a time on the HID services
        self.perf_tasks: list[asyncio.Task] = []
        self.info = None
        self.hid = self.indigo = None
        self.held: set[int] = set()
        self.kb_id: Optional[int] = None

    async def open(self, stack: AsyncExitStack, udid: Optional[str], audio: bool) -> None:
        from pymobiledevice3.lockdown import create_using_usbmux
        from pymobiledevice3.remote.core_device.display_service import DisplayService
        from pymobiledevice3.remote.core_device.hid_service import IndigoHIDService, UniversalHIDServiceService
        from pymobiledevice3.remote.core_device.screen_stream import open_media_receiver

        from .device.pmd3 import Pmd3Driver, _major

        lockdown = await create_using_usbmux(serial=udid, autopair=True)
        stack.push_async_callback(lockdown.close)
        self.lockdown = lockdown
        stack.push_async_callback(self._stop_perf)
        version = lockdown.product_version
        self.m._set(self.session, device_name=lockdown.all_values.get("DeviceName") or None, ios=version or None)
        if _major(version) < 27:
            raise ScreenError(f"Screen mirroring needs iOS 27 or newer. This iPhone has iOS {version}.")
        driver = Pmd3Driver()
        self.rsd, _how = await driver._open_rsd(stack, udid or lockdown.udid, lockdown.udid)
        mount_note = await driver._try_mount(self.rsd)
        try:
            self.display = await stack.enter_async_context(DisplayService(self.rsd))
        except Exception as e:  # noqa: BLE001
            raise ScreenError(f"The iPhone's screen service is not available ({e}). {mount_note or 'Check that Developer Mode is on.'}") from e
        self.video, receiver_ip = open_media_receiver(self.display, (8 << 20, 4 << 20))
        stack.callback(self.video.close)
        self.audio_rx, _ = open_media_receiver(self.display, (1 << 20,))
        stack.callback(self.audio_rx.close)
        self.sender_ip = self.rsd.service.address[0]
        sid = uuid.uuid4()
        try:
            # The audio stream goes first: it sets up the screen-sharing session the video joins.
            a = await _within_start_limit("sound", self.display.start_audio_stream(receiver_ip, self.audio_rx.port, self.sender_ip, client_session_id=sid))
            # shortcut: display 1 is the built-in screen; foldables with two panels would need the active one.
            v = await _within_start_limit("screen", self.display.start_video_stream(receiver_ip, self.video.port, self.sender_ip, display_id=1,
                                                                                    client_session_id=sid))
        except ScreenError:
            raise
        except Exception as e:
            if getattr(e, "code", None) == MEDIA_IN_USE_CODE:
                raise ScreenError("The iPhone won't share its screen while an app uses the camera or microphone "
                                  "(for example Camera or Voice Memos). Close that app and try again.") from e
            raise
        stack.push_async_callback(self._stop_streams)
        self.a_port, self.a_ours, self.a_phone = _stream_config(a)
        self.v_port, self.v_ours, self.v_phone = _stream_config(v)
        self.v_ours = self.v_ours or random.getrandbits(32)

        await asyncio.sleep(0.3)  # the phone matches HID input to the new stream first
        notes = []
        try:
            self.hid = await stack.enter_async_context(UniversalHIDServiceService(self.rsd))
            self.indigo = await stack.enter_async_context(IndigoHIDService(self.rsd))
        except Exception:  # noqa: BLE001
            log.exception("HID services unavailable")
            self.hid = self.indigo = None
            notes.append("The iPhone did not accept touch input, so it can only be watched.")
        try:  # which way the screen is turned; without it the Rotate button helps
            from pymobiledevice3.remote.core_device.device_info import DeviceInfoService

            self.info = await stack.enter_async_context(DeviceInfoService(self.rsd))
        except Exception:  # noqa: BLE001
            self.info = None
        self.decoder = None
        if audio:
            if sys.platform == "darwin":
                from pymobiledevice3.remote.core_device.aac_eld import AAC_ELD_ASC_48K_STEREO_480, AACELDDecoder

                self.decoder = AACELDDecoder(AAC_ELD_ASC_48K_STEREO_480)
            else:
                notes.append("The browser edition can only play the iPhone's sound on a Mac; the standalone app plays it on Windows.")
        self.m._set(self.session, state="on", audio=self.decoder is not None, note=" ".join(notes) or None)

    async def _stop_streams(self) -> None:
        with contextlib.suppress(Exception):
            await asyncio.wait_for(self.display.stop_media_stream(), 3)

    async def loop(self) -> None:
        self.started = time.monotonic()
        self.v_seq, self.a_seq = _SeqCounter(), _SeqCounter()
        tasks = [asyncio.create_task(c) for c in (self._video(), self._audio(), self._feedback(), self._orientation())]
        try:
            done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            for t in done:
                t.result()
        finally:
            for t in tasks:
                t.cancel()
        raise ScreenError("The connection to the iPhone was lost.")

    def _ts(self) -> int:
        return int((time.monotonic() - self.started) * 1e6)

    async def _video(self) -> None:
        depack = self.depack
        while True:
            data = await self.video.recv(65535)
            self.last_dgram = time.monotonic()
            p = _rtp(data)
            if p is None:
                continue
            self.last_video = time.monotonic()
            seq, ts, marker, payload = p
            self.v_seq.add(seq)
            frames = depack.push(seq, ts, marker, payload)
            for rtp_ts, key, nals in frames:
                if key:
                    self.key_requests = 0
                if depack.config_changed:
                    c = depack.decoder_config()
                    if c:
                        st = self.m.status
                        # The screen's own size, once the phone has told it, stays.
                        from_stream = st.get("width") is None or (st.get("width"), st.get("height")) == (
                            st.get("stream_width"), st.get("stream_height"))
                        size = {"width": c["width"], "height": c["height"]} if from_stream else {}
                        self.m._set(self.session, stream_width=c["width"], stream_height=c["height"], **size)
                        self.m.config = config_message(c)
                        self.m._broadcast(self.m.config)
                    depack.config_changed = False
                self.m._broadcast(frame_message(key, nals, self._ts()))
                await self._rtcp(self.video, self.v_port, _frame_ack(self.v_ours, rtp_ts))

    async def _audio(self) -> None:
        while True:
            p = _rtp(await self.audio_rx.recv(65535))
            if p is None:
                continue
            self.a_seq.add(p[0])
            if self.decoder is not None:
                try:
                    pcm = self.decoder.decode(p[3])
                except Exception:  # noqa: BLE001 - one bad packet
                    continue
                if pcm:
                    self.m._broadcast(audio_message(pcm, self._ts()))

    async def _rtcp(self, transport, port: int, packet: bytes) -> None:
        if port:
            with contextlib.suppress(OSError):
                await transport.sendto(packet, self.sender_ip, port)

    async def _feedback(self) -> None:
        """Receiver reports every second (the phone stops after ~20 s without them) and
        rate-limited keyframe requests."""
        fir_seq, last_report, last_request = 0, 0.0, 0.0
        self.last_video = self.last_dgram = time.monotonic()
        while True:
            await asyncio.sleep(0.1)
            now = time.monotonic()
            if self.restart_asked:
                raise _Restart(False)
            if now - self.last_dgram > SILENCE:
                raise _Restart(True)
            if now - self.last_video > 4:  # a still screen sends nothing: refresh for new viewers
                self.refresh, self.last_video = True, now
            broken = self.want_key or self.depack.waiting_for_key
            if (broken or self.refresh) and now - last_request > 1 and self.v_phone:
                if broken:
                    if self.key_requests >= MAX_KEY_REQUESTS:
                        raise _Restart(True)
                    self.key_requests += 1
                await self._rtcp(self.video, self.v_port, _keyframe_request(self.v_ours, self.v_phone, self.v_seq.value or 0, fir_seq))
                fir_seq, last_request, self.want_key, self.refresh = fir_seq + 1, now, False, False
            if now - last_report >= 1:
                last_report = now
                if self.v_phone:
                    await self._rtcp(self.video, self.v_port, _rr_sdes(self.v_ours, self.v_phone, self.v_seq.value or 0))
                if self.a_phone:
                    await self._rtcp(self.audio_rx, self.a_port, _rr_sdes(self.a_ours, self.a_phone, self.a_seq.value or 0))

    # ---- the phone's performance (started by the first request for it)
    def start_perf(self) -> None:
        if not self.perf_tasks:
            self.perf_tasks = [asyncio.create_task(c) for c in (self._cpu_memory(), self._gpu(), self._battery())]

    async def _stop_perf(self) -> None:
        for t in self.perf_tasks:
            t.cancel()

    def _perf(self, **kw) -> None:
        if self.m.session == self.session:
            self.m.perf.update(kw)

    async def _cpu_memory(self) -> None:
        from pymobiledevice3.services.dvt.instruments.device_info import DeviceInfo
        from pymobiledevice3.services.dvt.instruments.dvt_provider import DvtProvider
        from pymobiledevice3.services.dvt.instruments.sysmontap import Sysmontap

        with contextlib.suppress(Exception):
            async with DvtProvider(self.rsd) as dvt:
                async with DeviceInfo(dvt) as info:
                    cores = (await info.hardware_information()).get("numberOfCpus")
                    attrs = list(await info.sysmon_system_attributes())
                self._perf(cores=cores)
                async with Sysmontap(dvt, [], attrs, interval_ms=1000) as tap:
                    async for row in tap:
                        load = (row.get("SystemCPUUsage") or {}).get("CPU_TotalLoad")
                        cpu = None if load is None else min(max(load / max(cores or 1, 1), 0), 100)  # the load adds up all cores
                        used, total = memory(dict(zip(attrs, row.get("System") or [])))
                        self._perf(cpu=cpu, memory_used=used, memory_total=total)

    async def _gpu(self) -> None:
        from pymobiledevice3.services.dvt.instruments.dvt_provider import DvtProvider
        from pymobiledevice3.services.dvt.instruments.graphics import Graphics

        with contextlib.suppress(Exception):
            async with DvtProvider(self.rsd) as dvt, Graphics(dvt) as graphics:
                async for sample in graphics:
                    if isinstance(sample, dict):
                        self._perf(gpu=sample.get("Device Utilization %"), fps=sample.get("CoreAnimationFramesPerSecond"))

    async def _battery(self) -> None:
        from pymobiledevice3.services.diagnostics import DiagnosticsService

        with contextlib.suppress(Exception):
            async with DiagnosticsService(self.lockdown) as diag:
                while True:
                    info = await diag.get_battery() or {}  # fills in the temperature from the battery pack on newer iOS
                    t = info.get("Temperature")
                    self._perf(battery_temp=None if t is None else t / 100, battery=info.get("CurrentCapacity"),
                               charging=None if info.get("IsCharging") is None else bool(info["IsCharging"]))
                    await asyncio.sleep(5)

    async def _orientation(self) -> None:
        while True:
            await asyncio.sleep(0.5)
            if self.info is None:
                continue
            try:
                info = await asyncio.wait_for(self.info.get_display_info(), 0.8)
            except Exception:  # noqa: BLE001 - not supported by this iPhone: stop asking
                self.info = None
                continue
            r = display_rotation(info)
            if r != self.m.status.get("rotation"):
                self.m._set(self.session, rotation=r)
            size = display_size(info)
            if size and size != (self.m.status.get("width"), self.m.status.get("height")):
                self.m._set(self.session, width=size[0], height=size[1])

    # ---- input
    async def apply(self, i: tuple) -> None:
        if i[0] == "keyframe":
            self.want_key = True
        elif i[0] == "refresh":
            self.restart_asked = True
        else:
            async with self.lock:
                await self._apply(i)

    async def _apply(self, i: tuple) -> None:
        from pymobiledevice3.remote.core_device.hid_service import (
            HID_BUTTON_STATE_DOWN,
            HID_BUTTON_STATE_UP,
            TOUCHSCREEN_STATE_CONTACT,
            TOUCHSCREEN_STATE_RELEASE,
        )

        kind = i[0]
        if self.hid is None or self.indigo is None:
            raise ScreenError("The iPhone did not accept touch input in this session. Stop and start mirroring again.")
        if kind == "touch" and i[4] is None:
            state = TOUCHSCREEN_STATE_RELEASE if i[1] == "up" else TOUCHSCREEN_STATE_CONTACT
            await self.hid.send_touchscreen(state, i[2], i[3])
        elif kind == "touch":  # two fingers (pinch): both in every report, with identities that stay the same
            from pymobiledevice3.remote.core_device.hid_service import TouchscreenContact

            touching = i[1] != "up"
            (x2, y2) = i[4]
            await self.hid.send_multitouch([TouchscreenContact(2, i[2], i[3], touching), TouchscreenContact(3, x2, y2, touching)])
        elif kind == "long_press":
            await self.hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, i[1], i[2])
            await asyncio.sleep(i[3] / 1000)
            await self.hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, i[1], i[2])
        elif kind == "gesture":
            (u1, v1), (u2, v2), secs, hold = GESTURES[i[1]]
            rotation = self.m.status.get("rotation") or 0
            steps = max(round(secs / 0.016), 2)
            for n in range(steps + 1):
                f = n / steps
                await self.hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, *upright_to_native(u1 + (u2 - u1) * f, v1 + (v2 - v1) * f, rotation))
                await asyncio.sleep(0.016)
            await asyncio.sleep(hold)
            await self.hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, *upright_to_native(u2, v2, rotation))
        elif kind == "tap":
            await self.hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, i[1], i[2])
            await asyncio.sleep(0.05)
            await self.hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, i[1], i[2])
        elif kind == "swipe":
            x1, y1, x2, y2, ms = i[1:]
            steps = max(ms // 16, 2)  # ~60 samples a second, so the phone sees a drag with a speed
            for n in range(steps + 1):
                f = n / steps
                await self.hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, round(x1 + (x2 - x1) * f), round(y1 + (y2 - y1) * f))
                await asyncio.sleep(0.016)
            await self.hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, x2, y2)
        elif kind == "button":
            page, usage, hold = BUTTONS[i[1]]
            await self.indigo.send_button(page, usage, HID_BUTTON_STATE_DOWN)
            await asyncio.sleep(hold)
            await self.indigo.send_button(page, usage, HID_BUTTON_STATE_UP)
        elif kind == "key" and i[2] is not None and not i[3]:
            (self.held.add if i[2] else self.held.discard)(i[1])
            await self._keys(self.held)
        elif kind == "key":
            keys = {COMMAND, i[1]} if i[3] else {i[1]}
            if i[2] is not False:
                await self._keys(self.held | keys)
            if i[2] is not True:
                await self._keys(self.held - keys)
        elif kind == "text":
            for ch in i[1]:
                u = char_usage(ch)
                if u:
                    await self._keys({u[0], 0xE1} if u[1] else {u[0]})
                    await self._keys(set())
                    await asyncio.sleep(0.012)  # keystrokes sent back to back get merged

    async def _keys(self, held: set[int]) -> None:
        if self.kb_id is None:
            self.kb_id = await self.hid.create_keyboard_service()
        await self.hid.send_keyboard(self.kb_id, sorted(held))

    async def screenshot(self) -> bytes:
        from pymobiledevice3.services.dvt.instruments.dvt_provider import DvtProvider
        from pymobiledevice3.services.dvt.instruments.screenshot import Screenshot

        async with DvtProvider(self.rsd) as dvt, Screenshot(dvt) as shot:
            return await shot.get_screenshot()

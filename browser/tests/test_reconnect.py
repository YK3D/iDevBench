"""Location keeps going after the iPhone drops out (cable pulled, Wi-Fi gone): the connection is
reached again, the phone is put back where it was, and a route or the joystick carries on from
the same point. Same behaviour as the standalone app."""

import asyncio
import time
from contextlib import AsyncExitStack

import pytest
from fastapi.testclient import TestClient

from spoofer import geo
from spoofer.device.base import RECONNECTING, DeviceError, DeviceInfo
from spoofer.device.mock import MockDriver
from spoofer.device.pmd3 import Pmd3Driver
from spoofer.player import Player
from spoofer.profile import Leg, ProfileSettings, Waypoint, build_timeline

A = (51.5, -0.12)
B = geo.destination(A, 90, 200)
C = geo.destination(B, 0, 200)
FAST = ProfileSettings(default_cruise_kmh=36, accel_ms2=2, decel_ms2=2)
MAIN, SECOND = "SIMULATED-0001", "SIMULATED-0002"


async def _wait(cond, timeout=5.0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if cond():
            return True
        await asyncio.sleep(0.02)
    return False


# ------------------------------------------------------------------ the direct driver
class _Phone:
    """An iPhone whose cable a test can pull (`down`) and plug back in."""

    def __init__(self) -> None:
        self.down = False
        self.opens = 0
        self.got: list[tuple[float, float]] = []


class _Sim:
    def __init__(self, phone: _Phone) -> None:
        self.phone = phone

    async def set(self, lat, lon):
        if self.phone.down:
            raise ConnectionResetError("The cable was pulled.")
        self.phone.got.append((lat, lon))

    async def clear(self):
        if self.phone.down:
            raise ConnectionResetError("The cable was pulled.")


def _driver(phone: _Phone, give_up_after: float) -> Pmd3Driver:
    d = Pmd3Driver()
    d._retry = lambda attempt, lost_for: 0.02 if lost_for < give_up_after else None

    async def fake_open(udid, connection):
        if phone.down:
            raise DeviceError("No iPhone found.")
        phone.opens += 1
        how = "USB" if phone.opens == 1 else "Wi-Fi"  # it comes back another way
        return AsyncExitStack(), _Sim(phone), DeviceInfo(udid="FAKE", connection=how, transport="DVT over a fake tunnel")

    d._open = fake_open
    return d


async def _refused(send):
    with pytest.raises(DeviceError) as e:
        await send
    return str(e.value)


def test_a_dropped_iphone_is_reached_again_and_put_back_where_it_was():
    async def run():
        phone = _Phone()
        d = _driver(phone, give_up_after=3.0)
        await d.connect("FAKE")
        await d.set_location(1.0, 2.0)
        phone.down = True  # the cable is pulled
        assert await _refused(d.set_location(3.0, 4.0)) == RECONNECTING
        assert d.reconnecting and d.connected and d.info.connection == "USB"
        assert await _refused(d.set_location(5.0, 6.0)) == RECONNECTING  # refused at once
        await asyncio.sleep(0.1)  # a few tries while it's away
        phone.down = False  # and plugged back in
        assert await _wait(lambda: not d.reconnecting)
        assert phone.opens == 2
        assert phone.got == [(1.0, 2.0), (1.0, 2.0)]  # back at the last position it took
        assert d.info.connection == "Wi-Fi"
        await d.set_location(7.0, 8.0)
        assert phone.got[-1] == (7.0, 8.0)
        # a position the person cleared isn't put back after the next drop
        await d.clear_location()
        phone.down = True
        assert await _refused(d.set_location(9.0, 9.0)) == RECONNECTING
        phone.down = False
        assert await _wait(lambda: not d.reconnecting)
        assert phone.got[-1] == (7.0, 8.0) and d.connected
        await d.disconnect()

    asyncio.run(run())


def test_gives_up_when_the_iphone_stays_away():
    async def run():
        phone = _Phone()
        d = _driver(phone, give_up_after=0.2)
        await d.connect("FAKE")
        await d.set_location(1.0, 2.0)
        phone.down = True
        assert await _refused(d.set_location(3.0, 4.0)) == RECONNECTING
        assert await _wait(lambda: not d.connected)  # no longer shown as connected
        assert not d.reconnecting
        why = await _refused(d.set_location(3.0, 4.0))
        assert "couldn't reconnect" in why and "No iPhone found" in why
        assert await _refused(d.set_location(3.0, 4.0)) == "Not connected"

    asyncio.run(run())


def test_disconnecting_while_it_reconnects_stops_trying():
    async def run():
        phone = _Phone()
        d = _driver(phone, give_up_after=3.0)
        await d.connect("FAKE")
        await d.set_location(1.0, 2.0)
        phone.down = True
        await _refused(d.set_location(3.0, 4.0))
        trying = d._reconnector
        await d.disconnect()
        await asyncio.sleep(0.05)
        assert trying.done() and not d.reconnecting and not d.connected
        phone.down = False
        await asyncio.sleep(0.1)
        assert phone.opens == 1  # it didn't come back on its own

    asyncio.run(run())


# ------------------------------------------------------------------ the player
def _timeline():
    return build_timeline([Waypoint(*A), Waypoint(*B), Waypoint(*C)], [Leg([A, B]), Leg([B, C])], FAST)


async def _playing(multiplier=10):
    drv = MockDriver()
    await drv.connect()
    p = Player(lambda: drv)
    tl = _timeline()
    await p.load(tl, "drop")
    await p.set_options(multiplier=multiplier, tick_s=0.2)
    await p.play()
    return p, drv, tl


def test_a_route_keeps_its_place_while_the_iphone_reconnects():
    async def run():
        p, drv, tl = await _playing()
        assert await _wait(lambda: p.t > 2.0)
        drv.down = True  # the cable is pulled
        assert await _wait(lambda: p.reconnecting)
        assert p.status()["reconnecting"] is True
        frozen, sent = p.t, len(drv.history)
        # a teleport can't go out either, and doesn't stop the route
        assert await _refused(p.teleport(51.0, 0.0)) == RECONNECTING
        await asyncio.sleep(1.5)
        assert (p.state, p.t, len(drv.history)) == ("playing", frozen, sent)  # the route's clock stands still
        drv.down = False  # plugged back in
        assert await _wait(lambda: not p.reconnecting)
        at = tl.at(frozen)
        assert geo.haversine_m(drv.history[sent], (at.lat, at.lon)) < 0.01  # carries on from where it stopped
        assert await _wait(lambda: p.t > frozen)
        assert p.t - frozen < 8.0  # 1.5 s away at 10x would be a 15 s jump
        assert await _wait(lambda: p.state == "finished", timeout=8.0)

    asyncio.run(run())


def test_pausing_or_losing_the_iphone_for_good_ends_the_wait():
    async def run():
        p, drv, _ = await _playing()
        drv.down = True
        assert await _wait(lambda: p.reconnecting)
        await p.pause()
        assert (p.state, p.reconnecting) == ("paused", False)
        await p.resume()
        assert await _wait(lambda: p.reconnecting)
        drv.info = None  # the app gave up reaching it
        assert await _wait(lambda: p.state == "error")
        assert not p.reconnecting and p.error
        await p.stop()

    asyncio.run(run())


def test_the_joystick_doesnt_jump_after_a_reconnect():
    async def run():
        drv = MockDriver()
        await drv.connect()
        p = Player(lambda: drv)
        await p.teleport(*A)
        await p.set_options(tick_s=0.2)
        await p.joystick(True, 90.0, 36.0)  # 10 m/s
        assert await _wait(lambda: len(drv.history) > 3)
        drv.down = True
        assert await _wait(lambda: p.reconnecting)
        sent = len(drv.history)
        await asyncio.sleep(1.5)
        drv.down = False
        assert await _wait(lambda: len(drv.history) > sent + 1)
        h = drv.history
        assert geo.haversine_m(h[sent], h[sent + 1]) < 6.0  # 1.5 s away at 10 m/s would be a 15 m jump
        assert geo.haversine_m(h[sent - 1], h[sent]) < 6.0
        await p.stop()

    asyncio.run(run())


# ------------------------------------------------------------------ status and extra iPhones
@pytest.fixture()
def client(tmp_path, monkeypatch):
    monkeypatch.setenv("SPOOFER_DATA_DIR", str(tmp_path))
    from spoofer import server
    from spoofer.store import Store

    server.app.state.s = server.AppState()
    server.app.state.s.store = Store(tmp_path / "data.json")
    with TestClient(server.app, base_url="http://127.0.0.1:8765") as c:
        yield c


def _until(pred, timeout=5.0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if pred():
            return True
        time.sleep(0.02)
    return False


def test_phones_that_reconnect_show_it_and_catch_up(client):
    from spoofer import server

    s = server.app.state.s
    assert client.post("/api/connect", json={"driver": "mock", "udid": MAIN}).status_code == 200
    assert client.post("/api/mirrors", json={"udid": SECOND}).status_code == 200
    extra = s.mirrors[SECOND].driver
    assert client.post("/api/location/set", json={"lat": 51.5, "lon": -0.12}).status_code == 200
    assert _until(lambda: extra.location == pytest.approx((51.5, -0.12)))
    # the extra phone drops out: it waits, and goes to the newest position once it's back
    extra.down = True
    client.post("/api/location/set", json={"lat": 51.6, "lon": -0.12})
    assert _until(lambda: s.mirrors[SECOND].reconnecting)
    client.post("/api/location/set", json={"lat": 51.7, "lon": -0.12})
    m = client.get("/api/status").json()["mirrors"][0]
    assert (m["state"], m["error"]) == ("reconnecting", None)
    extra.down = False
    assert _until(lambda: extra.location == pytest.approx((51.7, -0.12)))
    assert client.get("/api/status").json()["mirrors"][0]["state"] == "ok"
    # the main phone drops out: still connected, shown as reconnecting, locations refused
    assert client.get("/api/status").json()["device"]["state"] == "ok"
    s.driver.down = True
    d = client.get("/api/status").json()["device"]
    assert (d["udid"], d["state"]) == (MAIN, "reconnecting")
    r = client.post("/api/location/set", json={"lat": 51.8, "lon": -0.12})
    assert r.status_code == 409
    assert r.json() == {"detail": RECONNECTING, "outcome": "not_sent", "code": "reconnecting"}
    s.driver.down = False
    assert client.post("/api/location/set", json={"lat": 51.8, "lon": -0.12}).status_code == 200

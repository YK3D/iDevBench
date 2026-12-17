"""Talk to the iPhone in-process through the pymobiledevice3 Python API.

Keeps one connection open, so a new location can be sent every fraction of a second (needed
for smooth routes, pause/resume and the joystick). Written against pymobiledevice3 11.x.

* iOS 17+: opens the no-admin userspace RSD tunnel (iOS 17.4+), falling back to a running
  `tunneld` (iOS 17.0-17.3, needs `pymobiledevice3 remote tunneld` as administrator), mounts
  the personalised Developer Disk Image if needed, then uses the DVT LocationSimulation channel.
* iOS 16 and older: lockdown `com.apple.dt.simulatelocation` after mounting the classic DDI.
"""

from __future__ import annotations

import asyncio
import contextlib
import logging
from contextlib import AsyncExitStack
from typing import Any, Callable, Optional

from .base import RECONNECTING, DeviceDriver, DeviceError, DeviceInfo

log = logging.getLogger(__name__)

COMMAND_LIMIT_S = 10.0  # one location command taking longer means the phone is gone
KEEP_FRESH_S = 4.0  # an unchanged position is sent again this often (iOS 17+), as the standalone app does


def _major(version: str) -> int:
    try:
        return int(version.split(".")[0])
    except (ValueError, IndexError):
        return 0


def _friendly(e: BaseException) -> str:
    name = e.__class__.__name__
    msg = str(e) or name
    hints = {
        "ConnectionFailedToUsbmuxdError": "Cannot reach the Apple device service. On Windows open the Apple Devices app (or iTunes) and keep it open.",
        "NoDeviceConnectedError": "No iPhone found. Plug it in with a cable, unlock it and tap Trust.",
        "PasswordRequiredError": "The iPhone is locked. Unlock it and try again.",
        "DeviceLockedError": "The iPhone is locked. Unlock it and try again.",
        "PairingDialogResponsePendingError": "Tap Trust on the iPhone, enter the passcode, then try again.",
        "UserDeniedPairingError": "The iPhone refused to trust this computer. Unplug, plug back in and tap Trust.",
        "DeveloperModeIsNotEnabledError": "Developer Mode is off. Use 'Reveal Developer Mode', then turn it on in Settings > Privacy & Security.",
        "DeveloperModeError": "Developer Mode is off. Use 'Reveal Developer Mode', then turn it on in Settings > Privacy & Security.",
        "TunneldConnectionError": "This iOS version (17.0-17.3) needs tunneld. Use Device tools > Start tunnel helper (admin), then connect again.",
        "InvalidServiceError": "The developer service is not available. Make sure Developer Mode is on and the Developer Disk Image is mounted.",
    }
    return hints.get(name, f"{name}: {msg}")


# The app's connection choice -> usbmuxd's connection type (None: USB when plugged in, else Wi-Fi)
CONNECTION_TYPES = {"auto": None, "usb": "USB", "network": "Network"}
WIFI_HELP = (
    "This iPhone can't be reached over Wi-Fi. Plug it in once, press Device tools > Allow Wi-Fi connection, "
    "then keep it unlocked and on the same network as this computer."
)


def _conn_label(connection_type: Optional[str]) -> str:
    return {"USB": "USB", "Network": "Wi-Fi"}.get(connection_type or "", connection_type or "")


class Pmd3Driver(DeviceDriver):
    key = "pmd3"
    label = "Direct (pymobiledevice3 API)"
    live = True

    def __init__(self) -> None:
        super().__init__()
        self._stack: Optional[AsyncExitStack] = None
        self._sim: Any = None
        self._lock = asyncio.Lock()
        # Reaching the phone again after it drops out (cable pulled, Wi-Fi gone, phone restarted):
        self._target: Optional[tuple[str, str]] = None  # (udid, connection choice) to find it with
        self._last: Optional[tuple[float, float]] = None  # where to put it back
        self._lost_since: Optional[float] = None  # set while it is being reached again
        self._away: Optional[tuple[float, int]] = None  # since when it has been away, and tries so far
        self._why = ""  # the newest reason it couldn't be reached
        self._touched = 0.0  # when the phone last took a command
        self._reconnector: Optional[asyncio.Task] = None
        self._keeper: Optional[asyncio.Task] = None
        self.ended: Optional[str] = None  # why the connection ended for good
        from ..screen import retry_after

        self._retry: Callable[[int, float], Optional[float]] = retry_after  # tests use shorter waits

    @property
    def reconnecting(self) -> bool:
        return self.info is not None and self._lost_since is not None

    async def list_devices(self) -> list[dict]:
        try:
            from pymobiledevice3 import usbmux
            from pymobiledevice3.lockdown import create_using_usbmux
        except ImportError as e:
            raise DeviceError(f"pymobiledevice3 is not installed: {e}") from e
        try:
            devices = await usbmux.list_devices()
        except Exception as e:
            raise DeviceError(_friendly(e)) from e
        # A phone that is plugged in and on Wi-Fi is listed twice by usbmuxd: show it once, with both ways.
        ways: dict[str, list[str]] = {}
        for d in devices:
            label = _conn_label(d.connection_type)
            if label not in ways.setdefault(d.serial, []):
                ways[d.serial].append(label)
        out = []
        seen = set()
        for d in sorted(devices, key=lambda d: not d.is_usb):
            if d.serial in seen:
                continue
            seen.add(d.serial)
            conns = sorted(ways[d.serial], key=lambda c: c != "USB")
            entry = {"udid": d.serial, "connection": " + ".join(conns), "connections": conns, "name": "", "ios_version": ""}
            try:
                ld = await create_using_usbmux(serial=d.serial, autopair=False)
                try:
                    info = ld.short_info
                    entry["name"] = info.get("DeviceName", "")
                    entry["ios_version"] = info.get("ProductVersion", "")
                finally:
                    await ld.close()
            except Exception as e:  # not paired yet, locked, ...
                entry["error"] = _friendly(e)
            out.append(entry)
        return out

    async def connect(self, udid: Optional[str] = None, connection: str = "auto") -> DeviceInfo:
        await self.disconnect()
        self.ended = None
        self._stack, self._sim, info = await self._open(udid, connection)
        self.info = info
        self._target = (info.udid, connection)
        if info.transport.startswith("DVT"):
            self._keeper = asyncio.create_task(self._keep_fresh())
        return info

    async def _open(self, udid: Optional[str], connection: str) -> tuple[AsyncExitStack, Any, DeviceInfo]:
        """Opens the location service: the connection's exit stack, the service and the phone's details."""
        try:
            from pymobiledevice3.lockdown import create_using_usbmux
        except ImportError as e:
            raise DeviceError(f"pymobiledevice3 is not installed: {e}") from e

        stack = AsyncExitStack()
        notes: list[str] = []
        try:
            try:
                lockdown = await create_using_usbmux(serial=udid, autopair=True, connection_type=CONNECTION_TYPES.get(connection))
            except Exception as e:
                if connection == "network" and e.__class__.__name__ in ("NoDeviceConnectedError", "DeviceNotFoundError", "ConnectionFailedError"):
                    raise DeviceError(WIFI_HELP) from e
                raise
            stack.push_async_callback(lockdown.close)
            short = lockdown.short_info
            version = lockdown.product_version
            mux = getattr(getattr(lockdown, "service", None), "mux_device", None)
            over = _conn_label(getattr(mux, "connection_type", None)) or "USB"
            info = DeviceInfo(
                udid=lockdown.udid,
                name=short.get("DeviceName", "iPhone"),
                ios_version=version,
                product_type=short.get("ProductType", ""),
                connection=over,
            )
            if _major(version) >= 17:
                serial = udid or getattr(lockdown, "identifier", None) or lockdown.udid
                rsd, how = await self._open_rsd(stack, serial, lockdown.udid, wifi=over == "Wi-Fi")
                notes.append(await self._try_mount(rsd))
                from pymobiledevice3.services.dvt.instruments.dvt_provider import DvtProvider
                from pymobiledevice3.services.dvt.instruments.location_simulation import LocationSimulation

                dvt = await stack.enter_async_context(DvtProvider(rsd))
                sim = await stack.enter_async_context(LocationSimulation(dvt))
                info.transport = f"DVT over {how}"
            else:
                notes.append(await self._try_mount(lockdown))
                from pymobiledevice3.services.simulate_location import DtSimulateLocation

                sim = DtSimulateLocation(lockdown)
                info.transport = "Lockdown simulatelocation"
        except (DeviceError, asyncio.CancelledError):
            await stack.aclose()
            raise
        except Exception as e:
            await stack.aclose()
            raise DeviceError(_friendly(e)) from e

        info.notes = [n for n in notes if n]
        return stack, sim, info

    async def _open_rsd(self, stack: AsyncExitStack, serial: str, udid: str, wifi: bool = False):
        from pymobiledevice3.exceptions import PyMobileDevice3Exception, UserspaceTunnelUnavailableError
        from pymobiledevice3.remote.userspace_tunnel import UserspaceRsdTunnel

        why = "This iOS version needs tunneld."
        if wifi:
            # The no-admin tunnel always picks the cable when there is one, so a Wi-Fi connection
            # goes through tunneld, which reaches phones over the network.
            why = "An iOS 17+ iPhone over Wi-Fi needs tunneld in the browser version (the standalone app doesn't)."
        else:
            try:
                tunnel = UserspaceRsdTunnel(serial=serial, remotepairing_fallback=False)
                rsd = await tunnel.aopen()
                stack.push_async_callback(tunnel.aclose)
                return rsd, "userspace tunnel (no admin)"
            except UserspaceTunnelUnavailableError:
                log.info("userspace tunnel unavailable (iOS 17.0-17.3?), trying tunneld")
            except PyMobileDevice3Exception as e:
                # pymobiledevice3 runs one no-admin tunnel per process: a second iOS 17+ iPhone
                # (a mirror) has to use tunneld.
                if "already active" not in str(e):
                    raise
                log.info("a userspace tunnel is already open (another iPhone), trying tunneld")
                why = "A second iOS 17+ iPhone needs tunneld in the browser version (the standalone app doesn't)."
        # iOS 17.0-17.3, Wi-Fi, or a second phone: a privileged tunneld must already be running.
        from pymobiledevice3.tunneld.api import get_tunneld_devices

        try:
            rsds = await get_tunneld_devices()
        except Exception as e:
            raise DeviceError(
                f"{why} Use Device tools > Start tunnel helper (admin), keep its window open, then connect again."
            ) from e
        match = None
        for r in rsds:
            if match is None and r.udid in (udid, serial):
                match = r
            else:
                await r.close()
        if match is None:
            raise DeviceError("tunneld is running but has no tunnel to this iPhone yet. Wait a few seconds and retry.")
        stack.push_async_callback(match.close)
        return match, "tunneld"

    async def _try_mount(self, provider: Any) -> str:
        try:
            from pymobiledevice3.exceptions import AlreadyMountedError
            from pymobiledevice3.services.mobile_image_mounter import auto_mount
        except ImportError:
            return ""
        try:
            await auto_mount(provider)
            return "Mounted the Developer Disk Image."
        except AlreadyMountedError:
            return ""
        except Exception as e:  # location may still work if an image is mounted already
            log.warning("DDI auto-mount failed: %r", e)
            if "locked" in str(e).lower() or e.__class__.__name__ in ("PasswordRequiredError", "DeviceLockedError"):
                return "Could not mount the Developer Disk Image: the iPhone is locked. Unlock it and connect again."
            return f"Could not auto-mount the Developer Disk Image ({_friendly(e)}). If setting a location fails, check Developer Mode and the internet connection."

    async def disconnect(self) -> None:
        for task in (self._reconnector, self._keeper):
            if task is not None and task is not asyncio.current_task():
                task.cancel()
        self._reconnector = self._keeper = None
        self._target = self._last = self._lost_since = self._away = None
        self.info = None
        self.ended = None
        await self._close()

    async def _close(self) -> None:
        stack, self._stack = self._stack, None
        self._sim = None
        if stack is not None:
            try:
                await stack.aclose()
            except Exception as e:  # device already gone
                log.debug("disconnect: %r", e)

    async def set_location(self, lat: float, lon: float) -> None:
        await self._command((lat, lon))

    async def clear_location(self) -> None:
        await self._command(None)

    async def _command(self, where: Optional[tuple[float, float]]) -> None:
        """Sends a position (or clears it with None). A phone that stops answering is reached again
        in the background: this command and the ones after it are refused with RECONNECTING until
        it is back, and then it is put back at the last position."""
        if self.ended:
            why, self.ended = self.ended, None
            raise DeviceError(why)
        if self.info is None:
            raise DeviceError("Not connected")
        async with self._lock:
            if self._lost_since is not None or self._sim is None:
                raise DeviceError(RECONNECTING)
            if where is None:
                self._last = None  # never put back a position the person cleared
            try:
                sent = self._sim.set(*where) if where is not None else self._sim.clear()
                await asyncio.wait_for(sent, COMMAND_LIMIT_S)
            except asyncio.TimeoutError as e:
                self._lose("The iPhone stopped answering.")
                raise DeviceError(RECONNECTING) from e
            except Exception as e:
                self._lose(_friendly(e))
                raise DeviceError(RECONNECTING) from e
            if where is not None:
                self._last = where
            self._away = None  # it worked: a new drop gets the full time again
            self._touched = asyncio.get_running_loop().time()

    def _lose(self, why: str) -> None:
        log.warning("lost the iPhone: %s", why)
        self._why = why
        self._lost_since = asyncio.get_running_loop().time()
        if self._reconnector is None or self._reconnector.done():
            self._reconnector = asyncio.create_task(self._reconnect())

    async def _reconnect(self) -> None:
        """Reaches the phone again with the mirroring screen's waits (2, 4, 8, then every 15 s) for
        two minutes, puts it back at the last position, or gives up and says why."""
        from ..screen import RECONNECT_FOR

        loop = asyncio.get_running_loop()
        await self._close()  # one no-admin tunnel per process: the old one has to go first
        while True:
            since, tries = self._away or (loop.time(), 0)
            self._away = (since, tries + 1)
            wait = self._retry(tries + 1, loop.time() - since)
            if wait is None:
                self.ended = (f"Lost the iPhone and couldn't reconnect within {int(RECONNECT_FOR // 60)} minutes "
                              f"({self._why}). Plug it in, unlock it and connect again.")
                log.warning("gave up reconnecting: %s", self._why)
                keeper, self._keeper = self._keeper, None
                if keeper is not None:
                    keeper.cancel()
                self.info = None
                self._target = self._last = self._lost_since = self._away = None
                return
            await asyncio.sleep(wait)
            if self._target is None:
                return
            try:
                stack, sim, info = await self._open(*self._target)
            except DeviceError as e:
                self._why = str(e)
                continue
            try:
                if self._last is not None:  # the phone went to its real location when the connection closed
                    await asyncio.wait_for(sim.set(*self._last), COMMAND_LIMIT_S)
                    self._away = None
            except asyncio.CancelledError:
                await stack.aclose()
                raise
            except Exception as e:
                self._why = "The iPhone stopped answering." if isinstance(e, asyncio.TimeoutError) else _friendly(e)
                with contextlib.suppress(Exception):
                    await stack.aclose()
                continue
            self._stack, self._sim = stack, sim
            if self.info is not None:
                self.info.connection = info.connection  # it may have come back another way
            self._lost_since = None
            self._touched = loop.time()
            log.info("reconnected to the iPhone")
            return

    async def _keep_fresh(self) -> None:
        """Sends an unchanged position again now and then, so the simulated fix stays fresh and a
        dropped connection is noticed even while nothing moves."""
        loop = asyncio.get_running_loop()
        while True:
            await asyncio.sleep(KEEP_FRESH_S)
            if self._last is None or self._lost_since is not None or loop.time() - self._touched < KEEP_FRESH_S:
                continue
            with contextlib.suppress(DeviceError):
                await self._command(self._last)

    async def reveal_developer_mode(self, udid: Optional[str] = None) -> str:
        try:
            from pymobiledevice3.lockdown import create_using_usbmux
            from pymobiledevice3.services.amfi import AmfiService

            ld = await create_using_usbmux(serial=udid or (self.info.udid if self.info else None), autopair=True)
            try:
                await AmfiService(ld).reveal_developer_mode_option_in_ui()
            finally:
                await ld.close()
        except Exception as e:
            raise DeviceError(_friendly(e)) from e
        return "Done. On the iPhone open Settings > Privacy & Security > Developer Mode, switch it on and restart."

    async def mount_developer_image(self) -> str:
        if not self.connected:
            raise DeviceError("Connect first")
        # Reconnecting runs the mount step with the right provider (RSD on iOS 17+).
        conn = "network" if self.info and self.info.connection == "Wi-Fi" else "auto"
        info = await self.connect(self.info.udid if self.info else None, conn)
        return " ".join(info.notes) or "Developer Disk Image is mounted."

    async def enable_wifi(self, udid: Optional[str] = None) -> str:
        """Turns on the phone's "Show this iPhone when on Wi-Fi" setting (Wi-Fi sync), over the cable."""
        try:
            from pymobiledevice3.lockdown import create_using_usbmux

            ld = await create_using_usbmux(serial=udid or (self.info.udid if self.info else None), autopair=True, connection_type="USB")
            try:
                await ld.set_enable_wifi_connections(True)
            finally:
                await ld.close()
        except Exception as e:
            raise DeviceError(f"Plug the iPhone in with a cable for this step. ({_friendly(e)})") from e
        return ("Wi-Fi connections are on for this iPhone. Choose Wi-Fi in Device tools > Connect over, keep the phone "
                "unlocked on the same network, and connect.")

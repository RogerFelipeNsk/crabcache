#!/usr/bin/env python3
"""Lightweight async TCP fault-injection proxy for CrabCache hardening & chaos tests.

Stdlib only; works on macOS and Linux with zero root/sudo/tc/iptables dependencies.
Supports latency/jitter injection, blackhole/network-partition simulation, abrupt
TCP RST injection, timer-based fault schedules, HTTP/JSON control API, and an
in-process threaded Python manager API (`ChaosProxyManager`).
"""
from __future__ import annotations

import argparse
import asyncio
from dataclasses import asdict, dataclass, field
import json
import random
import signal
import socket
import struct
import sys
import threading
import time
from typing import Any, Dict, List, Optional, Tuple


@dataclass
class RouteConfig:
    name: str
    listen_host: str
    listen_port: int
    target_host: str
    target_port: int
    mode: str = "normal"  # normal | blackhole | partition
    delay_ms: float = 0.0
    jitter_ms: float = 0.0
    rst_on_fault: bool = True
    blackhole_drop_bytes: bool = True
    rst_prob: float = 0.0


@dataclass
class RouteStats:
    connections_accepted: int = 0
    connections_active: int = 0
    connections_rejected: int = 0
    bytes_c2s: int = 0
    bytes_s2c: int = 0
    rsts_injected: int = 0
    partitions_injected: int = 0
    blackholes_injected: int = 0


def _abort_with_rst(writer: Optional[asyncio.StreamWriter]) -> None:
    """Close a StreamWriter abruptly with TCP RST (SO_LINGER=1,0) when possible."""
    if writer is None:
        return
    transport = writer.transport
    if transport is None or transport.is_closing():
        return
    try:
        sock = transport.get_extra_info("socket")
        if sock is not None:
            sock.setsockopt(
                socket.SOL_SOCKET,
                socket.SO_LINGER,
                struct.pack("ii", 1, 0),
            )
    except OSError:
        pass
    try:
        transport.abort()
    except Exception:
        try:
            writer.close()
        except Exception:
            pass


def _close_graceful(writer: Optional[asyncio.StreamWriter]) -> None:
    if writer is None:
        return
    try:
        if not writer.is_closing():
            writer.close()
    except Exception:
        pass


@dataclass
class _ActiveConn:
    conn_id: int
    client_writer: asyncio.StreamWriter
    upstream_writer: Optional[asyncio.StreamWriter] = None
    tasks: List[asyncio.Task[Any]] = field(default_factory=list)

    def terminate(self, use_rst: bool) -> None:
        if use_rst:
            _abort_with_rst(self.client_writer)
            _abort_with_rst(self.upstream_writer)
        else:
            _close_graceful(self.client_writer)
            _close_graceful(self.upstream_writer)
        for t in self.tasks:
            if not t.done():
                t.cancel()


class _ProxyRoute:
    def __init__(self, cfg: RouteConfig) -> None:
        self.cfg = cfg
        self.stats = RouteStats()
        self.server: Optional[asyncio.AbstractServer] = None
        self.active: Dict[int, _ActiveConn] = {}
        self._next_conn_id = 1
        self._mode_changed = asyncio.Event()
        self._mode_changed.set()

    async def start(self) -> Tuple[str, int]:
        self.server = await asyncio.start_server(
            self._handle_client,
            self.cfg.listen_host,
            self.cfg.listen_port,
            reuse_address=True,
        )
        sock = self.server.sockets[0]
        host, port = sock.getsockname()[:2]
        self.cfg.listen_port = port
        return host, port

    async def stop(self) -> None:
        if self.server is not None:
            self.server.close()
            await self.server.wait_closed()
            self.server = None
        for conn in list(self.active.values()):
            conn.terminate(use_rst=False)
        self.active.clear()

    def set_fault(
        self,
        *,
        mode: Optional[str] = None,
        delay_ms: Optional[float] = None,
        jitter_ms: Optional[float] = None,
        rst_on_fault: Optional[bool] = None,
        blackhole_drop_bytes: Optional[bool] = None,
        rst_prob: Optional[float] = None,
    ) -> None:
        prev_mode = self.cfg.mode
        if mode is not None:
            if mode not in ("normal", "blackhole", "partition"):
                raise ValueError(f"invalid mode: {mode}")
            self.cfg.mode = mode
        if delay_ms is not None:
            self.cfg.delay_ms = max(0.0, float(delay_ms))
        if jitter_ms is not None:
            self.cfg.jitter_ms = max(0.0, float(jitter_ms))
        if rst_on_fault is not None:
            self.cfg.rst_on_fault = bool(rst_on_fault)
        if blackhole_drop_bytes is not None:
            self.cfg.blackhole_drop_bytes = bool(blackhole_drop_bytes)
        if rst_prob is not None:
            self.cfg.rst_prob = min(1.0, max(0.0, float(rst_prob)))

        self._mode_changed.set()
        if self.cfg.mode == "partition" and prev_mode != "partition":
            self.stats.partitions_injected += 1
            self.sever_all(use_rst=self.cfg.rst_on_fault)
        elif self.cfg.mode == "blackhole" and prev_mode != "blackhole":
            self.stats.blackholes_injected += 1

    def sever_all(self, use_rst: bool = True) -> int:
        count = 0
        for conn in list(self.active.values()):
            conn.terminate(use_rst=use_rst)
            count += 1
        if use_rst and count > 0:
            self.stats.rsts_injected += count
        return count

    async def _handle_client(
        self,
        client_reader: asyncio.StreamReader,
        client_writer: asyncio.StreamWriter,
    ) -> None:
        if self.cfg.mode == "partition":
            self.stats.connections_rejected += 1
            if self.cfg.rst_on_fault:
                _abort_with_rst(client_writer)
            else:
                _close_graceful(client_writer)
            return

        self.stats.connections_accepted += 1
        conn_id = self._next_conn_id
        self._next_conn_id += 1
        conn = _ActiveConn(conn_id=conn_id, client_writer=client_writer)
        self.active[conn_id] = conn
        self.stats.connections_active = len(self.active)

        try:
            _set_nodelay(client_writer)
            try:
                up_reader, up_writer = await asyncio.wait_for(
                    asyncio.open_connection(self.cfg.target_host, self.cfg.target_port),
                    timeout=5.0,
                )
            except Exception:
                conn.terminate(use_rst=self.cfg.rst_on_fault)
                return

            conn.upstream_writer = up_writer
            _set_nodelay(up_writer)

            t1 = asyncio.create_task(
                self._pipe(client_reader, up_writer, conn, is_c2s=True)
            )
            t2 = asyncio.create_task(
                self._pipe(up_reader, client_writer, conn, is_c2s=False)
            )
            conn.tasks = [t1, t2]
            done, pending = await asyncio.wait(
                [t1, t2], return_when=asyncio.FIRST_COMPLETED
            )
            for p in pending:
                p.cancel()
            await asyncio.gather(*pending, *done, return_exceptions=True)
        finally:
            conn.terminate(use_rst=False)
            self.active.pop(conn_id, None)
            self.stats.connections_active = len(self.active)

    async def _pipe(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        conn: _ActiveConn,
        *,
        is_c2s: bool,
    ) -> None:
        while True:
            if self.cfg.mode == "partition":
                conn.terminate(use_rst=self.cfg.rst_on_fault)
                return

            if self.cfg.mode == "blackhole" and not self.cfg.blackhole_drop_bytes:
                # Hold connection open without forwarding or draining until mode changes.
                self._mode_changed.clear()
                if self.cfg.mode == "blackhole" and not self.cfg.blackhole_drop_bytes:
                    await self._mode_changed.wait()
                continue

            data = await reader.read(65536)
            if not data:
                return

            if self.cfg.mode == "partition":
                conn.terminate(use_rst=self.cfg.rst_on_fault)
                return

            if self.cfg.mode == "blackhole":
                if self.cfg.blackhole_drop_bytes:
                    # Silently swallow bytes without FIN/RST.
                    continue
                while self.cfg.mode == "blackhole" and not self.cfg.blackhole_drop_bytes:
                    self._mode_changed.clear()
                    if self.cfg.mode == "blackhole" and not self.cfg.blackhole_drop_bytes:
                        await self._mode_changed.wait()

            if self.cfg.rst_prob > 0.0 and random.random() < self.cfg.rst_prob:
                self.stats.rsts_injected += 1
                conn.terminate(use_rst=True)
                return

            delay_ms = self.cfg.delay_ms
            jitter_ms = self.cfg.jitter_ms
            if delay_ms > 0.0 or jitter_ms > 0.0:
                delta = random.uniform(-jitter_ms, jitter_ms) if jitter_ms > 0.0 else 0.0
                wait_s = max(0.0, (delay_ms + delta) / 1000.0)
                if wait_s > 0.0:
                    await asyncio.sleep(wait_s)
                    if self.cfg.mode == "partition":
                        conn.terminate(use_rst=self.cfg.rst_on_fault)
                        return
                    if self.cfg.mode == "blackhole" and self.cfg.blackhole_drop_bytes:
                        continue

            writer.write(data)
            await writer.drain()
            if is_c2s:
                self.stats.bytes_c2s += len(data)
            else:
                self.stats.bytes_s2c += len(data)


def _set_nodelay(writer: asyncio.StreamWriter) -> None:
    try:
        sock = writer.get_extra_info("socket")
        if sock is not None:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    except OSError:
        pass


class ChaosProxyEngine:
    """Asyncio engine managing multiple TCP chaos routes and an optional HTTP control server."""

    def __init__(self) -> None:
        self.routes: Dict[str, _ProxyRoute] = {}
        self.control_server: Optional[asyncio.AbstractServer] = None
        self.control_addr: Optional[Tuple[str, int]] = None

    async def add_route(self, cfg: RouteConfig) -> Tuple[str, int]:
        route = _ProxyRoute(cfg)
        host, port = await route.start()
        self.routes[cfg.name] = route
        return host, port

    async def start_control(self, host: str = "127.0.0.1", port: int = 0) -> Tuple[str, int]:
        self.control_server = await asyncio.start_server(
            self._handle_http, host, port, reuse_address=True
        )
        sock = self.control_server.sockets[0]
        h, p = sock.getsockname()[:2]
        self.control_addr = (h, p)
        return h, p

    async def stop_all(self) -> None:
        if self.control_server is not None:
            self.control_server.close()
            await self.control_server.wait_closed()
            self.control_server = None
        for r in list(self.routes.values()):
            await r.stop()
        self.routes.clear()

    def _select_routes(self, name: Optional[str]) -> List[_ProxyRoute]:
        if name is None or name == "*":
            return list(self.routes.values())
        if name not in self.routes:
            raise KeyError(f"unknown route {name!r}")
        return [self.routes[name]]

    def set_fault(self, route: Optional[str] = None, **kwargs: Any) -> Dict[str, Any]:
        targets = self._select_routes(route)
        for r in targets:
            r.set_fault(**kwargs)
        return self.status()

    def inject_rst(self, route: Optional[str] = None) -> Dict[str, Any]:
        targets = self._select_routes(route)
        severed = sum(r.sever_all(use_rst=True) for r in targets)
        return {"severed": severed, "status": self.status()}

    def heal(self, route: Optional[str] = None) -> Dict[str, Any]:
        return self.set_fault(
            route=route,
            mode="normal",
            delay_ms=0.0,
            jitter_ms=0.0,
            rst_prob=0.0,
        )

    def status(self) -> Dict[str, Any]:
        return {
            "routes": {
                name: {
                    "config": asdict(r.cfg),
                    "stats": asdict(r.stats),
                }
                for name, r in self.routes.items()
            }
        }

    async def _handle_http(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            raw_head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), timeout=5.0)
            lines = raw_head.decode("utf-8", errors="replace").split("\r\n")
            req_line = lines[0].split(" ", 2)
            method, path = req_line[0].upper(), req_line[1] if len(req_line) > 1 else "/"
            content_len = 0
            for ln in lines[1:]:
                if ":" in ln:
                    k, v = ln.split(":", 1)
                    if k.strip().lower() == "content-length":
                        content_len = int(v.strip())
            body = b""
            if content_len > 0:
                body = await asyncio.wait_for(reader.readexactly(content_len), timeout=5.0)
            payload = json.loads(body.decode("utf-8")) if body.strip() else {}

            code = 200
            if method == "GET" and path == "/status":
                resp = self.status()
            elif method == "POST" and path == "/fault":
                resp = self.set_fault(
                    route=payload.get("route"),
                    mode=payload.get("mode"),
                    delay_ms=payload.get("delay_ms"),
                    jitter_ms=payload.get("jitter_ms"),
                    rst_on_fault=payload.get("rst_on_fault"),
                    blackhole_drop_bytes=payload.get("blackhole_drop_bytes"),
                    rst_prob=payload.get("rst_prob"),
                )
            elif method == "POST" and path == "/rst":
                resp = self.inject_rst(route=payload.get("route"))
            elif method == "POST" and path == "/heal":
                resp = self.heal(route=payload.get("route"))
            elif method == "POST" and path == "/latency":
                resp = self.set_fault(
                    route=payload.get("route"),
                    delay_ms=payload.get("delay_ms", 0.0),
                    jitter_ms=payload.get("jitter_ms", 0.0),
                )
            elif method == "POST" and path == "/blackhole":
                resp = self.set_fault(
                    route=payload.get("route"),
                    mode="blackhole",
                    blackhole_drop_bytes=payload.get("drop_bytes", True),
                )
            elif method == "POST" and path == "/partition":
                resp = self.set_fault(
                    route=payload.get("route"),
                    mode="partition",
                    rst_on_fault=payload.get("rst_on_fault", True),
                )
            else:
                code = 404
                resp = {"error": f"unknown endpoint {method} {path}"}
        except Exception as exc:
            code = 400
            resp = {"error": str(exc)}

        encoded = json.dumps(resp).encode("utf-8")
        reason = "OK" if code == 200 else ("Not Found" if code == 404 else "Bad Request")
        header = (
            f"HTTP/1.1 {code} {reason}\r\n"
            f"Content-Type: application/json\r\n"
            f"Content-Length: {len(encoded)}\r\n"
            f"Connection: close\r\n\r\n"
        ).encode("ascii")
        writer.write(header + encoded)
        await writer.drain()
        writer.close()


class ChaosProxyManager:
    """Thread-safe synchronous wrapper around ChaosProxyEngine for orchestrators."""

    def __init__(self) -> None:
        self._loop: Optional[asyncio.AbstractEventLoop] = None
        self._engine: Optional[ChaosProxyEngine] = None
        self._ready = threading.Event()
        self._thread = threading.Thread(target=self._run, name="chaos-proxy", daemon=True)
        self._thread.start()
        self._ready.wait(timeout=5.0)
        if self._loop is None or self._engine is None:
            raise RuntimeError("failed to initialize ChaosProxyManager event loop")

    def _run(self) -> None:
        loop = asyncio.new_event_loop()
        asyncio.set_event_loop(loop)
        self._loop = loop
        self._engine = ChaosProxyEngine()
        self._ready.set()
        try:
            loop.run_forever()
        finally:
            pending = asyncio.all_tasks(loop)
            for t in pending:
                t.cancel()
            if pending:
                loop.run_until_complete(asyncio.gather(*pending, return_exceptions=True))
            loop.close()

    def _call(self, coro: Any) -> Any:
        assert self._loop is not None
        fut = asyncio.run_coroutine_threadsafe(coro, self._loop)
        return fut.result(timeout=10.0)

    def add_route(
        self,
        name: str,
        target_host: str,
        target_port: int,
        listen_host: str = "127.0.0.1",
        listen_port: int = 0,
    ) -> Tuple[str, int]:
        assert self._engine is not None
        cfg = RouteConfig(
            name=name,
            listen_host=listen_host,
            listen_port=listen_port,
            target_host=target_host,
            target_port=target_port,
        )
        return self._call(self._engine.add_route(cfg))

    def start_control(self, host: str = "127.0.0.1", port: int = 0) -> Tuple[str, int]:
        assert self._engine is not None
        return self._call(self._engine.start_control(host, port))

    def set_fault(self, route: Optional[str] = None, **kwargs: Any) -> Dict[str, Any]:
        assert self._engine is not None and self._loop is not None
        fut: asyncio.Future[Dict[str, Any]] = asyncio.run_coroutine_threadsafe(
            self._sync_in_loop(lambda: self._engine.set_fault(route=route, **kwargs)),
            self._loop,
        )
        return fut.result(timeout=10.0)

    def inject_rst(self, route: Optional[str] = None) -> Dict[str, Any]:
        assert self._engine is not None and self._loop is not None
        fut = asyncio.run_coroutine_threadsafe(
            self._sync_in_loop(lambda: self._engine.inject_rst(route=route)),
            self._loop,
        )
        return fut.result(timeout=10.0)

    def heal(self, route: Optional[str] = None) -> Dict[str, Any]:
        assert self._engine is not None and self._loop is not None
        fut = asyncio.run_coroutine_threadsafe(
            self._sync_in_loop(lambda: self._engine.heal(route=route)),
            self._loop,
        )
        return fut.result(timeout=10.0)

    def status(self) -> Dict[str, Any]:
        assert self._engine is not None and self._loop is not None
        fut = asyncio.run_coroutine_threadsafe(
            self._sync_in_loop(self._engine.status),
            self._loop,
        )
        return fut.result(timeout=10.0)

    async def _sync_in_loop(self, fn: Any) -> Any:
        return fn()

    def stop(self) -> None:
        if self._loop is not None and self._engine is not None and self._loop.is_running():
            try:
                self._call(self._engine.stop_all())
            except Exception:
                pass
            self._loop.call_soon_threadsafe(self._loop.stop)
        self._thread.join(timeout=5.0)


def _parse_host_port(spec: str) -> Tuple[str, int]:
    host, port_s = spec.rsplit(":", 1)
    return host, int(port_s)


def _parse_route_spec(spec: str) -> RouteConfig:
    # Format: [name=]listen_host:listen_port->target_host:target_port
    if "=" in spec:
        name, rest = spec.split("=", 1)
    else:
        name, rest = "default", spec
    listen_part, target_part = rest.split("->", 1)
    lh, lp = _parse_host_port(listen_part)
    th, tp = _parse_host_port(target_part)
    return RouteConfig(
        name=name,
        listen_host=lh,
        listen_port=lp,
        target_host=th,
        target_port=tp,
    )


async def _run_cli(args: argparse.Namespace) -> None:
    engine = ChaosProxyEngine()
    configs: List[RouteConfig] = []
    if args.route:
        for spec in args.route:
            configs.append(_parse_route_spec(spec))
    elif args.listen and args.target:
        lh, lp = _parse_host_port(args.listen)
        th, tp = _parse_host_port(args.target)
        configs.append(
            RouteConfig(
                name="default",
                listen_host=lh,
                listen_port=lp,
                target_host=th,
                target_port=tp,
            )
        )
    else:
        raise SystemExit("provide either --listen/--target or at least one --route")

    for cfg in configs:
        cfg.mode = args.mode
        cfg.delay_ms = args.delay_ms
        cfg.jitter_ms = args.jitter_ms
        cfg.rst_prob = args.rst_prob
        cfg.blackhole_drop_bytes = not args.blackhole_pause
        h, p = await engine.add_route(cfg)
        print(
            f"[chaos-proxy] route={cfg.name} listen={h}:{p} -> {cfg.target_host}:{cfg.target_port} mode={cfg.mode}",
            flush=True,
        )

    if args.control:
        ch, cp = _parse_host_port(args.control)
        bh, bp = await engine.start_control(ch, cp)
        print(f"[chaos-proxy] control=http://{bh}:{bp}", flush=True)

    stop_event = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGINT, signal.SIGTERM):
        try:
            loop.add_signal_handler(sig, stop_event.set)
        except NotImplementedError:
            pass

    bg_tasks: List[asyncio.Task[Any]] = []
    if args.rst_every_secs > 0:
        async def _rst_loop() -> None:
            while not stop_event.is_set():
                await asyncio.sleep(args.rst_every_secs)
                if not stop_event.is_set():
                    res = engine.inject_rst()
                    print(f"[chaos-proxy] periodic RST injected: {res['severed']} conns", flush=True)

        bg_tasks.append(asyncio.create_task(_rst_loop()))

    if args.inject_after > 0 and args.fault:
        async def _scheduled_fault() -> None:
            await asyncio.sleep(args.inject_after)
            if args.fault == "rst":
                engine.inject_rst()
                print("[chaos-proxy] scheduled RST injected", flush=True)
            elif args.fault in ("blackhole", "partition"):
                engine.set_fault(mode=args.fault)
                print(f"[chaos-proxy] scheduled fault={args.fault} active", flush=True)
                if args.fault_duration > 0:
                    await asyncio.sleep(args.fault_duration)
                    engine.heal()
                    print("[chaos-proxy] scheduled fault healed", flush=True)
            elif args.fault == "latency":
                engine.set_fault(delay_ms=args.delay_ms, jitter_ms=args.jitter_ms)
                print(
                    f"[chaos-proxy] scheduled latency={args.delay_ms}±{args.jitter_ms}ms active",
                    flush=True,
                )
                if args.fault_duration > 0:
                    await asyncio.sleep(args.fault_duration)
                    engine.heal()
                    print("[chaos-proxy] scheduled latency healed", flush=True)

        bg_tasks.append(asyncio.create_task(_scheduled_fault()))

    await stop_event.wait()
    for t in bg_tasks:
        t.cancel()
    await engine.stop_all()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--listen", help="listen host:port (single-route mode)")
    parser.add_argument("--target", help="target host:port (single-route mode)")
    parser.add_argument(
        "--route",
        action="append",
        help="repeatable route spec: [name=]listen_host:port->target_host:port",
    )
    parser.add_argument("--control", help="HTTP/JSON control listen host:port")
    parser.add_argument("--mode", choices=["normal", "blackhole", "partition"], default="normal")
    parser.add_argument("--delay-ms", type=float, default=0.0)
    parser.add_argument("--jitter-ms", type=float, default=0.0)
    parser.add_argument("--rst-prob", type=float, default=0.0)
    parser.add_argument("--rst-every-secs", type=float, default=0.0)
    parser.add_argument(
        "--blackhole-pause",
        action="store_true",
        help="in blackhole mode, stall forwarding instead of silently discarding bytes",
    )
    parser.add_argument("--inject-after", type=float, default=0.0)
    parser.add_argument(
        "--fault",
        choices=["blackhole", "partition", "rst", "latency"],
        help="timer-scheduled fault after --inject-after seconds",
    )
    parser.add_argument("--fault-duration", type=float, default=0.0)
    args = parser.parse_args()
    try:
        asyncio.run(_run_cli(args))
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()

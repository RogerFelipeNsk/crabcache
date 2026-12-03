#!/usr/bin/env python3
"""Multi-node long-duration soak & distributed chaos orchestrator for CrabCache.

Scenarios:
  1. Rolling Chaos in 6-node Cluster (3P + 3R): mixed 6-type + EVALSHA + multi-tenant
     ACL load, rotating SIGKILL on primaries, automatic failover, dead node restart
     as replica, re-convergence of cluster_state:ok, WAIT 1 durability, RSS tracking.
  2. Network Partition & Partial/Full Resync (Primary <-> Replica via TCP chaos proxy):
     latency/jitter, short partition -> partial resync (+CONTINUE), abrupt RST bursts,
     long partition overflowing --repl-backlog-size -> forkless .crab + CrabPack full
     resync (+FULLRESYNC) and 100% key integrity.
  3. Persistence + Compaction + Crash Loop: BGSAVE + WAL (appendfsync everysec) +
     BGREWRITEAOF + repeated SIGKILL under active 6-type write load -> restart and
     zero .crab/WAL corruption verification.

Outputs structured `summary.json` and `REPORT.md` in `--out-dir` and exits 0 only on
strict PASS across all enabled scenarios.
"""
from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass, field
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from typing import Any, Callable, Dict, List, Optional, Set, Tuple

CHAOS_DIR = Path(__file__).resolve().parent
REPO_ROOT = CHAOS_DIR.parents[1]
if str(CHAOS_DIR) not in sys.path:
    sys.path.insert(0, str(CHAOS_DIR))

from net_chaos_proxy import ChaosProxyManager  # noqa: E402


# ---------------------------------------------------------------------------
# RESP2 Client & Cluster Router (stdlib only)
# ---------------------------------------------------------------------------


class RespError(RuntimeError):
    pass


def encode_cmd(args: Tuple[Any, ...]) -> bytes:
    parts: List[bytes] = [f"*{len(args)}\r\n".encode("ascii")]
    for a in args:
        b = a if isinstance(a, (bytes, bytearray)) else str(a).encode("utf-8")
        parts.append(f"${len(b)}\r\n".encode("ascii"))
        parts.append(bytes(b))
        parts.append(b"\r\n")
    return b"".join(parts)


def read_resp(stream: Any) -> Any:
    line = stream.readline()
    if not line.endswith(b"\r\n"):
        raise ConnectionError("truncated RESP header / EOF")
    kind, body = line[:1], line[1:-2]
    if kind == b"-":
        raise RespError(body.decode("utf-8", errors="replace"))
    if kind == b"+":
        return body.decode("utf-8", errors="replace")
    if kind == b":":
        return int(body)
    if kind == b"$":
        n = int(body)
        if n == -1:
            return None
        val = stream.read(n)
        crlf = stream.read(2)
        if len(val) != n or crlf != b"\r\n":
            raise ConnectionError("truncated RESP bulk")
        return val
    if kind == b"=":
        n = int(body)
        val = stream.read(n)
        crlf = stream.read(2)
        if len(val) != n or crlf != b"\r\n":
            raise ConnectionError("truncated RESP verbatim")
        # Strip 4-byte format prefix like b"txt:"
        return val[4:] if len(val) >= 4 and val[3:4] == b":" else val
    if kind == b"*":
        n = int(body)
        if n == -1:
            return None
        return [read_resp(stream) for _ in range(n)]
    if kind == b"%":
        n = int(body)
        out: Dict[Any, Any] = {}
        for _ in range(n):
            k = read_resp(stream)
            v = read_resp(stream)
            out[k] = v
        return out
    raise RespError(f"unsupported RESP prefix: {line!r}")


def b2s(v: Any) -> str:
    if isinstance(v, (bytes, bytearray)):
        return v.decode("utf-8", errors="replace")
    return str(v)


class RespClient:
    def __init__(
        self,
        host: str,
        port: int,
        *,
        timeout: float = 5.0,
        auth: Optional[Tuple[Optional[str], str]] = None,
    ) -> None:
        self.host = host
        self.port = port
        self.timeout = timeout
        self.auth = auth
        self.sock: Optional[socket.socket] = None
        self.file: Any = None
        self._connect()

    def _connect(self) -> None:
        self.close()
        sock = socket.create_connection((self.host, self.port), timeout=self.timeout)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.settimeout(self.timeout)
        self.sock = sock
        self.file = sock.makefile("rb")
        if self.auth is not None:
            user, pwd = self.auth
            if user:
                res = self.cmd("AUTH", user, pwd)
            else:
                res = self.cmd("AUTH", pwd)
            if res != "OK":
                raise RespError(f"AUTH failed: {res!r}")

    def close(self) -> None:
        if self.file is not None:
            try:
                self.file.close()
            except Exception:
                pass
            self.file = None
        if self.sock is not None:
            try:
                self.sock.close()
            except Exception:
                pass
            self.sock = None

    def __enter__(self) -> "RespClient":
        return self

    def __exit__(self, *args: Any) -> None:
        self.close()

    def cmd(self, *args: Any) -> Any:
        if self.sock is None:
            self._connect()
        assert self.sock is not None
        self.sock.sendall(encode_cmd(args))
        return read_resp(self.file)

    def cmd_retry(self, *args: Any, retries: int = 2) -> Any:
        last_err: Optional[Exception] = None
        for _ in range(retries + 1):
            try:
                return self.cmd(*args)
            except (OSError, ConnectionError) as exc:
                last_err = exc
                self._connect()
        assert last_err is not None
        raise last_err


def parse_info_kv(raw: Any) -> Dict[str, str]:
    text = b2s(raw)
    out: Dict[str, str] = {}
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#") or ":" not in line:
            continue
        k, v = line.split(":", 1)
        out[k.strip()] = v.strip()
    return out


# CRC16-CCITT (XMODEM) matching Redis/CrabCache key_slot()
def _crc16_ccitt(data: bytes) -> int:
    crc = 0
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            if crc & 0x8000:
                crc = ((crc << 1) ^ 0x1021) & 0xFFFF
            else:
                crc = (crc << 1) & 0xFFFF
    return crc


def key_slot(key: bytes | str) -> int:
    kb = key.encode("utf-8") if isinstance(key, str) else key
    s = kb.find(b"{")
    if s != -1:
        e = kb.find(b"}", s + 1)
        if e != -1 and e > s + 1:
            kb = kb[s + 1 : e]
    return _crc16_ccitt(kb) & 16383


class ClusterClient:
    """Thread-local or single-threaded cluster-aware client following MOVED/ASK/NOSCRIPT."""

    def __init__(
        self,
        seed_addrs: List[Tuple[str, int]],
        *,
        auth: Optional[Tuple[Optional[str], str]] = None,
        scripts: Optional[Dict[str, str]] = None,
        timeout: float = 5.0,
    ) -> None:
        self.seed_addrs = list(seed_addrs)
        self.auth = auth
        self.scripts = dict(scripts or {})
        self.timeout = timeout
        self.conns: Dict[Tuple[str, int], RespClient] = {}
        self.slot_map: Dict[int, Tuple[str, int]] = {}
        self.moved_count = 0
        self.ask_count = 0
        self.noscript_reloads = 0

    def close(self) -> None:
        for c in self.conns.values():
            c.close()
        self.conns.clear()

    def update_seeds(self, addrs: List[Tuple[str, int]]) -> None:
        self.seed_addrs = list(addrs)

    def _conn(self, addr: Tuple[str, int]) -> RespClient:
        c = self.conns.get(addr)
        if c is None:
            c = RespClient(addr[0], addr[1], timeout=self.timeout, auth=self.auth)
            self.conns[addr] = c
        return c

    def _drop_conn(self, addr: Tuple[str, int]) -> None:
        c = self.conns.pop(addr, None)
        if c is not None:
            c.close()

    def refresh_slots(self) -> None:
        for addr in list(self.seed_addrs):
            try:
                slots_res = self._conn(addr).cmd("CLUSTER", "SLOTS")
                new_map: Dict[int, Tuple[str, int]] = {}
                for entry in slots_res:
                    start, end, master = int(entry[0]), int(entry[1]), entry[2]
                    m_addr = (b2s(master[0]), int(master[1]))
                    for s in range(start, end + 1):
                        new_map[s] = m_addr
                if new_map:
                    self.slot_map = new_map
                    return
            except Exception:
                self._drop_conn(addr)

    def exec_key(self, key: Optional[str], *args: Any, max_attempts: int = 24) -> Any:
        slot = key_slot(key) if key is not None else None
        target = self.slot_map.get(slot) if slot is not None else None
        if target is None:
            target = random.choice(self.seed_addrs)
        asking = False
        last_exc: Optional[Exception] = None

        for attempt in range(max_attempts):
            try:
                conn = self._conn(target)
                if asking:
                    conn.cmd("ASKING")
                    asking = False
                return conn.cmd(*args)
            except RespError as err:
                msg = str(err)
                last_exc = err
                upper = msg.upper()
                if upper.startswith("MOVED "):
                    parts = msg.split()
                    _, slot_s, hostport = parts[0], parts[1], parts[2]
                    h, p_s = hostport.rsplit(":", 1)
                    target = (h, int(p_s))
                    self.slot_map[int(slot_s)] = target
                    self.moved_count += 1
                    continue
                if upper.startswith("ASK "):
                    parts = msg.split()
                    _, _slot_s, hostport = parts[0], parts[1], parts[2]
                    h, p_s = hostport.rsplit(":", 1)
                    target = (h, int(p_s))
                    asking = True
                    self.ask_count += 1
                    continue
                if upper.startswith("NOSCRIPT") and args and str(args[0]).upper() == "EVALSHA":
                    sha = b2s(args[1])
                    if sha in self.scripts:
                        self._conn(target).cmd("SCRIPT", "LOAD", self.scripts[sha])
                        self.noscript_reloads += 1
                        continue
                    raise
                if "CLUSTERDOWN" in upper or "TRYAGAIN" in upper:
                    time.sleep(0.08)
                    self.refresh_slots()
                    target = (
                        self.slot_map.get(slot)
                        if slot is not None
                        else None
                    ) or random.choice(self.seed_addrs)
                    continue
                raise
            except (OSError, ConnectionError) as exc:
                last_exc = exc
                self._drop_conn(target)
                time.sleep(min(0.15, 0.03 * (attempt + 1)))
                self.refresh_slots()
                # Pick a different seed or updated slot owner.
                new_target = self.slot_map.get(slot) if slot is not None else None
                if new_target is None or new_target == target:
                    candidates = [a for a in self.seed_addrs if a != target]
                    target = random.choice(candidates) if candidates else target
                else:
                    target = new_target
                continue

        raise RuntimeError(f"cluster exec failed after {max_attempts} attempts: {last_exc}")


# ---------------------------------------------------------------------------
# Process & RSS Helpers
# ---------------------------------------------------------------------------


def alloc_free_port_pair(avoid: Optional[Set[int]] = None) -> Tuple[int, int]:
    """Allocate two free localhost TCP ports (client_port, bus_port)."""
    avoid = avoid or set()
    for _ in range(100):
        s1 = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s2 = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            s1.bind(("127.0.0.1", 0))
            s2.bind(("127.0.0.1", 0))
            p1 = s1.getsockname()[1]
            p2 = s2.getsockname()[1]
            if p1 != p2 and p1 not in avoid and p2 not in avoid:
                return p1, p2
        finally:
            s1.close()
            s2.close()
    raise RuntimeError("unable to allocate free port pair")


def sample_os_rss_kb(pid: int) -> Optional[int]:
    """Read resident set size in KiB on Linux (/proc) or macOS (ps)."""
    proc_status = Path(f"/proc/{pid}/status")
    if proc_status.exists():
        try:
            for line in proc_status.read_text(encoding="utf-8", errors="ignore").splitlines():
                if line.startswith("VmRSS:"):
                    parts = line.split()
                    if len(parts) >= 2:
                        return int(parts[1])
        except Exception:
            pass
    try:
        out = subprocess.check_output(
            ["ps", "-o", "rss=", "-p", str(pid)],
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=2.0,
        ).strip()
        if out:
            return int(out)
    except Exception:
        pass
    return None


@dataclass
class RssSample:
    t_rel_s: float
    node: str
    pid: int
    os_rss_kb: int
    info_rss_bytes: Optional[int] = None
    used_memory_bytes: Optional[int] = None


class CrabNode:
    def __init__(
        self,
        name: str,
        binary: Path,
        workdir: Path,
        extra_flags: List[str],
        *,
        cluster: bool = False,
        port: Optional[int] = None,
        bus_port: Optional[int] = None,
    ) -> None:
        self.name = name
        self.binary = binary
        self.workdir = workdir
        self.extra_flags = list(extra_flags)
        self.cluster = cluster
        if port is None or bus_port is None:
            p, bp = alloc_free_port_pair()
            self.port = port or p
            self.bus_port = bus_port or bp
        else:
            self.port = port
            self.bus_port = bus_port
        self.proc: Optional[subprocess.Popen[bytes]] = None
        self.log_file: Any = None
        self.log_path = self.workdir / f"{self.name}.log"

    @property
    def addr(self) -> Tuple[str, int]:
        return ("127.0.0.1", self.port)

    def start(self, *, fresh_ports: bool = False) -> None:
        if fresh_ports:
            self.port, self.bus_port = alloc_free_port_pair()
        self.workdir.mkdir(parents=True, exist_ok=True)
        cmd = [
            str(self.binary),
            "--bind",
            "127.0.0.1",
            "--port",
            str(self.port),
            "--threads",
            "2",
            "--shards",
            "16",
        ]
        if self.cluster:
            cmd.extend(["--cluster-enabled", "true", "--cluster-bus-port", str(self.bus_port)])
        cmd.extend(self.extra_flags)

        self.log_file = open(self.log_path, "ab")
        self.proc = subprocess.Popen(
            cmd,
            cwd=str(self.workdir),
            stdout=self.log_file,
            stderr=subprocess.STDOUT,
        )
        self.wait_ready(timeout=15.0)

    def wait_ready(self, timeout: float = 15.0) -> None:
        deadline = time.monotonic() + timeout
        last_err: Optional[Exception] = None
        while time.monotonic() < deadline:
            if self.proc is not None and self.proc.poll() is not None:
                tail = ""
                try:
                    tail = self.log_path.read_text(encoding="utf-8", errors="replace")[-1200:]
                except Exception:
                    pass
                raise RuntimeError(
                    f"node {self.name} exited early rc={self.proc.returncode}:\n{tail}"
                )
            try:
                with RespClient("127.0.0.1", self.port, timeout=1.0) as c:
                    if c.cmd("PING") == "PONG":
                        return
            except Exception as exc:
                last_err = exc
                time.sleep(0.05)
        raise RuntimeError(f"node {self.name} did not become ready on {self.port}: {last_err}")

    def sigkill(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            os.kill(self.proc.pid, signal.SIGKILL)
            self.proc.wait(timeout=5.0)
        if self.log_file is not None:
            try:
                self.log_file.close()
            except Exception:
                pass
            self.log_file = None

    def stop(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            try:
                self.proc.terminate()
                self.proc.wait(timeout=5.0)
            except Exception:
                try:
                    os.kill(self.proc.pid, signal.SIGKILL)
                    self.proc.wait(timeout=5.0)
                except Exception:
                    pass
        self.proc = None
        if self.log_file is not None:
            try:
                self.log_file.close()
            except Exception:
                pass
            self.log_file = None

    def client(
        self, auth: Optional[Tuple[Optional[str], str]] = None, timeout: float = 5.0
    ) -> RespClient:
        return RespClient("127.0.0.1", self.port, timeout=timeout, auth=auth)

    def sample_rss(self, t_rel_s: float) -> Optional[RssSample]:
        if self.proc is None or self.proc.poll() is not None:
            return None
        os_kb = sample_os_rss_kb(self.proc.pid)
        if os_kb is None:
            return None
        info_rss = None
        used_mem = None
        try:
            with self.client(timeout=1.0) as c:
                mem = parse_info_kv(c.cmd("INFO", "memory"))
                if "used_memory_rss" in mem:
                    info_rss = int(mem["used_memory_rss"])
                if "used_memory" in mem:
                    used_mem = int(mem["used_memory"])
        except Exception:
            pass
        return RssSample(
            t_rel_s=round(t_rel_s, 2),
            node=self.name,
            pid=self.proc.pid,
            os_rss_kb=os_kb,
            info_rss_bytes=info_rss,
            used_memory_bytes=used_mem,
        )


def wait_until(timeout: float, pred: Callable[[], bool], desc: str, interval: float = 0.05) -> None:
    deadline = time.monotonic() + timeout
    last_exc: Optional[Exception] = None
    while time.monotonic() < deadline:
        try:
            if pred():
                return
            last_exc = None
        except Exception as exc:
            last_exc = exc
        time.sleep(interval)
    if last_exc is not None:
        raise AssertionError(f"timeout waiting for {desc} ({timeout}s); last error: {last_exc}")
    raise AssertionError(f"timeout waiting for {desc} ({timeout}s)")


def make_tagged_payload(tag: str, seq: int, size: int = 96) -> bytes:
    """Self-verifying CRC32 payload so any torn/corrupted read is immediately detected."""
    prefix = f"v1:{tag}:{seq}:".encode("ascii")
    pad_len = max(8, size - len(prefix) - 9)
    body = prefix + (b"x" * pad_len)
    crc = zlib.crc32(body) & 0xFFFFFFFF
    return body + f":{crc:08x}".encode("ascii")


def verify_tagged_payload(raw: bytes) -> bool:
    if not raw.startswith(b"v1:") or len(raw) < 12:
        return False
    idx = raw.rfind(b":")
    if idx == -1:
        return False
    body, crc_hex = raw[:idx], raw[idx + 1 :]
    if len(crc_hex) != 8:
        return False
    try:
        expected = int(crc_hex.decode("ascii"), 16)
    except ValueError:
        return False
    return (zlib.crc32(body) & 0xFFFFFFFF) == expected


def make_session_json(i: int) -> bytes:
    return (
        json.dumps(
            {
                "user_id": i,
                "email": f"user{i}@example.com",
                "roles": ["user", "editor"],
                "locale": "pt-BR",
                "theme": "dark" if i % 2 else "light",
                "cart": [{"sku": f"SKU-{i % 100}", "qty": 1 + (i % 4)}],
                "csrf": hashlib.sha256(str(i).encode()).hexdigest()[:32],
            },
            separators=(",", ":"),
        ).encode("utf-8")
        + b"\x00\xff\r\n"
    )


LUA_COUNTER_SCRIPT = """
local cur = tonumber(redis.call('GET', KEYS[1]) or '0') + tonumber(ARGV[1])
redis.call('SET', KEYS[1], tostring(cur))
redis.call('HSET', KEYS[2], 'last', tostring(cur), 'tag', ARGV[2])
return cur
""".strip()
LUA_COUNTER_SHA1 = hashlib.sha1(LUA_COUNTER_SCRIPT.encode("utf-8")).hexdigest()


# ---------------------------------------------------------------------------
# Binary Discovery
# ---------------------------------------------------------------------------


def resolve_binary(explicit: Optional[str], skip_build: bool) -> Path:
    if explicit:
        p = Path(explicit).resolve()
        if not p.exists():
            raise FileNotFoundError(f"binary not found: {p}")
        return p
    rel = REPO_ROOT / "target" / "release" / "crabcache"
    if not skip_build:
        print("[hardening] building release binary (`cargo build --release`)...", flush=True)
        subprocess.run(["cargo", "build", "--release"], cwd=str(REPO_ROOT), check=True)
    if not rel.exists():
        raise FileNotFoundError(f"release binary missing at {rel}; remove --skip-build")
    return rel


# ---------------------------------------------------------------------------
# Scenario 1: Rolling Chaos in 6-Node Cluster (3P + 3R)
# ---------------------------------------------------------------------------


def configure_node_acls_and_lua(node: CrabNode) -> None:
    with node.client() as c:
        assert (
            c.cmd(
                "ACL",
                "SETUSER",
                "tenant_a",
                "on",
                ">passA",
                "~tenant_a:*",
                "+@all",
                "-flushall",
                "-flushdb",
                "-acl",
                "-config",
            )
            == "OK"
        )
        assert (
            c.cmd(
                "ACL",
                "SETUSER",
                "tenant_b",
                "on",
                ">passB",
                "~tenant_b:*",
                "+@all",
                "-flushall",
                "-flushdb",
                "-acl",
                "-config",
            )
            == "OK"
        )
        assert (
            c.cmd("ACL", "SETUSER", "ro_user", "on", ">passR", "~*", "+@read", "-@write") == "OK"
        )
        sha = b2s(c.cmd("SCRIPT", "LOAD", LUA_COUNTER_SCRIPT))
        assert sha == LUA_COUNTER_SHA1, f"unexpected script sha {sha} != {LUA_COUNTER_SHA1}"


def find_tags_per_shard(ranges: List[Tuple[int, int]]) -> List[str]:
    found: List[Optional[str]] = [None] * len(ranges)
    i = 0
    while any(x is None for x in found):
        tag = f"sh{i}"
        slot = key_slot(f"{{{tag}}}")
        for idx, (s, e) in enumerate(ranges):
            if found[idx] is None and s <= slot <= e:
                found[idx] = tag
                break
        i += 1
    return [t for t in found if t is not None]


def run_scenario_1(
    binary: Path,
    workdir: Path,
    duration_s: float,
    rounds: int,
) -> Dict[str, Any]:
    print(
        f"\n=== Scenario 1: Rolling Chaos 6-Node Cluster (3P + 3R) rounds={rounds} target={duration_s:.0f}s ===",
        flush=True,
    )
    t0 = time.monotonic()
    sdir = workdir / "scenario1"
    sdir.mkdir(parents=True, exist_ok=True)
    node_timeout_ms = 1000
    slot_ranges = [(0, 5460), (5461, 10922), (10923, 16383)]
    shard_tags = find_tags_per_shard(slot_ranges)

    nodes: List[CrabNode] = [
        CrabNode(
            f"n{i}",
            binary,
            sdir / f"n{i}",
            ["--cluster-node-timeout", str(node_timeout_ms)],
            cluster=True,
        )
        for i in range(6)
    ]

    rss_samples: List[RssSample] = []
    stop_flag = threading.Event()
    ops_lock = threading.Lock()
    ops_counts: Dict[str, int] = {
        "string": 0,
        "hash": 0,
        "list": 0,
        "set": 0,
        "zset": 0,
        "stream": 0,
        "xack": 0,
        "evalsha": 0,
        "wait1_acked": 0,
        "errors_nonfatal": 0,
    }
    # Keys whose integrity we always verify for non-corruption (bg keys written by workers)
    active_bg_keys: Dict[str, Tuple[str, str]] = {}  # key -> (tenant, kind)
    bg_keys_lock = threading.Lock()
    # Ground-truth ledger of WAIT 1-acked keys across all 6 types + lua
    acked_truth: Dict[str, Tuple[str, str, Any]] = {}  # key -> (tenant, kind, expected)
    failover_times_ms: List[float] = []
    round_reports: List[Dict[str, Any]] = []

    def sample_all_rss() -> None:
        rel = time.monotonic() - t0
        for n in nodes:
            s = n.sample_rss(rel)
            if s is not None:
                rss_samples.append(s)

    try:
        for n in nodes:
            n.start()
            configure_node_acls_and_lua(n)

        # Bootstrap cluster: N0, N1, N2 primaries; N3->N0, N4->N1, N5->N2 replicas.
        with nodes[0].client() as c0:
            for n in nodes[1:]:
                assert c0.cmd("CLUSTER", "MEET", "127.0.0.1", n.port, n.bus_port) == "OK"
        for idx, (s, e) in enumerate(slot_ranges):
            with nodes[idx].client() as cp:
                assert cp.cmd("CLUSTER", "ADDSLOTSRANGE", s, e) == "OK"

        def all_know_6() -> bool:
            for n in nodes:
                with n.client() as cn:
                    info = parse_info_kv(cn.cmd("CLUSTER", "INFO"))
                    if int(info.get("cluster_known_nodes", "0")) != 6:
                        return False
                    if info.get("cluster_state") != "ok":
                        return False
            return True

        wait_until(15.0, all_know_6, "initial 6-node cluster convergence")

        primary_ids: List[str] = []
        for idx in range(3):
            with nodes[idx].client() as cp:
                primary_ids.append(b2s(cp.cmd("CLUSTER", "MYID")))
        for r_offset in range(3):
            with nodes[3 + r_offset].client() as cr:
                assert cr.cmd("CLUSTER", "REPLICATE", primary_ids[r_offset]) == "OK"

        def all_replicas_up() -> bool:
            for idx in range(3):
                with nodes[idx].client() as cp:
                    if int(parse_info_kv(cp.cmd("INFO", "replication"))["connected_slaves"]) != 1:
                        return False
                with nodes[3 + idx].client() as cr:
                    ri = parse_info_kv(cr.cmd("INFO", "replication"))
                    if ri.get("role") != "slave" or ri.get("master_link_status") != "up":
                        return False
            return True

        wait_until(15.0, all_replicas_up, "all 3 replicas synced")

        # Validate multi-tenant ACL isolation on cluster nodes.
        with nodes[0].client(auth=("tenant_a", "passA")) as ca:
            try:
                ca.cmd("SET", f"tenant_b:{{{shard_tags[0]}}}:forbidden", "x")
                raise AssertionError("tenant_a wrote to tenant_b keyspace!")
            except RespError as err:
                assert "NOPERM" in str(err), f"expected NOPERM, got {err}"
        with nodes[0].client(auth=("ro_user", "passR")) as cro:
            try:
                cro.cmd("SET", f"tenant_a:{{{shard_tags[0]}}}:ro_forbidden", "x")
                raise AssertionError("ro_user executed SET!")
            except RespError as err:
                assert "NOPERM" in str(err), f"expected NOPERM, got {err}"

        sample_all_rss()

        # Background mixed workload workers (tenant_a and tenant_b).
        worker_errors: List[str] = []

        def bg_worker(worker_id: int, tenant: str, pwd: str) -> None:
            router = ClusterClient(
                [n.addr for n in nodes],
                auth=(tenant, pwd),
                scripts={LUA_COUNTER_SHA1: LUA_COUNTER_SCRIPT},
                timeout=3.0,
            )
            router.refresh_slots()
            seq = 0
            rng = random.Random(1000 + worker_id)
            stream_groups_created: Set[str] = set()
            try:
                while not stop_flag.is_set():
                    seq += 1
                    shard_idx = seq % 3
                    tag = shard_tags[shard_idx]
                    bucket = seq % 20
                    op_kind = rng.choice(["string", "hash", "list", "set", "zset", "stream", "evalsha"])
                    try:
                        if op_kind == "string":
                            k = f"{tenant}:{{{tag}}}:str:{worker_id}:{bucket}"
                            val = make_tagged_payload(f"{tenant}:{seq}", seq, 128)
                            router.exec_key(k, "SET", k, val)
                            got = router.exec_key(k, "GET", k)
                            if got is not None and not verify_tagged_payload(got):
                                worker_errors.append(f"corrupt string read on {k}")
                            with bg_keys_lock:
                                active_bg_keys[k] = (tenant, "string")
                        elif op_kind == "hash":
                            k = f"{tenant}:{{{tag}}}:hash:{worker_id}:{bucket}"
                            val = make_tagged_payload(f"h:{seq}", seq, 80)
                            router.exec_key(k, "HSET", k, "f1", val, "seq", str(seq))
                            with bg_keys_lock:
                                active_bg_keys[k] = (tenant, "hash")
                        elif op_kind == "list":
                            k = f"{tenant}:{{{tag}}}:list:{worker_id}:{bucket}"
                            val = make_tagged_payload(f"l:{seq}", seq, 64)
                            router.exec_key(k, "RPUSH", k, val)
                            router.exec_key(k, "LTRIM", k, -16, -1)
                            with bg_keys_lock:
                                active_bg_keys[k] = (tenant, "list")
                        elif op_kind == "set":
                            k = f"{tenant}:{{{tag}}}:set:{worker_id}:{bucket}"
                            val = make_tagged_payload(f"s:{seq}", seq % 8, 48)
                            router.exec_key(k, "SADD", k, val)
                            with bg_keys_lock:
                                active_bg_keys[k] = (tenant, "set")
                        elif op_kind == "zset":
                            k = f"{tenant}:{{{tag}}}:zset:{worker_id}:{bucket}"
                            m = make_tagged_payload(f"z:{seq}", seq % 8, 48)
                            router.exec_key(k, "ZADD", k, str(float(seq % 100)), m)
                            with bg_keys_lock:
                                active_bg_keys[k] = (tenant, "zset")
                        elif op_kind == "stream":
                            k = f"{tenant}:{{{tag}}}:stream:{worker_id}:{bucket % 4}"
                            if k not in stream_groups_created:
                                try:
                                    router.exec_key(k, "XGROUP", "CREATE", k, "wg", "0", "MKSTREAM")
                                except RespError as ge:
                                    if "BUSYGROUP" not in str(ge):
                                        raise
                                stream_groups_created.add(k)
                            val = make_tagged_payload(f"st:{seq}", seq, 64)
                            router.exec_key(k, "XADD", k, "MAXLEN", "~", "64", "*", "p", val)
                            try:
                                read_res = router.exec_key(
                                    k,
                                    "XREADGROUP",
                                    "GROUP",
                                    "wg",
                                    f"c{worker_id}",
                                    "COUNT",
                                    "4",
                                    "STREAMS",
                                    k,
                                    ">",
                                )
                                if read_res:
                                    for _sname, entries in read_res:
                                        ids = [e[0] for e in entries]
                                        if ids:
                                            router.exec_key(k, "XACK", k, "wg", *ids)
                                            with ops_lock:
                                                ops_counts["xack"] += len(ids)
                            except RespError as se:
                                if "NOGROUP" in str(se):
                                    stream_groups_created.discard(k)
                                else:
                                    raise
                            with bg_keys_lock:
                                active_bg_keys[k] = (tenant, "stream")
                        elif op_kind == "evalsha":
                            k1 = f"{tenant}:{{{tag}}}:lua_v:{worker_id}:{bucket % 4}"
                            k2 = f"{tenant}:{{{tag}}}:lua_m:{worker_id}:{bucket % 4}"
                            res = router.exec_key(
                                k1, "EVALSHA", LUA_COUNTER_SHA1, 2, k1, k2, 1, f"w{worker_id}"
                            )
                            if not isinstance(res, int) or res <= 0:
                                worker_errors.append(f"unexpected EVALSHA result {res!r}")
                            with bg_keys_lock:
                                active_bg_keys[k1] = (tenant, "int_str")
                                active_bg_keys[k2] = (tenant, "lua_hash")

                        with ops_lock:
                            ops_counts[op_kind] += 1
                    except Exception:
                        with ops_lock:
                            ops_counts["errors_nonfatal"] += 1
                        time.sleep(0.02)
            finally:
                router.close()

        workers = [
            threading.Thread(target=bg_worker, args=(0, "tenant_a", "passA"), daemon=True),
            threading.Thread(target=bg_worker, args=(1, "tenant_b", "passB"), daemon=True),
        ]
        for w in workers:
            w.start()

        # Helper to discover current (primary_node, replica_node) for each shard [0..2]
        def discover_shard_nodes() -> Dict[int, Tuple[CrabNode, Optional[CrabNode]]]:
            port_to_node = {n.port: n for n in nodes if n.proc is not None and n.proc.poll() is None}
            slots_info = None
            for n in port_to_node.values():
                try:
                    with n.client(timeout=2.0) as c:
                        slots_info = c.cmd("CLUSTER", "SLOTS")
                        break
                except Exception:
                    continue
            if not slots_info:
                raise RuntimeError("failed to query CLUSTER SLOTS")
            mapping: Dict[int, Tuple[CrabNode, Optional[CrabNode]]] = {}
            for entry in slots_info:
                start_slot = int(entry[0])
                m_port = int(entry[2][1])
                rep_node = None
                if len(entry) > 3:
                    r_port = int(entry[3][1])
                    rep_node = port_to_node.get(r_port)
                for s_idx, (rs, re) in enumerate(slot_ranges):
                    if rs <= start_slot <= re and m_port in port_to_node:
                        mapping[s_idx] = (port_to_node[m_port], rep_node)
            return mapping

        def write_wait1_checkpoints(round_idx: int) -> int:
            """Write WAIT 1-acked multi-type keys on every shard and record ground truth."""
            shard_map = discover_shard_nodes()
            written = 0
            for s_idx in range(3):
                p_node, _ = shard_map[s_idx]
                tag = shard_tags[s_idx]
                tenant = "tenant_a" if (s_idx + round_idx) % 2 == 0 else "tenant_b"
                pwd = "passA" if tenant == "tenant_a" else "passB"
                with p_node.client(auth=(tenant, pwd), timeout=5.0) as c:
                    # String
                    ks = f"{tenant}:{{{tag}}}:ack_str:r{round_idx}"
                    vs = make_tagged_payload(f"ack_s_{round_idx}", round_idx + 1, 100)
                    c.cmd("SET", ks, vs)
                    # Hash
                    kh = f"{tenant}:{{{tag}}}:ack_hash:r{round_idx}"
                    vh1 = make_tagged_payload(f"ack_h1_{round_idx}", round_idx + 1, 64)
                    c.cmd("HSET", kh, "field1", vh1, "round", str(round_idx))
                    # List
                    kl = f"{tenant}:{{{tag}}}:ack_list:r{round_idx}"
                    vl1 = make_tagged_payload(f"ack_l1_{round_idx}", round_idx + 1, 48)
                    vl2 = make_tagged_payload(f"ack_l2_{round_idx}", round_idx + 2, 48)
                    c.cmd("RPUSH", kl, vl1, vl2)
                    # Set
                    kse = f"{tenant}:{{{tag}}}:ack_set:r{round_idx}"
                    vse1 = make_tagged_payload(f"ack_se1_{round_idx}", round_idx + 1, 40)
                    vse2 = make_tagged_payload(f"ack_se2_{round_idx}", round_idx + 2, 40)
                    c.cmd("SADD", kse, vse1, vse2)
                    # ZSet
                    kz = f"{tenant}:{{{tag}}}:ack_zset:r{round_idx}"
                    vz1 = make_tagged_payload(f"ack_z1_{round_idx}", round_idx + 1, 40)
                    c.cmd("ZADD", kz, "12.5", vz1)
                    # Stream + XGROUP + XREADGROUP + XACK
                    kst = f"{tenant}:{{{tag}}}:ack_stream:r{round_idx}"
                    c.cmd("XGROUP", "CREATE", kst, "ackg", "0", "MKSTREAM")
                    vst1 = make_tagged_payload(f"ack_st1_{round_idx}", round_idx + 1, 48)
                    xid1 = b2s(c.cmd("XADD", kst, "*", "payload", vst1))
                    rg_res = c.cmd(
                        "XREADGROUP", "GROUP", "ackg", "c_ack", "COUNT", "1", "STREAMS", kst, ">"
                    )
                    if rg_res and rg_res[0][1]:
                        assert c.cmd("XACK", kst, "ackg", xid1) == 1
                    # Lua EVALSHA
                    klua = f"{tenant}:{{{tag}}}:ack_lua:r{round_idx}"
                    kluam = f"{tenant}:{{{tag}}}:ack_luam:r{round_idx}"
                    c.cmd("EVALSHA", LUA_COUNTER_SHA1, 2, klua, kluam, 7, f"r{round_idx}")

                    acked = c.cmd("WAIT", 1, 5000)
                    if acked >= 1:
                        acked_truth[ks] = (tenant, "string", vs)
                        acked_truth[kh] = (tenant, "hash", {"field1": vh1, "round": str(round_idx).encode()})
                        acked_truth[kl] = (tenant, "list", [vl1, vl2])
                        acked_truth[kse] = (tenant, "set", {vse1, vse2})
                        acked_truth[kz] = (tenant, "zset", [(vz1, 12.5)])
                        acked_truth[kst] = (tenant, "stream", [(xid1, vst1)])
                        acked_truth[klua] = (tenant, "int_str", b"7")
                        with ops_lock:
                            ops_counts["wait1_acked"] += 7
                        written += 7
            return written

        def verify_round_invariants(round_idx: int) -> Dict[str, Any]:
            # 1. cluster_state:ok across all 6 nodes
            for n in nodes:
                with n.client(timeout=3.0) as cn:
                    ci = parse_info_kv(cn.cmd("CLUSTER", "INFO"))
                    if ci.get("cluster_state") != "ok":
                        raise AssertionError(f"round {round_idx}: {n.name} cluster_state={ci.get('cluster_state')}")
                    if int(ci.get("cluster_slots_fail", "1")) != 0:
                        raise AssertionError(f"round {round_idx}: {n.name} slots_fail={ci.get('cluster_slots_fail')}")

            # 2. Verify 100% of WAIT 1-acked keys across all types
            routers = {
                "tenant_a": ClusterClient([n.addr for n in nodes], auth=("tenant_a", "passA"), timeout=5.0),
                "tenant_b": ClusterClient([n.addr for n in nodes], auth=("tenant_b", "passB"), timeout=5.0),
            }
            for r in routers.values():
                r.refresh_slots()
            acked_lost = 0
            corrupted = 0
            try:
                for k, (tenant, kind, expected) in acked_truth.items():
                    rc = routers[tenant]
                    if kind == "string":
                        got = rc.exec_key(k, "GET", k)
                        if got != expected:
                            acked_lost += 1
                    elif kind == "int_str":
                        got = rc.exec_key(k, "GET", k)
                        if got != expected:
                            acked_lost += 1
                    elif kind == "hash":
                        arr = rc.exec_key(k, "HGETALL", k)
                        got_map = {b2s(arr[i]): arr[i + 1] for i in range(0, len(arr), 2)}
                        if got_map != expected:
                            acked_lost += 1
                    elif kind == "list":
                        got = rc.exec_key(k, "LRANGE", k, 0, -1)
                        if got != expected:
                            acked_lost += 1
                    elif kind == "set":
                        got = set(rc.exec_key(k, "SMEMBERS", k))
                        if got != expected:
                            acked_lost += 1
                    elif kind == "zset":
                        arr = rc.exec_key(k, "ZRANGE", k, 0, -1, "WITHSCORES")
                        got_z = [(arr[i], float(b2s(arr[i + 1]))) for i in range(0, len(arr), 2)]
                        if got_z != expected:
                            acked_lost += 1
                    elif kind == "stream":
                        entries = rc.exec_key(k, "XRANGE", k, "-", "+")
                        if not entries or b2s(entries[0][0]) != expected[0][0]:
                            acked_lost += 1
                        else:
                            fields = entries[0][1]
                            fmap = {b2s(fields[i]): fields[i + 1] for i in range(0, len(fields), 2)}
                            if fmap.get("payload") != expected[0][1]:
                                acked_lost += 1

                # 3. Verify background keys have 0 corruption
                with bg_keys_lock:
                    bg_snapshot = list(active_bg_keys.items())
                for k, (tenant, kind) in bg_snapshot:
                    rc = routers[tenant]
                    if kind == "string":
                        got = rc.exec_key(k, "GET", k)
                        if got is not None and not verify_tagged_payload(got):
                            corrupted += 1
                    elif kind == "int_str":
                        got = rc.exec_key(k, "GET", k)
                        if got is not None:
                            try:
                                int(b2s(got))
                            except ValueError:
                                corrupted += 1
                    elif kind == "hash":
                        arr = rc.exec_key(k, "HGETALL", k)
                        if arr:
                            fmap = {b2s(arr[i]): arr[i + 1] for i in range(0, len(arr), 2)}
                            if "f1" in fmap and not verify_tagged_payload(fmap["f1"]):
                                corrupted += 1
                    elif kind == "list":
                        arr = rc.exec_key(k, "LRANGE", k, 0, -1)
                        for item in arr:
                            if not verify_tagged_payload(item):
                                corrupted += 1
                    elif kind == "set":
                        arr = rc.exec_key(k, "SMEMBERS", k)
                        for item in arr:
                            if not verify_tagged_payload(item):
                                corrupted += 1
                    elif kind == "zset":
                        arr = rc.exec_key(k, "ZRANGE", k, 0, -1, "WITHSCORES")
                        for i in range(0, len(arr), 2):
                            if not verify_tagged_payload(arr[i]):
                                corrupted += 1
                    elif kind == "stream":
                        entries = rc.exec_key(k, "XRANGE", k, "-", "+")
                        for _xid, fields in entries:
                            fmap = {b2s(fields[i]): fields[i + 1] for i in range(0, len(fields), 2)}
                            if "p" in fmap and not verify_tagged_payload(fmap["p"]):
                                corrupted += 1
            finally:
                for r in routers.values():
                    r.close()

            if acked_lost > 0 or corrupted > 0:
                raise AssertionError(
                    f"round {round_idx} invariant failure: acked_lost={acked_lost}, corrupted={corrupted}"
                )
            return {
                "round": round_idx,
                "acked_verified": len(acked_truth),
                "bg_checked": len(bg_snapshot),
                "acked_lost": acked_lost,
                "corrupted": corrupted,
            }

        # Spread rounds across duration_s (or minimum quick pacing)
        per_round_load_s = max(2.5, (duration_s - rounds * 4.0) / max(1, rounds))

        for r in range(rounds):
            load_end = time.monotonic() + per_round_load_s
            while time.monotonic() < load_end:
                sample_all_rss()
                time.sleep(min(1.5, max(0.1, load_end - time.monotonic())))

            write_wait1_checkpoints(r)
            shard_map = discover_shard_nodes()
            target_shard = r % 3
            victim, survivor_replica = shard_map[target_shard]
            assert survivor_replica is not None, f"shard {target_shard} missing replica before SIGKILL"
            survivor_other = [n for n in nodes if n is not victim]

            print(
                f"  [S1 round {r+1}/{rounds}] SIGKILL primary {victim.name} (shard {target_shard}), expecting {survivor_replica.name} promotion...",
                flush=True,
            )
            t_kill = time.monotonic()
            victim.sigkill()

            # Wait for automatic failover on surviving nodes
            def failover_complete() -> bool:
                with survivor_replica.client(timeout=1.5) as cr:
                    ri = parse_info_kv(cr.cmd("INFO", "replication"))
                    if ri.get("role") != "master":
                        return False
                for s_node in survivor_other:
                    with s_node.client(timeout=1.5) as cs:
                        ci = parse_info_kv(cs.cmd("CLUSTER", "INFO"))
                        if ci.get("cluster_state") != "ok":
                            return False
                return True

            wait_until(15.0, failover_complete, f"automatic failover of shard {target_shard}")
            failover_ms = (time.monotonic() - t_kill) * 1000.0
            failover_times_ms.append(round(failover_ms, 1))

            # Restart dead node cleanly on fresh port pair, configure ACL/Lua, MEET, REPLICATE new primary
            victim.start(fresh_ports=True)
            configure_node_acls_and_lua(victim)
            with survivor_replica.client(timeout=3.0) as csr:
                new_primary_id = b2s(csr.cmd("CLUSTER", "MYID"))
            with victim.client(timeout=3.0) as cv:
                assert cv.cmd("CLUSTER", "MEET", "127.0.0.1", survivor_replica.port, survivor_replica.bus_port) == "OK"

            def victim_knows_master() -> bool:
                with victim.client(timeout=2.0) as cv:
                    nodes_txt = b2s(cv.cmd("CLUSTER", "NODES"))
                    for line in nodes_txt.splitlines():
                        parts = line.split()
                        if len(parts) >= 3 and parts[0] == new_primary_id and "master" in parts[2]:
                            return True
                    return False

            wait_until(10.0, victim_knows_master, f"{victim.name} sees new primary {new_primary_id}")
            with victim.client(timeout=3.0) as cv:
                assert cv.cmd("CLUSTER", "REPLICATE", new_primary_id) == "OK"

            def rejoined_ok() -> bool:
                with victim.client(timeout=2.0) as cv:
                    ri = parse_info_kv(cv.cmd("INFO", "replication"))
                    ci = parse_info_kv(cv.cmd("CLUSTER", "INFO"))
                    if ri.get("role") != "slave" or ri.get("master_link_status") != "up":
                        return False
                    if ci.get("cluster_state") != "ok":
                        return False
                with survivor_replica.client(timeout=2.0) as csr:
                    ri_m = parse_info_kv(csr.cmd("INFO", "replication"))
                    if int(ri_m.get("connected_slaves", "0")) != 1:
                        return False
                return True

            wait_until(15.0, rejoined_ok, f"{victim.name} rejoined as synced replica")
            inv = verify_round_invariants(r)
            inv["failover_ms"] = round(failover_ms, 1)
            inv["killed_node"] = victim.name
            inv["promoted_node"] = survivor_replica.name
            round_reports.append(inv)
            sample_all_rss()
            print(
                f"  [S1 round {r+1}/{rounds}] PASS failover={failover_ms:.0f}ms acked={inv['acked_verified']} bg={inv['bg_checked']}",
                flush=True,
            )

        stop_flag.set()
        for w in workers:
            w.join(timeout=5.0)
        if worker_errors:
            raise AssertionError(f"background worker errors: {worker_errors[:5]}")

        sample_all_rss()
        rss_summary = summarize_rss(rss_samples)
        assert_rss_bounded(rss_summary, max_peak_kb=512 * 1024, context="Scenario 1")
        return {
            "status": "PASS",
            "duration_s": round(time.monotonic() - t0, 2),
            "rounds": round_reports,
            "failover_times_ms": failover_times_ms,
            "ops": ops_counts,
            "acked_keys_verified": len(acked_truth),
            "rss": rss_summary,
            "rss_samples": [asdict(s) for s in rss_samples],
        }
    finally:
        stop_flag.set()
        for n in nodes:
            n.stop()


# ---------------------------------------------------------------------------
# Scenario 2: Network Partition & Partial/Full Resync via Chaos Proxy
# ---------------------------------------------------------------------------


def run_scenario_2(
    binary: Path,
    workdir: Path,
    duration_s: float,
) -> Dict[str, Any]:
    print(f"\n=== Scenario 2: Proxy Partition & Partial/Full Resync (target={duration_s:.0f}s) ===", flush=True)
    t0 = time.monotonic()
    sdir = workdir / "scenario2"
    sdir.mkdir(parents=True, exist_ok=True)

    primary = CrabNode(
        "s2_primary",
        binary,
        sdir / "primary",
        [
            "--repl-backlog-size",
            "128kb",
            "--compression",
            "--compression-algorithm",
            "auto",
            "--compression-min-idle",
            "0",
            "--compression-max-bytes-per-tick",
            "2mb",
            "--compression-time-budget-ms",
            "20",
        ],
    )
    proxy = ChaosProxyManager()
    rss_samples: List[RssSample] = []

    def sample_both() -> None:
        rel = time.monotonic() - t0
        for n in (primary, replica):
            sp = n.sample_rss(rel)
            if sp is not None:
                rss_samples.append(sp)

    replica: Optional[CrabNode] = None
    try:
        primary.start()
        proxy_host, proxy_port = proxy.add_route("repl", "127.0.0.1", primary.port)
        replica = CrabNode(
            "s2_replica",
            binary,
            sdir / "replica",
            ["--replicaof", f"{proxy_host}:{proxy_port}"],
        )
        replica.start()

        with primary.client(timeout=10.0) as pc, replica.client(timeout=10.0) as rc:
            # Phase A: Populate CrabPack compressible keys (pipelined >=1400 keys so dict trains) + all 6 types
            expected_plain: Dict[str, bytes] = {}
            pipe_chunks: List[bytes] = []
            for i in range(1400):
                k = f"sess:{i}"
                v = make_session_json(i)
                expected_plain[k] = v
                pipe_chunks.append(encode_cmd(("SET", k, v)))
            assert pc.sock is not None
            pc.sock.sendall(b"".join(pipe_chunks))
            for _ in range(1400):
                assert read_resp(pc.file) == "OK"

            pc.cmd("HSET", "s2:hash", "f1", "v1", "f2", "v2")
            pc.cmd("RPUSH", "s2:list", "a", "b", "c")
            pc.cmd("SADD", "s2:set", "m1", "m2", "m3")
            pc.cmd("ZADD", "s2:zset", "1.5", "z1", "9.0", "z2")
            pc.cmd("XGROUP", "CREATE", "s2:stream", "g1", "0", "MKSTREAM")
            xid1 = b2s(pc.cmd("XADD", "s2:stream", "*", "k", "init1"))

            def initial_synced() -> bool:
                comp = parse_info_kv(pc.cmd("INFO", "compression"))
                repl_p = parse_info_kv(pc.cmd("INFO", "replication"))
                repl_r = parse_info_kv(rc.cmd("INFO", "replication"))
                return (
                    int(comp.get("compressed_keys", "0")) >= 500
                    and int(repl_p.get("connected_slaves", "0")) == 1
                    and int(repl_p.get("sync_full", "0")) >= 1
                    and repl_r.get("master_link_status") == "up"
                )

            wait_until(20.0, initial_synced, "initial CrabPack full sync via proxy")
            assert pc.cmd("WAIT", 1, 5000) == 1
            sample_both()

            # Phase B: Latency/jitter injection under continuous writes
            proxy.set_fault(route="repl", delay_ms=25.0, jitter_ms=15.0)
            for i in range(50):
                k = f"lat:k:{i}"
                v = make_tagged_payload("lat", i, 80)
                expected_plain[k] = v
                pc.cmd("SET", k, v)
            assert pc.cmd("WAIT", 1, 8000) == 1
            proxy.heal(route="repl")

            # Phase C: Short partition -> partial resync (+CONTINUE)
            repl_before_short = parse_info_kv(pc.cmd("INFO", "replication"))
            sync_full_before = int(repl_before_short["sync_full"])
            sync_partial_before = int(repl_before_short["sync_partial_ok"])

            proxy.set_fault(route="repl", mode="partition", rst_on_fault=True)
            wait_until(
                10.0,
                lambda: int(parse_info_kv(pc.cmd("INFO", "replication"))["connected_slaves"]) == 0
                and parse_info_kv(rc.cmd("INFO", "replication")).get("master_link_status") == "down",
                "short partition disconnect",
            )
            for i in range(40):
                k = f"short:k:{i}"
                v = make_tagged_payload("short", i, 96)
                expected_plain[k] = v
                pc.cmd("SET", k, v)
            pc.cmd("HSET", "s2:hash", "short_f", "short_v")

            proxy.heal(route="repl")
            wait_until(
                15.0,
                lambda: int(parse_info_kv(pc.cmd("INFO", "replication"))["connected_slaves"]) == 1
                and int(parse_info_kv(pc.cmd("INFO", "replication"))["sync_partial_ok"])
                > sync_partial_before,
                "partial resync after short partition",
            )
            assert pc.cmd("WAIT", 1, 5000) == 1
            repl_after_short = parse_info_kv(pc.cmd("INFO", "replication"))
            assert (
                int(repl_after_short["sync_full"]) == sync_full_before
            ), f"unexpected full sync during short partition: {repl_after_short}"
            partial_resync_ok = int(repl_after_short["sync_partial_ok"]) - sync_partial_before
            sample_both()

            # Phase D: Abrupt RST burst under active streaming
            rst_acked: Dict[str, bytes] = {}
            for burst in range(3):
                for j in range(15):
                    k = f"rst:b{burst}:{j}"
                    v = make_tagged_payload("rst", burst * 100 + j, 90)
                    expected_plain[k] = v
                    pc.cmd("SET", k, v)
                if pc.cmd("WAIT", 1, 5000) >= 1:
                    rst_acked[f"rst:b{burst}:14"] = expected_plain[f"rst:b{burst}:14"]
                proxy.inject_rst(route="repl")
                time.sleep(0.4)
                wait_until(
                    10.0,
                    lambda: int(parse_info_kv(pc.cmd("INFO", "replication"))["connected_slaves"]) == 1,
                    f"reconnect after RST burst {burst}",
                )
            assert pc.cmd("WAIT", 1, 5000) == 1

            # Phase E: Long partition overflowing 128kb backlog -> forkless .crab full resync
            cycles = max(1, int(duration_s // 40))
            full_resyncs_observed = 0
            for cyc in range(cycles):
                repl_before_long = parse_info_kv(pc.cmd("INFO", "replication"))
                sf_before = int(repl_before_long["sync_full"])
                proxy.set_fault(route="repl", mode="partition", rst_on_fault=True)
                wait_until(
                    10.0,
                    lambda: int(parse_info_kv(pc.cmd("INFO", "replication"))["connected_slaves"])
                    == 0,
                    "long partition disconnect",
                )
                # Write > 256 KB (> 128kb circular backlog)
                for i in range(550):
                    k = f"long:c{cyc}:k:{i}"
                    v = make_tagged_payload(f"long{cyc}", i, 520)
                    expected_plain[k] = v
                    pc.cmd("SET", k, v)
                pc.cmd("RPUSH", "s2:list", f"c{cyc}_tail")
                xid_c = b2s(pc.cmd("XADD", "s2:stream", "*", "k", f"long_{cyc}"))

                proxy.heal(route="repl")
                wait_until(
                    20.0,
                    lambda: int(parse_info_kv(pc.cmd("INFO", "replication"))["connected_slaves"])
                    == 1
                    and int(parse_info_kv(pc.cmd("INFO", "replication"))["sync_full"]) > sf_before,
                    f"full resync after backlog overflow cycle {cyc}",
                )
                assert pc.cmd("WAIT", 1, 8000) == 1
                full_resyncs_observed += (
                    int(parse_info_kv(pc.cmd("INFO", "replication"))["sync_full"]) - sf_before
                )
                sample_both()

            # Verify 100% key integrity on Replica
            missing_or_mismatch = 0
            for k, exp in expected_plain.items():
                got = rc.cmd("GET", k)
                if got != exp:
                    missing_or_mismatch += 1
            assert (
                missing_or_mismatch == 0
            ), f"{missing_or_mismatch} mismatched keys on replica after Scenario 2"

            assert rc.cmd("HGET", "s2:hash", "short_f") == b"short_v"
            assert rc.cmd("HGET", "s2:hash", "f1") == b"v1"
            l_items = [b2s(x) for x in rc.cmd("LRANGE", "s2:list", 0, -1)]
            assert l_items[:3] == ["a", "b", "c"] and l_items[-1] == f"c{cycles - 1}_tail"
            assert {b2s(x) for x in rc.cmd("SMEMBERS", "s2:set")} == {"m1", "m2", "m3"}
            z_items = rc.cmd("ZRANGE", "s2:zset", 0, -1, "WITHSCORES")
            assert len(z_items) == 4
            st_items = rc.cmd("XRANGE", "s2:stream", "-", "+")
            assert b2s(st_items[0][0]) == xid1 and b2s(st_items[-1][0]) == xid_c

            proxy_status = proxy.status()["routes"]["repl"]["stats"]
            rss_summary = summarize_rss(rss_samples)
            assert_rss_bounded(rss_summary, max_peak_kb=512 * 1024, context="Scenario 2")
            return {
                "status": "PASS",
                "duration_s": round(time.monotonic() - t0, 2),
                "keys_verified": len(expected_plain),
                "partial_resyncs_ok": partial_resync_ok,
                "full_resyncs_after_overflow": full_resyncs_observed,
                "proxy_stats": proxy_status,
                "rss": rss_summary,
                "rss_samples": [asdict(s) for s in rss_samples],
            }
    finally:
        if replica is not None:
            replica.stop()
        primary.stop()
        proxy.stop()


# ---------------------------------------------------------------------------
# Scenario 3: Persistence + Compaction + Crash Loop
# ---------------------------------------------------------------------------


def run_scenario_3(
    binary: Path,
    workdir: Path,
    duration_s: float,
    rounds: int,
) -> Dict[str, Any]:
    print(
        f"\n=== Scenario 3: Persistence + Compaction + Crash Loop rounds={rounds} target={duration_s:.0f}s ===",
        flush=True,
    )
    t0 = time.monotonic()
    sdir = workdir / "scenario3"
    data_dir = sdir / "data"
    data_dir.mkdir(parents=True, exist_ok=True)

    srv = CrabNode(
        "s3_persist",
        binary,
        sdir,
        [
            "--dir",
            str(data_dir),
            "--save",
            "5 1",
            "--appendonly",
            "true",
            "--appendfsync",
            "everysec",
        ],
    )

    rss_samples: List[RssSample] = []
    chk_truth: Dict[str, Tuple[str, Any]] = {}
    active_storm_keys: Dict[str, str] = {}
    round_reports: List[Dict[str, Any]] = []

    def sample_srv() -> None:
        sp = srv.sample_rss(time.monotonic() - t0)
        if sp is not None:
            rss_samples.append(sp)

    try:
        per_round_storm_s = max(1.5, (duration_s - rounds * 2.5) / max(1, rounds))
        for r in range(rounds):
            srv.start(fresh_ports=True)
            sample_srv()

            with srv.client(timeout=10.0) as c:
                # 1. Verify prior round's checkpointed keys & storm integrity right after crash recovery
                for k, (kind, exp) in chk_truth.items():
                    if kind == "string":
                        assert c.cmd("GET", k) == exp, f"lost/corrupt string {k} after crash {r}"
                    elif kind == "hash":
                        arr = c.cmd("HGETALL", k)
                        got = {b2s(arr[i]): arr[i + 1] for i in range(0, len(arr), 2)}
                        assert got == exp, f"lost/corrupt hash {k} after crash {r}"
                    elif kind == "list":
                        assert c.cmd("LRANGE", k, 0, -1) == exp, f"lost/corrupt list {k}"
                    elif kind == "set":
                        assert set(c.cmd("SMEMBERS", k)) == exp, f"lost/corrupt set {k}"
                    elif kind == "zset":
                        arr = c.cmd("ZRANGE", k, 0, -1, "WITHSCORES")
                        got_z = [(arr[i], float(b2s(arr[i + 1]))) for i in range(0, len(arr), 2)]
                        assert got_z == exp, f"lost/corrupt zset {k}"
                    elif kind == "stream":
                        entries = c.cmd("XRANGE", k, "-", "+")
                        assert entries and b2s(entries[0][0]) == exp[0]
                        fmap = {b2s(entries[0][1][i]): entries[0][1][i + 1] for i in range(0, len(entries[0][1]), 2)}
                        assert fmap.get("p") == exp[1]

                corrupt_storm = 0
                for k, kind in active_storm_keys.items():
                    if kind == "string":
                        got = c.cmd("GET", k)
                        if got is not None and not verify_tagged_payload(got):
                            corrupt_storm += 1
                    elif kind == "hash":
                        arr = c.cmd("HGETALL", k)
                        fmap = {b2s(arr[i]): arr[i + 1] for i in range(0, len(arr), 2)}
                        if "p" in fmap and not verify_tagged_payload(fmap["p"]):
                            corrupt_storm += 1
                assert corrupt_storm == 0, f"corrupt storm keys after crash {r}: {corrupt_storm}"

                # 2. Write new durable checkpoint across all 6 types, flush everysec WAL, and compact
                ks = f"chk:str:{r}"
                vs = make_tagged_payload(f"chk_s_{r}", r + 1, 140)
                c.cmd("SET", ks, vs)
                kh = f"chk:hash:{r}"
                vh = make_tagged_payload(f"chk_h_{r}", r + 1, 96)
                c.cmd("HSET", kh, "f", vh)
                kl = f"chk:list:{r}"
                vl = make_tagged_payload(f"chk_l_{r}", r + 1, 64)
                c.cmd("RPUSH", kl, vl)
                kse = f"chk:set:{r}"
                vse = make_tagged_payload(f"chk_se_{r}", r + 1, 48)
                c.cmd("SADD", kse, vse)
                kz = f"chk:zset:{r}"
                vz = make_tagged_payload(f"chk_z_{r}", r + 1, 48)
                c.cmd("ZADD", kz, "42.5", vz)
                kst = f"chk:stream:{r}"
                c.cmd("XGROUP", "CREATE", kst, "cg", "0", "MKSTREAM")
                vst = make_tagged_payload(f"chk_st_{r}", r + 1, 64)
                xid = b2s(c.cmd("XADD", kst, "*", "p", vst))

                # Wait > 1.2s so appendfsync=everysec flushes, plus run BGSAVE on even / BGREWRITEAOF on odd
                time.sleep(1.25)
                if r % 2 == 0:
                    c.cmd("BGSAVE")
                else:
                    c.cmd("BGREWRITEAOF")
                wait_until(
                    20.0,
                    lambda: parse_info_kv(c.cmd("INFO", "persistence")).get("rdb_bgsave_in_progress")
                    == "0",
                    "checkpoint background save/rewrite finish",
                )
                chk_truth[ks] = ("string", vs)
                chk_truth[kh] = ("hash", {"f": vh})
                chk_truth[kl] = ("list", [vl])
                chk_truth[kse] = ("set", {vse})
                chk_truth[kz] = ("zset", [(vz, 42.5)])
                chk_truth[kst] = ("stream", (xid, vst))

            # 3. Active write storm across all 6 types + concurrent BGSAVE/BGREWRITEAOF -> SIGKILL
            stop_storm = threading.Event()
            storm_lock = threading.Lock()

            def storm_worker(wid: int) -> None:
                seq = 0
                try:
                    with srv.client(timeout=3.0) as wc:
                        while not stop_storm.is_set():
                            seq += 1
                            b = seq % 25
                            try:
                                ks = f"storm:s:{wid}:{b}"
                                wc.cmd("SET", ks, make_tagged_payload(f"st{wid}", seq, 256))
                                kh = f"storm:h:{wid}:{b}"
                                wc.cmd("HSET", kh, "p", make_tagged_payload(f"sth{wid}", seq, 128))
                                wc.cmd("RPUSH", f"storm:l:{wid}:{b % 5}", make_tagged_payload("l", seq, 64))
                                wc.cmd("LTRIM", f"storm:l:{wid}:{b % 5}", -32, -1)
                                wc.cmd("SADD", f"storm:se:{wid}:{b % 5}", make_tagged_payload("se", seq % 10, 48))
                                wc.cmd("ZADD", f"storm:z:{wid}:{b % 5}", str(float(seq)), make_tagged_payload("z", seq % 10, 48))
                                wc.cmd(
                                    "XADD",
                                    f"storm:st:{wid}:{b % 3}",
                                    "MAXLEN",
                                    "~",
                                    "64",
                                    "*",
                                    "p",
                                    make_tagged_payload("x", seq, 64),
                                )
                                with storm_lock:
                                    active_storm_keys[ks] = "string"
                                    active_storm_keys[kh] = "hash"
                            except Exception:
                                break
                except Exception:
                    pass

            threads = [threading.Thread(target=storm_worker, args=(wid,), daemon=True) for wid in range(2)]
            for th in threads:
                th.start()

            time.sleep(per_round_storm_s * 0.5)
            try:
                with srv.client(timeout=2.0) as cc:
                    try:
                        cc.cmd("BGREWRITEAOF" if r % 2 == 0 else "BGSAVE")
                    except RespError:
                        pass
            except Exception:
                pass
            time.sleep(per_round_storm_s * 0.5)
            sample_srv()

            # Abrupt SIGKILL while writes/compaction are active!
            print(f"  [S3 round {r+1}/{rounds}] SIGKILL under active persistence/compaction load...", flush=True)
            srv.sigkill()
            stop_storm.set()
            for th in threads:
                th.join(timeout=3.0)

            crab_sz = (data_dir / "dump.crab").stat().st_size if (data_dir / "dump.crab").exists() else 0
            wal_sz = (data_dir / "appendonly.wal").stat().st_size if (data_dir / "appendonly.wal").exists() else 0
            round_reports.append(
                {
                    "round": r,
                    "checkpoint_keys": len(chk_truth),
                    "dump_crab_bytes": crab_sz,
                    "wal_bytes": wal_sz,
                }
            )

        # Final recovery boot verification after the last SIGKILL
        srv.start(fresh_ports=True)
        with srv.client(timeout=10.0) as c:
            assert c.cmd("PING") == "PONG"
            for k, (kind, exp) in chk_truth.items():
                if kind == "string":
                    assert c.cmd("GET", k) == exp
                elif kind == "hash":
                    arr = c.cmd("HGETALL", k)
                    got = {b2s(arr[i]): arr[i + 1] for i in range(0, len(arr), 2)}
                    assert got == exp
                elif kind == "list":
                    assert c.cmd("LRANGE", k, 0, -1) == exp
                elif kind == "set":
                    assert set(c.cmd("SMEMBERS", k)) == exp
                elif kind == "zset":
                    arr = c.cmd("ZRANGE", k, 0, -1, "WITHSCORES")
                    got_z = [(arr[i], float(b2s(arr[i + 1]))) for i in range(0, len(arr), 2)]
                    assert got_z == exp
                elif kind == "stream":
                    entries = c.cmd("XRANGE", k, "-", "+")
                    assert entries and b2s(entries[0][0]) == exp[0]
            for k, kind in active_storm_keys.items():
                if kind == "string":
                    got = c.cmd("GET", k)
                    assert got is None or verify_tagged_payload(got), f"corrupt final string {k}"
                elif kind == "hash":
                    arr = c.cmd("HGETALL", k)
                    fmap = {b2s(arr[i]): arr[i + 1] for i in range(0, len(arr), 2)}
                    assert "p" not in fmap or verify_tagged_payload(fmap["p"]), f"corrupt final hash {k}"
        sample_srv()
        srv.stop()
        rss_summary = summarize_rss(rss_samples)
        assert_rss_bounded(rss_summary, max_peak_kb=512 * 1024, context="Scenario 3")
        return {
            "status": "PASS",
            "duration_s": round(time.monotonic() - t0, 2),
            "rounds": round_reports,
            "checkpoint_keys_verified": len(chk_truth),
            "storm_keys_checked": len(active_storm_keys),
            "rss": rss_summary,
            "rss_samples": [asdict(s) for s in rss_samples],
        }
    finally:
        srv.stop()


# ---------------------------------------------------------------------------
# RSS Analysis & Reporting
# ---------------------------------------------------------------------------


def summarize_rss(samples: List[RssSample]) -> Dict[str, Any]:
    if not samples:
        return {"sample_count": 0}
    by_node: Dict[str, List[RssSample]] = {}
    for s in samples:
        by_node.setdefault(s.node, []).append(s)
    node_stats: Dict[str, Any] = {}
    for node, arr in by_node.items():
        vals = [s.os_rss_kb for s in arr]
        mid_idx = len(vals) // 2
        post_warmup = vals[mid_idx:] if len(vals) >= 4 else vals
        steady_growth_ratio = (
            round(post_warmup[-1] / max(1, post_warmup[0]), 3) if post_warmup else 1.0
        )
        node_stats[node] = {
            "samples": len(vals),
            "start_kb": vals[0],
            "peak_kb": max(vals),
            "end_kb": vals[-1],
            "delta_kb": vals[-1] - vals[0],
            "steady_growth_ratio": steady_growth_ratio,
        }
    all_kb = [s.os_rss_kb for s in samples]
    return {
        "sample_count": len(samples),
        "peak_kb": max(all_kb),
        "nodes": node_stats,
    }


def assert_rss_bounded(rss_summary: Dict[str, Any], *, max_peak_kb: int, context: str) -> None:
    peak = rss_summary.get("peak_kb", 0)
    if peak > max_peak_kb:
        raise AssertionError(f"{context}: RSS peak {peak} KiB exceeded bound {max_peak_kb} KiB")
    for node, st in rss_summary.get("nodes", {}).items():
        # In longer runs (>= 12 samples), after initial backlog/Lua warm-up (>= 24 MiB),
        # steady-state RSS must not grow monotonically > 2.5x.
        if (
            st.get("samples", 0) >= 12
            and st.get("start_kb", 0) >= 24 * 1024
            and st.get("steady_growth_ratio", 1.0) > 2.5
        ):
            raise AssertionError(
                f"{context}: node {node} steady-state RSS growth ratio {st['steady_growth_ratio']} > 2.5 "
                f"(start={st['start_kb']} KiB, end={st['end_kb']} KiB)"
            )


def render_markdown_report(summary: Dict[str, Any]) -> str:
    lines = [
        "# CrabCache Hardening & Chaos Report",
        "",
        f"- **Overall Verdict**: `{summary['verdict']}`",
        f"- **Profile**: `{summary['profile']}`",
        f"- **Platform**: `{summary['platform']}`",
        f"- **Total Duration**: `{summary['total_duration_s']}s`",
        "",
        "## Scenario Results",
        "",
        "| Scenario | Status | Duration (s) | Key Invariants |",
        "|---|---|---:|---|",
    ]
    sc = summary["scenarios"]
    if "scenario_1" in sc:
        s1 = sc["scenario_1"]
        inv1 = (
            f"rounds={len(s1.get('rounds', []))}, "
            f"acked_verified={s1.get('acked_keys_verified', 0)}, "
            f"failover_ms={s1.get('failover_times_ms', [])}"
            if s1.get("status") == "PASS"
            else s1.get("error", "FAIL")
        )
        lines.append(f"| 1. Rolling Chaos (6-node 3P+3R) | `{s1['status']}` | {s1.get('duration_s', 0)} | {inv1} |")
    if "scenario_2" in sc:
        s2 = sc["scenario_2"]
        inv2 = (
            f"keys={s2.get('keys_verified', 0)}, "
            f"partial_ok={s2.get('partial_resyncs_ok', 0)}, "
            f"full_overflow={s2.get('full_resyncs_after_overflow', 0)}"
            if s2.get("status") == "PASS"
            else s2.get("error", "FAIL")
        )
        lines.append(f"| 2. Proxy Partition & Resync | `{s2['status']}` | {s2.get('duration_s', 0)} | {inv2} |")
    if "scenario_3" in sc:
        s3 = sc["scenario_3"]
        inv3 = (
            f"rounds={len(s3.get('rounds', []))}, "
            f"chk_verified={s3.get('checkpoint_keys_verified', 0)}, "
            f"storm_checked={s3.get('storm_keys_checked', 0)}"
            if s3.get("status") == "PASS"
            else s3.get("error", "FAIL")
        )
        lines.append(f"| 3. Persistence + Compaction + Crash | `{s3['status']}` | {s3.get('duration_s', 0)} | {inv3} |")

    lines.extend(["", "## RSS Summary (KiB)", ""])
    for name, sdata in sc.items():
        rss = sdata.get("rss", {})
        lines.append(f"### {name} (peak: {rss.get('peak_kb', 'n/a')} KiB)")
        nodes = rss.get("nodes", {})
        if nodes:
            lines.append("")
            lines.append("| Node | Samples | Start KiB | Peak KiB | End KiB | Delta KiB |")
            lines.append("|---|---:|---:|---:|---:|---:|")
            for nname, st in sorted(nodes.items()):
                lines.append(
                    f"| `{nname}` | {st['samples']} | {st['start_kb']} | {st['peak_kb']} | {st['end_kb']} | {st['delta_kb']} |"
                )
        lines.append("")
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=["quick", "soak"], default="quick")
    parser.add_argument(
        "--duration-secs",
        type=float,
        default=0.0,
        help="total target duration in seconds (defaults: quick=120, soak=3600)",
    )
    parser.add_argument("--out-dir", required=True, help="output directory for summary.json and REPORT.md")
    parser.add_argument("--bin", help="path to crabcache binary (default: builds target/release/crabcache)")
    parser.add_argument("--skip-build", action="store_true", help="do not run cargo build --release")
    parser.add_argument("--scenarios", default="1,2,3", help="comma-separated scenario IDs to run (default: 1,2,3)")
    parser.add_argument("--keep-workdirs", action="store_true", help="preserve temporary data directories")
    args = parser.parse_args()

    total_target = args.duration_secs if args.duration_secs > 0 else (120.0 if args.profile == "quick" else 3600.0)
    selected = {s.strip() for s in args.scenarios.split(",") if s.strip()}

    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    binary = resolve_binary(args.bin, args.skip_build)
    workdir = Path(tempfile.mkdtemp(prefix="crabcache-hardening-"))
    print(f"[hardening] profile={args.profile} target={total_target:.0f}s bin={binary} workdir={workdir}", flush=True)

    t_start = time.monotonic()
    scenario_results: Dict[str, Any] = {}
    all_passed = True

    try:
        if "1" in selected:
            s1_dur = total_target * 0.48 if args.profile == "quick" else total_target * 0.55
            s1_rounds = 3 if args.profile == "quick" else max(4, int(s1_dur // 60))
            try:
                scenario_results["scenario_1"] = run_scenario_1(binary, workdir, s1_dur, s1_rounds)
            except Exception as exc:
                all_passed = False
                scenario_results["scenario_1"] = {"status": "FAIL", "error": repr(exc)}
                print(f"[hardening] Scenario 1 FAILED: {exc!r}", flush=True)

        if "2" in selected:
            s2_dur = total_target * 0.27 if args.profile == "quick" else total_target * 0.22
            try:
                scenario_results["scenario_2"] = run_scenario_2(binary, workdir, s2_dur)
            except Exception as exc:
                all_passed = False
                scenario_results["scenario_2"] = {"status": "FAIL", "error": repr(exc)}
                print(f"[hardening] Scenario 2 FAILED: {exc!r}", flush=True)

        if "3" in selected:
            s3_dur = total_target * 0.25 if args.profile == "quick" else total_target * 0.23
            s3_rounds = 3 if args.profile == "quick" else max(4, int(s3_dur // 45))
            try:
                scenario_results["scenario_3"] = run_scenario_3(binary, workdir, s3_dur, s3_rounds)
            except Exception as exc:
                all_passed = False
                scenario_results["scenario_3"] = {"status": "FAIL", "error": repr(exc)}
                print(f"[hardening] Scenario 3 FAILED: {exc!r}", flush=True)
    finally:
        if not args.keep_workdirs:
            shutil.rmtree(workdir, ignore_errors=True)

    verdict = "PASS" if all_passed and scenario_results else "FAIL"
    summary = {
        "verdict": verdict,
        "profile": args.profile,
        "target_duration_s": total_target,
        "total_duration_s": round(time.monotonic() - t_start, 2),
        "platform": f"{platform.system()} {platform.release()} ({platform.machine()})",
        "scenarios": scenario_results,
    }
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    (out_dir / "REPORT.md").write_text(render_markdown_report(summary), encoding="utf-8")

    print(
        f"\n[hardening] DONE verdict={verdict} duration={summary['total_duration_s']}s report={out_dir / 'REPORT.md'}",
        flush=True,
    )
    if verdict != "PASS":
        sys.exit(1)


if __name__ == "__main__":
    main()

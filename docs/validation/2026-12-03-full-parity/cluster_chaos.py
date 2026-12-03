#!/usr/bin/env python3
"""Etapa 3: 6-node Cluster Chaos Test (3 Primaries + 3 Replicas, SIGKILL failover, 1000 multi-type keys)."""
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
BIN = ROOT / "target" / "release" / "crabcache"
OUT_JSON = Path(__file__).resolve().parent / "cluster-chaos.json"


def encode(args):
    parts = [a if isinstance(a, bytes) else str(a).encode() for a in args]
    return b"*%d\r\n" % len(parts) + b"".join(b"$%d\r\n" % len(p) + p + b"\r\n" for p in parts)


def read_resp(stream):
    line = stream.readline()
    if not line.endswith(b"\r\n"):
        raise RuntimeError(f"truncated RESP header: {line!r}")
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
            raise RuntimeError("truncated bulk")
        return val
    if kind == b"*":
        n = int(body)
        if n == -1:
            return None
        return [read_resp(stream) for _ in range(n)]
    raise RuntimeError(f"unsupported RESP: {line!r}")


class RespError(Exception):
    pass


class Conn:
    def __init__(self, host, port):
        self.host = host
        self.port = port
        self.sock = socket.create_connection((host, port), timeout=10)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.f = self.sock.makefile("rb")

    def cmd(self, *args):
        self.sock.sendall(encode(args))
        return read_resp(self.f)

    def close(self):
        try:
            self.f.close()
        except Exception:
            pass
        try:
            self.sock.close()
        except Exception:
            pass


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def parse_kv(text):
    out = {}
    for line in text.splitlines():
        if ":" in line and not line.startswith("#"):
            k, v = line.split(":", 1)
            out[k.strip()] = v.strip()
    return out


class Node:
    def __init__(self, name, port, bus_port, log_dir):
        self.name = name
        self.port = port
        self.bus_port = bus_port
        self.log_path = log_dir / f"{name}.log"
        self.log_f = self.log_path.open("wb")
        env = {k: v for k, v in os.environ.items() if not k.startswith("CRABCACHE_")}
        self.proc = subprocess.Popen(
            [
                str(BIN),
                "--bind",
                "127.0.0.1",
                "--port",
                str(port),
                "--threads",
                "2",
                "--shards",
                "16",
                "--cluster-enabled",
                "true",
                "--cluster-node-timeout",
                "1000",
                "--cluster-bus-port",
                str(bus_port),
                "--compression",
                "--compression-algorithm",
                "auto",
                "--compression-min-idle",
                "0",
            ],
            stdout=self.log_f,
            stderr=subprocess.STDOUT,
            env=env,
        )
        self.conn = None
        self.node_id = None

    def wait_ready(self):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"{self.name} exited early ({self.proc.returncode})")
            try:
                c = Conn("127.0.0.1", self.port)
                if c.cmd("PING") == "PONG":
                    self.conn = c
                    self.node_id = c.cmd("CLUSTER", "MYID").decode()
                    return
                c.close()
            except OSError:
                time.sleep(0.05)
        raise RuntimeError(f"{self.name} did not become ready")

    def kill_sigkill(self):
        if self.conn:
            self.conn.close()
            self.conn = None
        if self.proc.poll() is None:
            os.kill(self.proc.pid, signal.SIGKILL)
            self.proc.wait(timeout=5)

    def stop(self):
        if self.conn:
            self.conn.close()
            self.conn = None
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.log_f.close()


class Router:
    def __init__(self, nodes):
        self.conns = {f"127.0.0.1:{n.port}": Conn("127.0.0.1", n.port) for n in nodes}
        self.addrs = list(self.conns.keys())

    def remove(self, port):
        key = f"127.0.0.1:{port}"
        c = self.conns.pop(key, None)
        if c:
            c.close()
        self.addrs = [a for a in self.addrs if a != key]

    def exec(self, *args):
        target = self.addrs[0]
        ask = False
        for _ in range(24):
            if target not in self.conns:
                host, p = target.rsplit(":", 1)
                self.conns[target] = Conn(host, int(p))
            c = self.conns[target]
            if ask:
                assert c.cmd("ASKING") == "OK"
                ask = False
            try:
                return c.cmd(*args)
            except RespError as e:
                msg = str(e)
                if msg.startswith("MOVED "):
                    target = msg.split()[2]
                    continue
                if msg.startswith("ASK "):
                    target = msg.split()[2]
                    ask = True
                    continue
                if msg.startswith("CLUSTERDOWN"):
                    time.sleep(0.05)
                    continue
                raise
        raise RuntimeError(f"too many redirects for {args[:2]}")

    def close(self):
        for c in self.conns.values():
            c.close()


def wait_until(timeout, pred, desc):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if pred():
            return
        time.sleep(0.03)
    raise RuntimeError(f"timeout waiting for: {desc}")


def main():
    assert BIN.exists(), f"missing release binary: {BIN}"
    tmpdir = Path(tempfile.mkdtemp(prefix="crabcache_chaos_"))
    nodes = []
    router = None
    try:
        names = ["P1", "P2", "P3", "R1", "R2", "R3"]
        used_ports = set()
        for name in names:
            while True:
                p = free_port()
                b = free_port()
                if p != b and p not in used_ports and b not in used_ports:
                    used_ports.update((p, b))
                    break
            n = Node(name, p, b, tmpdir)
            nodes.append(n)
        for n in nodes:
            n.wait_ready()

        p1, p2, p3, r1, r2, r3 = nodes

        # 1. CLUSTER MEET all 6 nodes
        t_meet_start = time.monotonic()
        for peer in nodes[1:]:
            assert p1.conn.cmd("CLUSTER", "MEET", "127.0.0.1", peer.port, peer.bus_port) == "OK"

        # 2. Assign 16,384 slots across P1, P2, P3
        assert p1.conn.cmd("CLUSTER", "ADDSLOTSRANGE", 0, 5460) == "OK"
        assert p2.conn.cmd("CLUSTER", "ADDSLOTSRANGE", 5461, 10922) == "OK"
        assert p3.conn.cmd("CLUSTER", "ADDSLOTSRANGE", 10923, 16383) == "OK"

        # Wait until replicas know their primaries, then CLUSTER REPLICATE
        for rep, pri in [(r1, p1), (r2, p2), (r3, p3)]:
            wait_until(
                10,
                lambda r=rep, m=pri: m.node_id in r.conn.cmd("CLUSTER", "NODES").decode(),
                f"{rep.name} sees {pri.name}",
            )
            assert rep.conn.cmd("CLUSTER", "REPLICATE", pri.node_id) == "OK"

        # 3. Wait for full gossip + replication link convergence
        def converged():
            for n in nodes:
                ci = parse_kv(n.conn.cmd("CLUSTER", "INFO").decode())
                if (
                    ci.get("cluster_state") != "ok"
                    or ci.get("cluster_known_nodes") != "6"
                    or ci.get("cluster_size") != "3"
                    or ci.get("cluster_slots_assigned") != "16384"
                ):
                    return False
            for rep in (r1, r2, r3):
                ri = parse_kv(rep.conn.cmd("INFO", "replication").decode())
                if ri.get("role") != "slave" or ri.get("master_link_status") != "up":
                    return False
            return True

        wait_until(15, converged, "6-node cluster convergence")
        convergence_ms = round((time.monotonic() - t_meet_start) * 1000, 2)

        # 4. Insert 1,000 distributed keys across all 6 data types
        router = Router([p1, p2, p3])
        expected = {}
        type_counts = {k: 0 for k in ("string", "hash", "list", "set", "zset", "stream")}
        for i in range(1000):
            tag = f"t:{i % 250}"
            kind = ("string", "hash", "list", "set", "zset", "stream")[i % 6]
            key = f"{{{tag}}}:{kind}:{i}"
            type_counts[kind] += 1
            if kind == "string":
                val = f'{{"id":{i},"session":"crabcache-phase7-chaos-{i:04d}","pad":"{"x"*48}"}}'.encode()
                assert router.exec("SET", key, val) == "OK"
                expected[key] = ("string", val)
            elif kind == "hash":
                f1, f2 = f"fv1-{i}".encode(), f"fv2-{i}".encode()
                router.exec("HSET", key, "f1", f1, "f2", f2)
                expected[key] = ("hash", {b"f1": f1, b"f2": f2})
            elif kind == "list":
                elems = [f"l0-{i}".encode(), f"l1-{i}".encode(), f"l2-{i}".encode()]
                router.exec("RPUSH", key, *elems)
                expected[key] = ("list", elems)
            elif kind == "set":
                members = {f"s0-{i}".encode(), f"s1-{i}".encode(), f"s2-{i}".encode()}
                router.exec("SADD", key, *members)
                expected[key] = ("set", members)
            elif kind == "zset":
                router.exec("ZADD", key, "1.5", f"m0-{i}", "9.25", f"m1-{i}")
                expected[key] = ("zset", [(f"m0-{i}".encode(), 1.5), (f"m1-{i}".encode(), 9.25)])
            else:
                xid = f"{1000 + i}-1".encode()
                fv = f"evt-{i}".encode()
                got_id = router.exec("XADD", key, xid, "evt", fv)
                assert got_id == xid
                expected[key] = ("stream", [[xid, [b"evt", fv]]])

        # Ensure replication to all 3 replicas via WAIT 1 5000
        wait_acks = {}
        for pri in (p1, p2, p3):
            acks = pri.conn.cmd("WAIT", 1, 5000)
            assert acks >= 1, f"{pri.name} WAIT returned {acks}"
            wait_acks[pri.name] = acks

        # 5. Online migration of 1 slot owned by P2 (that has >= 1 key) to P3
        mig_slot = None
        mig_keys = []
        for s in range(5461, 10923):
            cnt = p2.conn.cmd("CLUSTER", "COUNTKEYSINSLOT", s)
            if cnt > 0:
                mig_slot = s
                mig_keys = [k.decode() for k in p2.conn.cmd("CLUSTER", "GETKEYSINSLOT", s, 1000)]
                break
        assert mig_slot is not None and len(mig_keys) > 0, "no populated slot found on P2"

        assert p3.conn.cmd("CLUSTER", "SETSLOT", mig_slot, "IMPORTING", p2.node_id) == "OK"
        assert p2.conn.cmd("CLUSTER", "SETSLOT", mig_slot, "MIGRATING", p3.node_id) == "OK"
        assert (
            p2.conn.cmd("MIGRATE", "127.0.0.1", p3.port, "", 0, 5000, "KEYS", *mig_keys)
            == "OK"
        )
        for n in (p3, p2, p1):
            assert n.conn.cmd("CLUSTER", "SETSLOT", mig_slot, "NODE", p3.node_id) == "OK"
        assert p2.conn.cmd("CLUSTER", "COUNTKEYSINSLOT", mig_slot) == 0
        assert p3.conn.cmd("CLUSTER", "COUNTKEYSINSLOT", mig_slot) == len(mig_keys)
        # Wait for R2/R3 to replicate the migration changes
        assert p2.conn.cmd("WAIT", 1, 5000) >= 1
        assert p3.conn.cmd("WAIT", 1, 5000) >= 1

        # Pick a probe key guaranteed to hash into P1's range (0..=5460)
        p1_probe_key = None
        for idx in range(500):
            cand = f"{{p1probe:{idx}}}:check"
            if p2.conn.cmd("CLUSTER", "KEYSLOT", cand) <= 5460:
                p1_probe_key = cand
                break
        assert p1_probe_key is not None

        # 6. Chaos: SIGKILL P1! Measure automatic failover time of R1 -> Primary
        t_kill = time.monotonic()
        p1.kill_sigkill()
        router.remove(p1.port)
        surviving = [r1, p2, p3, r2, r3]

        def failed_over():
            ri = parse_kv(r1.conn.cmd("INFO", "replication").decode())
            if ri.get("role") != "master":
                return False
            for n in surviving:
                ci = parse_kv(n.conn.cmd("CLUSTER", "INFO").decode())
                if ci.get("cluster_state") != "ok" or ci.get("cluster_size") != "3":
                    return False
            # Confirm P2 now routes P1's slot range to R1
            try:
                p2.conn.cmd("GET", p1_probe_key)
                return False
            except RespError as e:
                return str(e).endswith(f"127.0.0.1:{r1.port}")

        wait_until(15, failed_over, "automatic failover of R1 after SIGKILL(P1)")
        failover_ms = round((time.monotonic() - t_kill) * 1000, 2)

        # 7. Read back ALL 1,000 keys from the surviving 5-node cluster and verify byte-for-byte
        verified = 0
        missing = 0
        corrupted = 0
        for key, (kind, exp) in expected.items():
            if kind == "string":
                got = router.exec("GET", key)
                if got is None:
                    missing += 1
                elif got != exp:
                    corrupted += 1
                else:
                    verified += 1
            elif kind == "hash":
                raw = router.exec("HGETALL", key)
                if not raw:
                    missing += 1
                else:
                    got = {raw[j]: raw[j + 1] for j in range(0, len(raw), 2)}
                    if got != exp:
                        corrupted += 1
                    else:
                        verified += 1
            elif kind == "list":
                got = router.exec("LRANGE", key, 0, -1)
                if not got:
                    missing += 1
                elif got != exp:
                    corrupted += 1
                else:
                    verified += 1
            elif kind == "set":
                got = set(router.exec("SMEMBERS", key) or [])
                if not got:
                    missing += 1
                elif got != exp:
                    corrupted += 1
                else:
                    verified += 1
            elif kind == "zset":
                raw = router.exec("ZRANGE", key, 0, -1, "WITHSCORES")
                if not raw:
                    missing += 1
                else:
                    got = [(raw[j], float(raw[j + 1])) for j in range(0, len(raw), 2)]
                    if got != exp:
                        corrupted += 1
                    else:
                        verified += 1
            else:
                raw = router.exec("XRANGE", key, "-", "+")
                if not raw:
                    missing += 1
                else:
                    if raw != exp:
                        corrupted += 1
                    else:
                        verified += 1

        assert verified == 1000 and missing == 0 and corrupted == 0, (
            f"integrity failure: verified={verified}, missing={missing}, corrupted={corrupted}"
        )

        report = {
            "nodes_started": 6,
            "primaries": 3,
            "replicas": 3,
            "cluster_node_timeout_ms": 1000,
            "gossip_convergence_ms": convergence_ms,
            "keys_inserted": len(expected),
            "type_distribution": type_counts,
            "wait_acks": wait_acks,
            "migrated_slot": mig_slot,
            "migrated_keys": len(mig_keys),
            "chaos_killed_node": "P1",
            "chaos_signal": "SIGKILL",
            "promoted_replica": "R1",
            "automatic_failover_ms": failover_ms,
            "verified_keys": verified,
            "missing_keys": missing,
            "corrupted_keys": corrupted,
            "surviving_cluster_state": "ok",
        }
        OUT_JSON.write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps(report, indent=2))
    finally:
        if router:
            router.close()
        for n in nodes:
            n.stop()
        # Clean up temporary logs
        for p in tmpdir.glob("*"):
            try:
                p.unlink()
            except Exception:
                pass
        try:
            tmpdir.rmdir()
        except Exception:
            pass


if __name__ == "__main__":
    main()

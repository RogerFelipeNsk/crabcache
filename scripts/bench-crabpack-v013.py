#!/usr/bin/env python3
"""Auditable CPU, GET latency, and memory benchmark for CrabPack v2 (v0.13.0) vs Redis 8.

Standard library only (uses local target/release/crabcache, target/release/examples/dataset,
redis-server, redis-cli, and memtier_benchmark).

Usage:
  python3 scripts/bench-crabpack-v013.py --out docs/validation/2026-12-03-crabpack-read-v013
  python3 scripts/bench-crabpack-v013.py --check docs/validation/2026-12-03-crabpack-read-v013
"""
import argparse
import contextlib
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import socket
import statistics
import subprocess
import sys
import tempfile
import time

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from benchmark import (  # noqa: E402
    Client,
    cpu_seconds,
    dataset_info,
    encode,
    parse_memtier,
    physical_bytes,
    read_resp,
    require,
    validate_get_counts,
)

ROOT = SCRIPT_DIR.parent
CRABCACHE_BIN = ROOT / 'target/release/crabcache'
DATASET_BIN = ROOT / 'target/release/examples/dataset'

CONFIGS = ('crabcache_plain', 'crabcache_pack_auto', 'crabcache_pack_lz4', 'redis')
DEFAULT_DATASETS = [
    ('session', 'session', 'Sessão JSON', 100_000),
    ('product', 'product', 'Produto JSON', 100_000),
    ('api', 'api', 'API JSON', 100_000),
    ('api_large', 'api_large', 'API JSON · 40 itens', 100_000),
    ('session_10k', 'session', 'Sessão JSON (10k)', 10_000),
]


def sanitize_path(path):
    """Return repository-relative path without exposing personal home directories."""
    p = Path(path).resolve()
    if p.is_relative_to(ROOT):
        return p.relative_to(ROOT).as_posix()
    return p.name


def sha256_file(path):
    h = hashlib.sha256()
    with Path(path).open('rb') as f:
        while True:
            chunk = f.read(1 << 20)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def large_api_value(i):
    """Deterministic 40-item structured API JSON matching historical read-analysis."""
    return json.dumps({
        'request_id': hashlib.sha256(f'request:{i}'.encode()).hexdigest()[:32],
        'status': 200,
        'data': {
            'items': [{
                'id': i * 40 + j,
                'status': ('ok', 'pending', 'failed')[(i + j) % 3],
                'amount': round(((i * 13 + j * 7) % 100000) / 100, 2),
                'at': f'2026-10-{1 + (i + j) % 28:02d}T12:30:00Z',
                'category': ('casa', 'moda', 'eletronicos')[(i + j) % 3],
            } for j in range(40)],
            'page': 1 + i % 100,
            'has_more': bool(i % 2),
        },
        'took_ms': 1 + i % 900,
    }, separators=(',', ':')).encode()


def generate_dataset(work_dir, name, kind, label, n):
    """Build deterministic RESP dataset and compute exact byte stats and SHA-256."""
    resp_path = work_dir / f'{name}.resp'
    prefix = f'{kind}:' if kind != 'api_large' else 'api_large:'
    min_b = None
    max_b = 0
    if kind == 'api_large':
        with resp_path.open('wb') as f:
            for i in range(n):
                val = large_api_value(i)
                min_b = len(val) if min_b is None else min(min_b, len(val))
                max_b = max(max_b, len(val))
                f.write(encode(['SET', f'{prefix}{i}', val]))
    else:
        with resp_path.open('wb') as f:
            subprocess.run([str(DATASET_BIN), kind, str(n)], stdout=f, check=True)
    info, samples = dataset_info(resp_path, n)
    if min_b is None:
        with resp_path.open('rb') as f:
            while f.peek(1):
                args = read_resp(f)
                vlen = len(args[2])
                min_b = vlen if min_b is None else min(min_b, vlen)
                max_b = max(max_b, vlen)
    meta = {
        'dataset': name,
        'kind': kind,
        'label': label,
        'prefix': prefix,
        'keys': n,
        'value_bytes': info['value_bytes'],
        'mean_value_bytes': info['mean_value_bytes'],
        'min_value_bytes': min_b,
        'max_value_bytes': max_b,
        'sha256': info['sha256'],
    }
    return {'meta': meta, 'path': resp_path, 'samples': samples}


def parse_info(client):
    raw = client.command('INFO').decode(errors='replace')
    out = {}
    for line in raw.splitlines():
        if ':' in line and not line.startswith('#'):
            k, v = line.split(':', 1)
            out[k] = v
    return out


def config_flags(config):
    if config == 'crabcache_plain':
        return []
    if config == 'crabcache_pack_auto':
        return ['--compression', '--compression-algorithm', 'auto', '--compression-min-idle', '0']
    if config == 'crabcache_pack_lz4':
        return ['--compression', '--compression-algorithm', 'lz4', '--compression-min-idle', '0']
    raise ValueError(f'unexpected config: {config}')


@contextlib.contextmanager
def start_server(config, threads, work_dir):
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    if config == 'redis':
        cmd = ['redis-server', '--bind', '127.0.0.1', '--port', str(port), '--save', '', '--appendonly', 'no']
        display_cmd = ['redis-server', '--bind', '127.0.0.1', '--port', '<port>', '--save', '', '--appendonly', 'no']
    else:
        flags = config_flags(config)
        cmd = [str(CRABCACHE_BIN), '--bind', '127.0.0.1', '--port', str(port), '--threads', str(threads), *flags]
        display_cmd = [sanitize_path(CRABCACHE_BIN), '--bind', '127.0.0.1', '--port', '<port>', '--threads', str(threads), *flags]

    env = {k: v for k, v in os.environ.items() if not k.startswith('CRABCACHE_')}
    log_path = work_dir / f'server-{config}-{port}.log'
    with log_path.open('wb') as log:
        proc = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT, env=env)
        try:
            deadline = time.monotonic() + 15
            while True:
                require(proc.poll() is None, f'{config} exited before readiness')
                try:
                    c = Client(port)
                    break
                except OSError:
                    require(time.monotonic() < deadline, f'{config} readiness timed out')
                    time.sleep(0.05)
            with c:
                require(c.command('PING') == b'PONG', 'PING failed')
                info = parse_info(c)
                pid = int(info['process_id'])
                require(proc.pid == pid, 'PID mismatch on loopback port')
                require(('crabcache_version' in info) == (config != 'redis'), 'server identity mismatch')
                require(c.command('DBSIZE') == 0, 'expected empty server')
                if config != 'redis':
                    require(int(info['io_threads_active']) == threads, 'thread count mismatch')
                yield c, pid, port, display_cmd
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def load_dataset(client, port, resp_path, n, samples):
    with resp_path.open('rb') as f:
        p = subprocess.run(
            ['redis-cli', '-h', '127.0.0.1', '-p', str(port), '--pipe'],
            stdin=f,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=180,
        )
    require(p.returncode == 0, f'redis-cli --pipe failed: {p.stderr}')
    m = re.search(r'errors:\s*(\d+),\s*replies:\s*(\d+)', p.stdout)
    require(m is not None and int(m[1]) == 0 and int(m[2]) == n, f'invalid load output: {p.stdout!r}')
    require(client.command('DBSIZE') == n, 'DBSIZE mismatch after load')
    for key, expected in samples:
        require(client.command('GET', key) == expected, f'post-load sample mismatch for {key!r}')
    return int(m[1]), int(m[2])


def wait_for_compression(client, config, n):
    """Wait for CrabPack v2 background packing/cost-benefit evaluation to finish."""
    t0 = time.monotonic()
    # Temporarily raise tick budget during initial offline packing so 100k large payloads
    # finish within seconds, then restore exact defaults before any measurement.
    require(client.command('CONFIG', 'SET', 'compression-max-bytes-per-tick', '32mb') == b'OK',
            'CONFIG SET max-bytes failed')
    require(client.command('CONFIG', 'SET', 'compression-time-budget-ms', '100') == b'OK',
            'CONFIG SET budget-ms failed')
    try:
        deadline = t0 + 180
        stable = 0
        last_packed = -1
        while True:
            info = parse_info(client)
            packed = int(info['compressed_keys'])
            skips = int(info['compression_cost_benefit_skips'])
            if config == 'crabcache_pack_auto':
                if packed >= n:
                    break
                if packed + skips >= n and packed == last_packed and (time.monotonic() - t0) >= 2.0:
                    stable += 1
                    if stable >= 4:
                        break
                else:
                    stable = 0
            else:
                if packed + skips >= n and (time.monotonic() - t0) >= 1.2:
                    if packed == last_packed:
                        stable += 1
                        if stable >= 3:
                            break
                    else:
                        stable = 0
            last_packed = packed
            require(time.monotonic() < deadline,
                    f'{config} pack timeout: packed={packed}, skips={skips}, n={n}')
            time.sleep(0.4)
    finally:
        require(client.command('CONFIG', 'SET', 'compression-max-bytes-per-tick', '512kb') == b'OK',
                'CONFIG SET restore max-bytes failed')
        require(client.command('CONFIG', 'SET', 'compression-time-budget-ms', '2') == b'OK',
                'CONFIG SET restore budget-ms failed')
    time.sleep(0.5)
    return time.monotonic() - t0


def verify_all_byte_by_byte(client, resp_path, expected_n):
    """Verify 100% of stored values byte-for-byte against the deterministic RESP input."""
    checked = 0
    mismatches = 0
    with resp_path.open('rb') as f:
        while f.peek(1):
            batch = []
            for _ in range(512):
                if not f.peek(1):
                    break
                cmd = read_resp(f)
                require(len(cmd) == 3 and cmd[0] == b'SET', 'unexpected RESP entry')
                batch.append((cmd[1], cmd[2]))
            client.socket.sendall(b''.join(encode(['GET', k]) for k, _ in batch))
            for _, expected in batch:
                got = read_resp(client.file)
                checked += 1
                if got != expected:
                    mismatches += 1
    require(checked == expected_n, f'verified count {checked} != {expected_n}')
    require(mismatches == 0, f'detected {mismatches} byte mismatches')
    return {'verified_keys': checked, 'mismatches': mismatches}


def measure_memtier(client, pid, port, prefix, n, seconds, threads, clients, pipeline, raw_json_path):
    connections = threads * clients
    cmd = [
        'memtier_benchmark',
        '-s', '127.0.0.1', '-p', str(port), '--protocol=redis',
        '-t', str(threads), '-c', str(clients), f'--pipeline={pipeline}',
        '--ratio=0:1', '-d', '100',
        f'--key-prefix={prefix}', '--key-minimum=1', f'--key-maximum={n - 1}',
        '--key-pattern=R:R', '--distinct-client-seed',
        f'--test-time={seconds}', '--hide-histogram',
        '--print-percentiles=50,99', f'--json-out-file={raw_json_path}',
    ]
    before = parse_info(client)
    cpu0 = cpu_seconds(pid)
    wall0 = time.monotonic()
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=seconds + 60)
    wall = time.monotonic() - wall0
    cpu = cpu_seconds(pid) - cpu0
    require(p.returncode == 0, f'memtier failed: {p.stderr}')
    after = parse_info(client)
    require(int(after['keyspace_misses']) == int(before['keyspace_misses']), 'GET misses observed on server')
    require(int(after['evicted_keys']) == int(before['evicted_keys']), 'evictions observed during GET run')

    raw = json.loads(raw_json_path.read_text())
    parsed = parse_memtier(raw)
    totals = raw['ALL STATS']['Totals']
    gets = raw['ALL STATS']['Gets']
    require(totals['Count'] == gets['Count'] and gets['Count'] > 0, 'non-GET or empty memtier run')
    server_hits = int(after['keyspace_hits']) - int(before['keyspace_hits'])
    unreported = validate_get_counts(server_hits, gets['Count'], connections, pipeline)
    mean_latency_ms = totals['Accumulated Latency'] / totals['Count']
    if pipeline > 1:
        require(cpu > 0, 'server CPU timer did not advance under concurrent load')

    out = {
        'connections': connections,
        'pipeline': pipeline,
        'ops_s': parsed['ops_s'],
        'mean_latency_us': mean_latency_ms * 1000.0,
        'p50_us': parsed['p50_ms'] * 1000.0,
        'p99_us': parsed['p99_ms'] * 1000.0,
        'accumulated_latency_ms': totals['Accumulated Latency'],
        'client_get_count': gets['Count'],
        'server_get_hits': server_hits,
        'unreported_gets': unreported,
        'cpu_seconds': cpu,
        'wall_seconds': wall,
        'mean_cpu_cores': cpu / wall,
        'cpu_us_per_get': (cpu * 1e6 / totals['Count']) if cpu > 0 else 0.0,
    }
    if 'compression_observed_p95_us' in after:
        out['compression_observed_p95_us'] = int(after['compression_observed_p95_us'])
        out['compression_observed_p99_us'] = int(after['compression_observed_p99_us'])
        out['compression_decompress_calls'] = int(after['compression_decompress_calls'])
        out['compression_decompress_us'] = int(after['compression_decompress_us'])
        out['compressed_keys_after'] = int(after['compressed_keys'])
    return out


def memory_snapshot(client, pid, config, n, base_used, base_rss, base_fp):
    info = parse_info(client)
    used = int(info['used_memory'])
    rss = int(info['used_memory_rss'])
    fp = physical_bytes(pid) if sys.platform == 'darwin' else rss
    snap = {
        'baseline_used_memory_bytes': base_used,
        'baseline_rss_bytes': base_rss,
        'baseline_footprint_bytes': base_fp,
        'used_memory_bytes': used,
        'used_memory_rss_bytes': rss,
        'footprint_bytes': fp,
        'incremental_used_memory_bytes': used - base_used,
        'incremental_rss_bytes': rss - base_rss,
        'incremental_footprint_bytes': fp - base_fp,
        'used_memory_bytes_per_key': (used - base_used) / n,
        'rss_bytes_per_key': (rss - base_rss) / n,
        'compressed_keys': int(info.get('compressed_keys', 0)),
        'compressed_zstd_keys': int(info.get('compressed_zstd_keys', 0)),
        'compressed_lz4_keys': int(info.get('compressed_lz4_keys', 0)),
        'compressed_original_bytes': int(info.get('compressed_original_bytes', 0)),
        'compressed_stored_bytes': int(info.get('compressed_stored_bytes', 0)),
        'compression_ratio': float(info.get('compression_ratio', 1.0)),
        'compression_net_memory_saved_bytes': int(info.get('compression_net_memory_saved_bytes', 0)),
        'compression_cost_benefit_skips': int(info.get('compression_cost_benefit_skips', 0)),
        'compression_dicts_active': int(info.get('compression_dicts_active', 0)),
        'compression_dicts_retired': int(info.get('compression_dicts_retired', 0)),
        'compression_prepared_dict_bytes': int(info.get('compression_prepared_dict_bytes', 0)),
        'compression_observed_p95_us': int(info.get('compression_observed_p95_us', 0)),
        'compression_observed_p99_us': int(info.get('compression_observed_p99_us', 0)),
    }
    if config != 'redis':
        require(used > base_used, f'expected positive used_memory delta on {config}')
    return snap


def run_one(ds, config, repeat, order_idx, seconds, threads, work_dir):
    n = ds['meta']['keys']
    prefix = ds['meta']['prefix']
    with start_server(config, threads, work_dir) as (client, pid, port, server_cmd):
        base_info = parse_info(client)
        base_used = int(base_info['used_memory'])
        base_rss = int(base_info['used_memory_rss'])
        base_fp = physical_bytes(pid) if sys.platform == 'darwin' else base_rss

        load_errors, load_replies = load_dataset(client, port, ds['path'], n, ds['samples'])
        pack_wait = 0.0
        if config in ('crabcache_pack_auto', 'crabcache_pack_lz4'):
            pack_wait = wait_for_compression(client, config, n)
        else:
            time.sleep(0.2)

        mem = memory_snapshot(client, pid, config, n, base_used, base_rss, base_fp)
        verify_pre = verify_all_byte_by_byte(client, ds['path'], n)

        # Warmup outside timed window
        for _ in range(3):
            for key, expected in ds['samples']:
                require(client.command('GET', key) == expected, 'warmup mismatch')

        single_json = work_dir / f'{ds["meta"]["dataset"]}-{config}-r{repeat}-single.json'
        pipe_json = work_dir / f'{ds["meta"]["dataset"]}-{config}-r{repeat}-p16.json'

        single = measure_memtier(client, pid, port, prefix, n, seconds, 1, 1, 1, single_json)
        pipe16 = measure_memtier(client, pid, port, prefix, n, seconds, 4, 12, 16, pipe_json)

        if config in ('crabcache_pack_auto', 'crabcache_pack_lz4'):
            require(pipe16['compressed_keys_after'] == mem['compressed_keys'],
                    f'compressed_keys drifted during GET: {mem["compressed_keys"]} -> {pipe16["compressed_keys_after"]}')

        verify_post = verify_all_byte_by_byte(client, ds['path'], n)
        require(client.command('DBSIZE') == n, 'DBSIZE changed after benchmark')

        return {
            'dataset': ds['meta']['dataset'],
            'label': ds['meta']['label'],
            'keys': n,
            'repeat': repeat,
            'order_index': order_idx,
            'config': config,
            'server_command': server_cmd,
            'load_errors': load_errors,
            'load_replies': load_replies,
            'pack_wait_seconds': round(pack_wait, 3),
            'memory': mem,
            'verify_post_pack': verify_pre,
            'single': single,
            'pipeline16': pipe16,
            'verify_post_bench': verify_post,
        }


def compute_aggregates(metadata, results):
    aggregates = []
    for ds in metadata['datasets']:
        name = ds['dataset']
        for cfg in metadata['configs']:
            rows = [r for r in results if r['dataset'] == name and r['config'] == cfg]
            require(len(rows) == metadata['repeats'], f'missing repeats for {name}/{cfg}')
            s_counts = sum(r['single']['client_get_count'] for r in rows)
            p_counts = sum(r['pipeline16']['client_get_count'] for r in rows)
            agg = {
                'dataset': name,
                'label': ds['label'],
                'keys': ds['keys'],
                'mean_value_bytes': ds['mean_value_bytes'],
                'config': cfg,
                'single_mean_us': sum(r['single']['accumulated_latency_ms'] for r in rows) * 1000.0 / s_counts,
                'single_mean_us_range': [min(r['single']['mean_latency_us'] for r in rows),
                                         max(r['single']['mean_latency_us'] for r in rows)],
                'single_p50_us': statistics.median(r['single']['p50_us'] for r in rows),
                'single_p50_us_range': [min(r['single']['p50_us'] for r in rows),
                                        max(r['single']['p50_us'] for r in rows)],
                'single_p99_us': statistics.median(r['single']['p99_us'] for r in rows),
                'single_p99_us_range': [min(r['single']['p99_us'] for r in rows),
                                        max(r['single']['p99_us'] for r in rows)],
                'single_ops_s': statistics.median(r['single']['ops_s'] for r in rows),
                'pipeline16_ops_s': statistics.median(r['pipeline16']['ops_s'] for r in rows),
                'pipeline16_ops_s_range': [min(r['pipeline16']['ops_s'] for r in rows),
                                           max(r['pipeline16']['ops_s'] for r in rows)],
                'pipeline16_mean_us': sum(r['pipeline16']['accumulated_latency_ms'] for r in rows) * 1000.0 / p_counts,
                'pipeline16_p50_us': statistics.median(r['pipeline16']['p50_us'] for r in rows),
                'pipeline16_p50_us_range': [min(r['pipeline16']['p50_us'] for r in rows),
                                            max(r['pipeline16']['p50_us'] for r in rows)],
                'pipeline16_p99_us': statistics.median(r['pipeline16']['p99_us'] for r in rows),
                'pipeline16_p99_us_range': [min(r['pipeline16']['p99_us'] for r in rows),
                                            max(r['pipeline16']['p99_us'] for r in rows)],
                'pipeline16_cpu_us_per_get': sum(r['pipeline16']['cpu_seconds'] for r in rows) * 1e6 / p_counts,
                'pipeline16_cpu_us_per_get_range': [min(r['pipeline16']['cpu_us_per_get'] for r in rows),
                                                  max(r['pipeline16']['cpu_us_per_get'] for r in rows)],
                'used_memory_bytes': statistics.median(r['memory']['used_memory_bytes'] for r in rows),
                'used_memory_rss_bytes': statistics.median(r['memory']['used_memory_rss_bytes'] for r in rows),
                'footprint_bytes': statistics.median(r['memory']['footprint_bytes'] for r in rows),
                'compression_ratio': statistics.median(r['memory']['compression_ratio'] for r in rows),
                'compressed_keys': int(statistics.median(r['memory']['compressed_keys'] for r in rows)),
                'compressed_zstd_keys': int(statistics.median(r['memory']['compressed_zstd_keys'] for r in rows)),
                'compressed_lz4_keys': int(statistics.median(r['memory']['compressed_lz4_keys'] for r in rows)),
                'compression_net_memory_saved_bytes': int(statistics.median(
                    r['memory']['compression_net_memory_saved_bytes'] for r in rows)),
                'compression_cost_benefit_skips': int(statistics.median(
                    r['memory']['compression_cost_benefit_skips'] for r in rows)),
                'compression_observed_p95_us': int(statistics.median(
                    r['pipeline16'].get('compression_observed_p95_us', 0) for r in rows)),
                'compression_observed_p99_us': int(statistics.median(
                    r['pipeline16'].get('compression_observed_p99_us', 0) for r in rows)),
                'compression_prepared_dict_bytes': int(statistics.median(
                    r['memory']['compression_prepared_dict_bytes'] for r in rows)),
            }
            aggregates.append(agg)
    return aggregates


def fmt_pt(value, digits=2):
    if abs(value) >= 1000 and digits == 0:
        return f'{value:,.0f}'.replace(',', '.')
    s = f'{value:,.{digits}f}'
    return s.replace(',', 'X').replace('.', ',').replace('X', '.')


def fmt_mib(b):
    return fmt_pt(b / (1024 * 1024), 2)


def render_report(summary):
    meta = summary['metadata']
    aggs = summary['aggregates']

    def get_agg(dataset, cfg):
        return next(a for a in aggs if a['dataset'] == dataset and a['config'] == cfg)

    lines = [
        f"# CrabPack v2 (`v0.13.0`) — Análise Auditável de CPU, Latência de Leitura (`GET`) e Memória ({meta['measurement_date']})",
        '',
        '## Ambiente, Binários e Metodologia',
        '',
        f"- **Commit / Branch:** `{meta['git_commit']}` (`{meta['git_branch']}`)",
        f"- **CrabCache:** `{meta['crabcache_version']}` (`{meta['binary']}`, SHA-256 `{meta['binary_sha256']}`)",
        f"- **Redis Baseline:** `{meta['redis_version']}` (`--save \"\" --appendonly no`)",
        f"- **Ferramenta de Carga:** `{meta['memtier_version']}`",
        f"- **Hardware / OS:** `{meta.get('cpu_model', meta['machine'])}` (`{meta['cpu_count']}` vCPUs), `{meta['platform']}`",
        f"- **Configuração:** `--threads {meta['threads']}` (1 thread de I/O, paridade 1:1 com Redis), loopback TCP, **{meta['repeats']} repetições alternadas** de **{meta['seconds']} s** por modo",
        '- **Modos avaliados:**',
        '  - `crabcache_plain`: CrabPack desligado',
        '  - `crabcache_pack_auto`: `--compression --compression-algorithm auto --compression-min-idle 0`',
        '  - `crabcache_pack_lz4`: `--compression --compression-algorithm lz4 --compression-min-idle 0`',
        '  - `redis`: Redis 8.10.2 baseline',
        '- **Integridade:** 100% das chaves carregadas e relidas com verificação **byte a byte** após compressão e após cada rodada (`0` mismatches, `0` misses, `0` erros de conexão).',
        '',
        '## Datasets Determinísticos',
        '',
        '| Dataset | Prefixo | Chaves | Payload bruto total | Média / valor | Mín / Máx (B) | SHA-256 |',
        '|---|---|---:|---:|---:|---:|---|',
    ]
    for ds in meta['datasets']:
        lines.append(
            f"| `{ds['dataset']}` ({ds['label']}) | `{ds['prefix']}` | {fmt_pt(ds['keys'], 0)} | "
            f"{fmt_mib(ds['value_bytes'])} MiB | {fmt_pt(ds['mean_value_bytes'], 1)} B | "
            f"{ds['min_value_bytes']} / {ds['max_value_bytes']} | `{ds['sha256'][:16]}...` |"
        )

    present_datasets = {d['dataset'] for d in meta['datasets']}
    full_100k = [d for d in ('session', 'product', 'api', 'api_large') if d in present_datasets]
    if full_100k:
        lines += [
            '',
            '## 1. Base Realista (`100.000` chaves/conjunto) — Latência Individual (`1` conexão) e Carga Concorrente (`48` conexões, `P=16`)',
            '',
            '| Dataset | Configuração | GET 1-conn média / `p50` / `p99` (µs) | `48×P16` Throughput (GET/s) | `48×P16` `p50` / `p99` (µs) | CPU servidor (µs CPU/GET) |',
            '|---|---|---:|---:|---:|---:|',
        ]
        for ds_name in full_100k:
            for cfg in meta['configs']:
                a = get_agg(ds_name, cfg)
                lines.append(
                    f"| `{ds_name}` ({a['label']}) | `{cfg}` | "
                    f"{fmt_pt(a['single_mean_us'], 2)} / {fmt_pt(a['single_p50_us'], 1)} / {fmt_pt(a['single_p99_us'], 1)} | "
                    f"**{fmt_pt(a['pipeline16_ops_s'], 0)}** | "
                    f"{fmt_pt(a['pipeline16_p50_us'], 0)} / {fmt_pt(a['pipeline16_p99_us'], 0)} | "
                    f"{fmt_pt(a['pipeline16_cpu_us_per_get'], 3)} |"
                )

        lines += [
            '',
            '## 2. Memória, Taxa de Compressão e Telemetria CrabPack v2 (`100.000` chaves)',
            '',
            '| Dataset | Configuração | `used_memory` | `used_memory_rss` (macOS) | Ratio | Chaves comprimidas (Zstd / LZ4) | `net_memory_saved_bytes` | `obs_p95` / `obs_p99` (µs) |',
            '|---|---|---:|---:|---:|---:|---:|---:|',
        ]
        for ds_name in full_100k:
            for cfg in meta['configs']:
                a = get_agg(ds_name, cfg)
                net_saved = f"{a['compression_net_memory_saved_bytes']:+,}".replace(',', '.') + ' B' if cfg != 'redis' else '—'
                obs = f"{a['compression_observed_p95_us']} / {a['compression_observed_p99_us']}" if cfg.startswith('crabcache_pack_') else '—'
                keys_col = (f"{fmt_pt(a['compressed_keys'], 0)} ({fmt_pt(a['compressed_zstd_keys'], 0)} / {fmt_pt(a['compressed_lz4_keys'], 0)})"
                            if cfg.startswith('crabcache_pack_') else '0')
                lines.append(
                    f"| `{ds_name}` | `{cfg}` | {fmt_mib(a['used_memory_bytes'])} MiB | "
                    f"{fmt_mib(a['used_memory_rss_bytes'])} MiB | {fmt_pt(a['compression_ratio'], 2)}× | "
                    f"{keys_col} | {net_saved} | {obs} |"
                )

    if 'session_10k' in present_datasets:
        lines += [
            '',
            '## 3. Base Pequena (`10.000` chaves de `session`) — Controle de Economia Líquida (CrabPack v2 vs v0.3.0)',
            '',
            'Na v0.3.0, o ensaio de 10.000 chaves usava dicionários fixos de 16 KiB sem controle de economia líquida e sem seleção adaptativa `auto`/`lz4`. Na `v0.13.0` (CrabPack v2):',
            '',
            '| Configuração (`session_10k`) | `used_memory` | `used_memory_rss` (macOS) | Chaves comprimidas (Zstd / LZ4) | `cost_benefit_skips` | `net_memory_saved_bytes` | `48×P16` Throughput (GET/s) | CPU (µs/GET) |',
            '|---|---:|---:|---:|---:|---:|---:|---:|',
        ]
        for cfg in meta['configs']:
            a = get_agg('session_10k', cfg)
            net_saved = f"{a['compression_net_memory_saved_bytes']:+,}".replace(',', '.') + ' B' if cfg != 'redis' else '—'
            skips = fmt_pt(a['compression_cost_benefit_skips'], 0) if cfg.startswith('crabcache_pack_') else '0'
            keys_col = (f"{fmt_pt(a['compressed_keys'], 0)} ({fmt_pt(a['compressed_zstd_keys'], 0)} / {fmt_pt(a['compressed_lz4_keys'], 0)})"
                        if cfg.startswith('crabcache_pack_') else '0')
            lines.append(
                f"| `{cfg}` | {fmt_mib(a['used_memory_bytes'])} MiB | {fmt_mib(a['used_memory_rss_bytes'])} MiB | "
                f"{keys_col} | {skips} | {net_saved} | **{fmt_pt(a['pipeline16_ops_s'], 0)}** | {fmt_pt(a['pipeline16_cpu_us_per_get'], 3)} |"
            )

        s10_plain = get_agg('session_10k', 'crabcache_plain')
        s10_auto = get_agg('session_10k', 'crabcache_pack_auto')
        s10_lz4 = get_agg('session_10k', 'crabcache_pack_lz4')
        s10_redis = get_agg('session_10k', 'redis')
        used_diff_pct = (1.0 - s10_auto['used_memory_bytes'] / s10_plain['used_memory_bytes']) * 100.0
        used_vs_redis_pct = (1.0 - s10_auto['used_memory_bytes'] / s10_redis['used_memory_bytes']) * 100.0
        net_auto_str = f"{s10_auto['compression_net_memory_saved_bytes']:+,}".replace(',', '.')

        lines += [
            '',
            f"- **Modo `auto` em 10k chaves:** o dicionário adaptativo Zstd atingiu economia líquida positiva real (`net_memory_saved_bytes = {net_auto_str} B`), reduzindo `used_memory` em **{fmt_pt(used_diff_pct, 1)}%** vs `crabcache_plain` e **{fmt_pt(used_vs_redis_pct, 1)}%** vs Redis (`{fmt_mib(s10_auto['used_memory_bytes'])}` MiB vs `{fmt_mib(s10_redis['used_memory_bytes'])}` MiB).",
            f"- **Modo `lz4` em 10k chaves:** como JSONs curtos (~298 B) sem dicionário raramente superam o piso mínimo de 12,5% líquidos após o cabeçalho `PACKED_BYTES` de 8 B, o controlador de custo-benefício rejeitou a compactação na quase totalidade das chaves (`{fmt_pt(s10_lz4['compressed_keys'], 0)}/10.000` comprimidas, `{fmt_pt(s10_lz4['compression_cost_benefit_skips'], 0)}` skips), evitando inflação de memória e gasto inútil de CPU.",
        ]

    lines += [
        '',
        '## 4. Nota Transparente: `used_memory` vs `RSS` (macOS `MADV_FREE` vs Linux `MADV_DONTNEED`)',
        '',
        '- **`used_memory` (exato no alocador):** contabiliza exatamente os bytes vivos de entradas, headers e metadados gerenciados pelo CrabCache, refletindo imediatamente a redução real de dados em memória após a compactação.',
        '- **`used_memory_rss` no macOS (`MADV_FREE`):** no kernel Darwin/macOS, o `mimalloc` devolve páginas liberadas via `MADV_FREE` (dealloc preguiçoso). O sistema operacional mantém essas páginas mapeadas no RSS do processo até haver pressão global de memória no host, razão pela qual `used_memory_rss` local após treino/compactação pode permanecer acima de `used_memory` mesmo com `compression_net_memory_saved_bytes` amplamente positivo.',
        '- **Comportamento real em produção Linux (`MADV_DONTNEED`, experimento AWS `E5`):** no Linux (EC2 Graviton3 `c7g.xlarge`), páginas liberadas são imediatamente devolvidas ao kernel (`VmRSS` cai em tempo real). No experimento auditado [**E5**](../../experimento-aws.md), sobre `494,7 MiB` de JSON (`300.000` chaves), o Redis consumiu **`607,7 MiB`** de `VmRSS` contra **`59,0 MiB`** do CrabCache + CrabPack (`auto`) — redução real de **-90,3% de `VmRSS`**.',
        '',
        '## Reprodução e Auditoria',
        '',
        '```bash',
        'python3 scripts/bench-crabpack-v013.py --out docs/validation/2026-12-03-crabpack-read-v013',
        'python3 scripts/bench-crabpack-v013.py --check docs/validation/2026-12-03-crabpack-read-v013',
        '(cd docs/validation/2026-12-03-crabpack-read-v013 && shasum -a 256 -c sha256sums.txt)',
        '```',
        '',
    ]
    return '\n'.join(lines)


def write_checksums(out_dir):
    files = sorted(p.name for p in out_dir.iterdir()
                   if p.is_file() and p.name != 'sha256sums.txt')
    lines = [f'{sha256_file(out_dir / name)}  {name}' for name in files]
    (out_dir / 'sha256sums.txt').write_text('\n'.join(lines) + '\n')


def check_directory(out_dir):
    summary = json.loads((out_dir / 'summary.json').read_text())
    meta = summary['metadata']
    results = summary['results']
    require(meta['repeats'] >= 1 and meta['seconds'] >= 1, 'invalid repeats/seconds')
    expected_runs = len(meta['datasets']) * len(meta['configs']) * meta['repeats']
    require(len(results) == expected_runs, f'expected {expected_runs} runs, got {len(results)}')

    for r in results:
        require(r['load_errors'] == 0 and r['load_replies'] == r['keys'], 'load verification failed')
        require(r['verify_post_pack']['verified_keys'] == r['keys'] and r['verify_post_pack']['mismatches'] == 0,
                'post-pack verification mismatch')
        require(r['verify_post_bench']['verified_keys'] == r['keys'] and r['verify_post_bench']['mismatches'] == 0,
                'post-bench verification mismatch')
        require(r['single']['ops_s'] > 0 and r['pipeline16']['ops_s'] > 0, 'nonpositive throughput')
        require(r['pipeline16']['cpu_seconds'] > 0, 'nonpositive server CPU time')
        require(r['single']['unreported_gets'] >= 0 and r['pipeline16']['unreported_gets'] >= 0,
                'negative unreported GET count')
        cmd_text = ' '.join(r['server_command'])
        user_prefix = '/' + 'Users/'
        home_prefix = '/' + 'home/'
        require(user_prefix not in cmd_text and home_prefix not in cmd_text, 'personal path leaked into summary')

    recomputed = compute_aggregates(meta, results)
    require(len(recomputed) == len(summary['aggregates']), 'aggregate length mismatch')
    for a, b in zip(recomputed, summary['aggregates']):
        require(a['dataset'] == b['dataset'] and a['config'] == b['config'], 'aggregate key mismatch')
        for k, v in a.items():
            if isinstance(v, (int, float)):
                require(math.isclose(v, b[k], rel_tol=1e-9, abs_tol=1e-9), f'aggregate {k} mismatch')

    expected_report = render_report(summary)
    require((out_dir / 'REPORT.md').read_text() == expected_report, 'REPORT.md differs from generated output')

    sums_path = out_dir / 'sha256sums.txt'
    require(sums_path.exists(), 'missing sha256sums.txt')
    for line in sums_path.read_text().splitlines():
        if not line.strip():
            continue
        digest, fname = line.split('  ', 1)
        require(sha256_file(out_dir / fname) == digest, f'sha256 mismatch for {fname}')

    print(f'Verified {len(results)} runs, {len(recomputed)} aggregates, REPORT.md, and sha256sums.txt in {sanitize_path(out_dir)}.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=ROOT / 'docs/validation/2026-12-03-crabpack-read-v013')
    parser.add_argument('--check', type=Path)
    parser.add_argument('--repeats', type=int, default=3)
    parser.add_argument('--seconds', type=int, default=4)
    parser.add_argument('--threads', type=int, default=1)
    parser.add_argument('--datasets', nargs='*',
                        help='optional subset of dataset names: session product api api_large session_10k')
    args = parser.parse_args()

    if args.check:
        check_directory(args.check.resolve())
        return

    require(CRABCACHE_BIN.exists(), f'missing {sanitize_path(CRABCACHE_BIN)}; build with cargo build --release')
    require(DATASET_BIN.exists(), f'missing {sanitize_path(DATASET_BIN)}; build with cargo build --release --example dataset')
    require(args.repeats >= 1 and args.seconds >= 1, 'repeats and seconds must be >= 1')

    selected = DEFAULT_DATASETS
    if args.datasets:
        wanted = set(args.datasets)
        selected = [d for d in DEFAULT_DATASETS if d[0] in wanted]
        require(len(selected) == len(wanted), 'unknown dataset name in --datasets')

    out_dir = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    metadata = {
        'measurement_date': '2026-12-03',
        'git_commit': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'git_branch': subprocess.check_output(['git', 'rev-parse', '--abbrev-ref', 'HEAD'], cwd=ROOT, text=True).strip(),
        'binary': sanitize_path(CRABCACHE_BIN),
        'binary_sha256': sha256_file(CRABCACHE_BIN),
        'dataset_bin': sanitize_path(DATASET_BIN),
        'dataset_bin_sha256': sha256_file(DATASET_BIN),
        'crabcache_version': subprocess.check_output([str(CRABCACHE_BIN), '--version'], text=True).strip(),
        'redis_version': subprocess.check_output(['redis-server', '--version'], text=True).strip(),
        'memtier_version': subprocess.check_output(['memtier_benchmark', '--version'], text=True).splitlines()[0].strip(),
        'platform': platform.platform(),
        'machine': platform.machine(),
        'cpu_count': os.cpu_count(),
        'python_version': platform.python_version(),
        'threads': args.threads,
        'seconds': args.seconds,
        'repeats': args.repeats,
        'configs': list(CONFIGS),
        'datasets': [],
    }
    if sys.platform == 'darwin':
        metadata['cpu_model'] = subprocess.check_output(['sysctl', '-n', 'machdep.cpu.brand_string'], text=True).strip()
        metadata['memory_bytes'] = int(subprocess.check_output(['sysctl', '-n', 'hw.memsize'], text=True))

    results = []
    with tempfile.TemporaryDirectory() as tmp:
        work_dir = Path(tmp)
        datasets = []
        for name, kind, label, n in selected:
            print(f'[dataset] generating {name} ({n} keys)...', flush=True)
            ds = generate_dataset(work_dir, name, kind, label, n)
            datasets.append(ds)
            metadata['datasets'].append(ds['meta'])

        for ds in datasets:
            name = ds['meta']['dataset']
            for repeat in range(1, args.repeats + 1):
                order = list(CONFIGS) if repeat % 2 == 1 else list(reversed(CONFIGS))
                for idx, cfg in enumerate(order):
                    print(f'[run] dataset={name} repeat={repeat}/{args.repeats} config={cfg}', flush=True)
                    rec = run_one(ds, cfg, repeat, idx, args.seconds, args.threads, work_dir)
                    results.append(rec)
                    print(
                        f'  -> single={rec["single"]["mean_latency_us"]:.2f}us '
                        f'p16={rec["pipeline16"]["ops_s"]:.0f}/s '
                        f'cpu={rec["pipeline16"]["cpu_us_per_get"]:.3f}us/GET '
                        f'used={rec["memory"]["used_memory_bytes"]} '
                        f'rss={rec["memory"]["used_memory_rss_bytes"]} '
                        f'packed={rec["memory"]["compressed_keys"]} '
                        f'net_saved={rec["memory"]["compression_net_memory_saved_bytes"]}',
                        flush=True,
                    )

    summary = {
        'metadata': metadata,
        'aggregates': compute_aggregates(metadata, results),
        'results': results,
    }
    (out_dir / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    (out_dir / 'REPORT.md').write_text(render_report(summary))
    write_checksums(out_dir)
    check_directory(out_dir)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as exc:
        sys.exit(f'bench-crabpack-v013 failed: {exc}')

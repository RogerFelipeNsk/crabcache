/* CrabCache Interactive Guide — Module 1 (Fundamentals & Basic Operations) */

const DISPLAY_SHARDS = 16;

const state = {
  step: 0,
  running: false,
  threads: 4,
  totalShards: 256,
  maxMemoryMb: 1024,
  backlog: 4096,
  conns: 0,
  pipeline: 1,
  lastHitBucket: -1,
  // Map<key, { key, value, prefix, gen, bucket, realShard, bytes, expiresAt: number|null, lfu: number }>
  entries: new Map(),
  // Map<prefix, { gen: number, hits: number, misses: number, invalidations: number }>
  prefixes: new Map(),
  logs: [],
  race: { crabPct: 0, redisPct: 0, crabLabel: "Pronto", redisLabel: "Pronto" },
};

/* ---------- Utility helpers ---------- */

function fnvHash(str) {
  let h = 2166136261 >>> 0;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 16777619) >>> 0;
  }
  return h >>> 0;
}

function extractPrefix(key) {
  const idx = key.indexOf(":");
  return idx > 0 ? key.slice(0, idx + 1) : "__other__";
}

function getOrCreatePrefix(prefix) {
  if (!state.prefixes.has(prefix)) {
    state.prefixes.set(prefix, { gen: 0, hits: 0, misses: 0, invalidations: 0 });
  }
  return state.prefixes.get(prefix);
}

function fmtBytes(b) {
  if (b < 1024) return `${b} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KiB`;
  return `${(b / (1024 * 1024)).toFixed(2)} MiB`;
}

function nowMs() {
  return Date.now();
}

function isStaleOrExpired(entry) {
  const p = state.prefixes.get(entry.prefix);
  if (p && entry.gen < p.gen) return "prefix_invalidated";
  if (entry.expiresAt !== null && nowMs() >= entry.expiresAt) return "expired";
  return null;
}

function addLog(text, level = "ok") {
  const ts = new Date().toLocaleTimeString("pt-BR", { hour12: false });
  state.logs.unshift({ ts, text, level });
  if (state.logs.length > 40) state.logs.pop();
  renderLogs();
}

/* ---------- Core simulated CrabCache operations ---------- */

function bootServer(threads, maxMemoryMb) {
  state.running = true;
  state.threads = threads;
  state.totalShards = 64 * threads;
  state.maxMemoryMb = maxMemoryMb;
  state.conns = Math.max(state.conns, 1);
  addLog(
    `BOOT: mimalloc pronto | ${threads} threads de I/O | ${state.totalShards} shards independentes | TCP backlog=${state.backlog} | maxmemory=${maxMemoryMb} MiB`,
    "accent"
  );
  renderAll();
}

function stopServer() {
  state.running = false;
  state.conns = 0;
  state.entries.clear();
  state.prefixes.clear();
  state.lastHitBucket = -1;
  addLog("SHUTDOWN: servidor encerrado e memória devolvida ao SO.", "warn");
  renderAll();
}

function ensureRunning() {
  if (!state.running) {
    bootServer(state.threads, state.maxMemoryMb);
  }
}

function cmdSet(key, value, ttlSec = null) {
  ensureRunning();
  const hash = fnvHash(key);
  const realShard = hash & (state.totalShards - 1);
  const bucket = realShard % DISPLAY_SHARDS;
  const prefix = extractPrefix(key);
  const pMeta = getOrCreatePrefix(prefix);

  // CrabCache layout: 16B Entry + 1 contiguous allocation (key + value + optional 8B TTL)
  const ttlBytes = ttlSec && ttlSec > 0 ? 8 : 0;
  const bytes = 16 + key.length + value.length + ttlBytes;
  const expiresAt = ttlSec && ttlSec > 0 ? nowMs() + ttlSec * 1000 : null;

  state.entries.set(key, {
    key,
    value,
    prefix,
    gen: pMeta.gen,
    bucket,
    realShard,
    bytes,
    expiresAt,
    lfu: 1,
  });

  state.lastHitBucket = bucket;
  addLog(
    `SET "${key}" (${value.length} B${ttlSec ? `, EX ${ttlSec}s` : ""}) → Shard #${realShard} | Entry 16B + 1 bloco (${bytes} B) | gen=${pMeta.gen}`,
    "accent"
  );
  renderMemoryInspector("SET", { key, value, bytes, realShard, ttlBytes, gen: pMeta.gen });
  renderAll();
  return "+OK";
}

function cmdGet(key) {
  ensureRunning();
  const hash = fnvHash(key);
  const realShard = hash & (state.totalShards - 1);
  const bucket = realShard % DISPLAY_SHARDS;
  state.lastHitBucket = bucket;

  const entry = state.entries.get(key);
  const prefix = extractPrefix(key);
  const pMeta = getOrCreatePrefix(prefix);

  if (!entry) {
    pMeta.misses++;
    addLog(`GET "${key}" → Shard #${realShard} → MISS (nil)`, "warn");
    renderMemoryInspector("MISS", { key, realShard, reason: "Chave não existe no shard" });
    renderAll();
    return "(nil)";
  }

  const staleReason = isStaleOrExpired(entry);
  if (staleReason) {
    state.entries.delete(key);
    pMeta.misses++;
    const label =
      staleReason === "expired"
        ? "TTL vencido (expiração preguiçosa removeu na hora!)"
        : `Geração antiga (entry.gen=${entry.gen} < prefix.gen=${pMeta.gen}) — limpeza preguiçosa!`;
    addLog(`GET "${key}" → Shard #${realShard} → MISS (${label})`, "warn");
    renderMemoryInspector("MISS", { key, realShard, reason: label });
    renderAll();
    return "(nil)";
  }

  entry.lfu++;
  pMeta.hits++;
  addLog(
    `GET "${key}" → Shard #${realShard} → HIT "${entry.value}" (LFU=${entry.lfu})`,
    "ok"
  );
  renderMemoryInspector("GET", entry);
  renderAll();
  return `"${entry.value}"`;
}

function cmdDel(key) {
  ensureRunning();
  const entry = state.entries.get(key);
  if (!entry) {
    addLog(`DEL "${key}" → (integer) 0`, "warn");
    renderAll();
    return "(integer) 0";
  }
  state.lastHitBucket = entry.bucket;
  state.entries.delete(key);
  addLog(
    `DEL "${key}" → Shard #${entry.realShard} → swap_remove na Entry 16B + liberados ${entry.bytes} B`,
    "err"
  );
  renderMemoryInspector("DEL", entry);
  renderAll();
  return "(integer) 1";
}

function cmdTtl(key) {
  ensureRunning();
  const entry = state.entries.get(key);
  if (!entry) return "(integer) -2";
  const stale = isStaleOrExpired(entry);
  if (stale) {
    state.entries.delete(key);
    renderAll();
    return "(integer) -2";
  }
  if (entry.expiresAt === null) return "(integer) -1";
  const rem = Math.max(0, Math.ceil((entry.expiresAt - nowMs()) / 1000));
  return `(integer) ${rem}`;
}

function cmdPrefixDel(prefix) {
  ensureRunning();
  const normalized = prefix.endsWith(":") ? prefix : `${prefix}:`;
  const pMeta = getOrCreatePrefix(normalized);
  pMeta.gen += 1;
  pMeta.invalidations += 1;
  addLog(
    `PREFIX.DEL "${normalized}" → geração ${pMeta.gen - 1} → ${pMeta.gen} em O(1) (~211 µs)! Chaves antigas ficaram invisíveis instantaneamente.`,
    "accent"
  );
  renderMemoryInspector("PREFIX_DEL", { prefix: normalized, newGen: pMeta.gen });
  renderAll();
  return `(integer) ${pMeta.gen}`;
}

function backgroundExpireSweep() {
  if (!state.running) return;
  let cleaned = 0;
  for (const [k, entry] of state.entries.entries()) {
    if (isStaleOrExpired(entry)) {
      state.entries.delete(k);
      cleaned++;
    }
  }
  if (cleaned > 0) {
    addLog(`BACKGROUND expire_cycle: ${cleaned} chave(s) expirada(s)/invalidada(s) removida(s) da RAM.`, "ok");
    renderAll();
  }
}

/* ---------- Stage Views (Left Panel) ---------- */

const STAGES = [
  {
    title: "Etapa 1 — Provisionar a Máquina e Subir o CrabCache",
    render() {
      return `
        <h2>1. Provisionamento &amp; Boot do CrabCache</h2>
        <p>Antes de receber o primeiro dado, o CrabCache prepara sua arquitetura <strong>multi-thread</strong> e <strong>100% forkless</strong> na memória.</p>
        <div class="callout">
          <strong>Premissa chave vs Redis:</strong> o Redis executa comandos em 1 thread e usa <code>fork()</code> para snapshots (exigindo até 2× RAM). O CrabCache usa <strong>todos os núcleos</strong> e divide a memória em <code>64 × threads</code> shards independentes com <code>mimalloc</code>.
        </div>
        <ul class="concept-list">
          <li><strong>Shards independentes:</strong> 4 vCPUs criam <strong>256 shards</strong> — cada um com seu próprio cadeado leve.</li>
          <li><strong>TCP Backlog 4096:</strong> evita quedas de SYN em rajadas de conexões.</li>
          <li><strong>Ativação adaptativa:</strong> threads de I/O só acordam a cada <code>32</code> conexões.</li>
        </ul>
        <div class="control-box">
          <div class="form-row">
            <div class="field">
              <label>vCPUs (--threads)</label>
              <select id="in-threads">
                <option value="1" ${state.threads === 1 ? "selected" : ""}>1 vCPU (64 shards)</option>
                <option value="2" ${state.threads === 2 ? "selected" : ""}>2 vCPUs (128 shards)</option>
                <option value="4" ${state.threads === 4 ? "selected" : ""}>4 vCPUs (256 shards)</option>
                <option value="8" ${state.threads === 8 ? "selected" : ""}>8 vCPUs (512 shards)</option>
              </select>
            </div>
            <div class="field">
              <label>RAM (--maxmemory)</label>
              <select id="in-ram">
                <option value="256" ${state.maxMemoryMb === 256 ? "selected" : ""}>256 MiB</option>
                <option value="1024" ${state.maxMemoryMb === 1024 ? "selected" : ""}>1 GiB</option>
                <option value="4096" ${state.maxMemoryMb === 4096 ? "selected" : ""}>4 GiB</option>
              </select>
            </div>
          </div>
          <div class="form-row">
            <button id="act-boot" class="btn btn-primary">🚀 Iniciar CrabCache</button>
            <button id="act-stop" class="btn btn-secondary" ${state.running ? "" : "disabled"}>Desligar</button>
          </div>
        </div>
      `;
    },
    bind() {
      document.getElementById("act-boot").onclick = () => {
        const t = Number(document.getElementById("in-threads").value);
        const r = Number(document.getElementById("in-ram").value);
        bootServer(t, r);
        renderStage();
      };
      document.getElementById("act-stop").onclick = () => {
        stopServer();
        renderStage();
      };
    },
  },
  {
    title: "Etapa 2 — Conexão TCP, Threads de I/O e Protocolo RESP",
    render() {
      const activeThreads = state.running
        ? Math.min(state.threads, Math.max(1, Math.ceil(state.conns / 32)))
        : 0;
      return `
        <h2>2. Quando a Aplicação Conecta (TCP → RESP)</h2>
        <p>Qualquer cliente Redis (<code>redis-cli</code>, <code>go-redis</code>, <code>ioredis</code>) conecta na porta <code>6379</code> falando <strong>RESP2/RESP3</strong>.</p>
        <div class="callout cyan">
          <strong>Por que ativação adaptativa?</strong> Com poucas conexões (≤ 32), espalhar trabalho em muitas threads desperdiça cache L1/L2 da CPU. Conforme as conexões crescem, o CrabCache acorda novas threads automaticamente!
        </div>
        <div class="control-box">
          <div class="form-row">
            <div class="field">
              <label>Conexões simultâneas: <strong id="lbl-conns">${state.conns}</strong></label>
              <input id="in-conns" type="range" min="1" max="200" value="${Math.max(1, state.conns)}" />
            </div>
          </div>
          <div class="form-row">
            <button id="act-c1" class="btn btn-secondary">1 cliente</button>
            <button id="act-c40" class="btn btn-secondary">40 clientes</button>
            <button id="act-c120" class="btn btn-secondary">120 clientes</button>
            <button id="act-ping" class="btn btn-green">Enviar PING (P16)</button>
          </div>
          <div class="small mono" style="color:var(--muted)">
            Threads ativas agora: <strong>${activeThreads} / ${state.threads}</strong> (regra: 1 thread a cada 32 conexões)
          </div>
        </div>
        <p class="small" style="color:var(--muted)">
          <strong>Pipelining + Batch Write:</strong> se um cliente mandar 16 comandos juntos, a thread lê os 16, executa os 16 e devolve todas as respostas em <strong>1 único <code>write()</code></strong>.
        </p>
      `;
    },
    bind() {
      const setConns = (n) => {
        ensureRunning();
        state.conns = n;
        const active = Math.min(state.threads, Math.max(1, Math.ceil(n / 32)));
        addLog(`REDE: ${n} conexões ativas distribuídas em ${active}/${state.threads} threads de I/O (sem migração de socket).`, "ok");
        renderStage();
        renderAll();
      };
      document.getElementById("in-conns").oninput = (e) => setConns(Number(e.target.value));
      document.getElementById("act-c1").onclick = () => setConns(1);
      document.getElementById("act-c40").onclick = () => setConns(40);
      document.getElementById("act-c120").onclick = () => setConns(120);
      document.getElementById("act-ping").onclick = () => {
        ensureRunning();
        addLog(`RESP PIPELINE(16): 16× "*1\\r\\n$4\\r\\nPING\\r\\n" → respondidos em 1 único write() com 16× "+PONG\\r\\n".`, "accent");
      };
    },
  },
  {
    title: "Etapa 3 — Escrevendo Dados (SET) e Anatomia da Memória",
    render() {
      return `
        <h2>3. Escrevendo Dados (<code>SET</code>)</h2>
        <p>Quando você grava uma chave, o CrabCache calcula o hash (<code>aHash</code>), escolhe <strong>1 único shard</strong> e grava os dados em apenas <strong>1 alocação contígua</strong> + 1 <code>Entry</code> fixa de <strong>16 bytes</strong>.</p>
        <div class="control-box">
          <div class="form-row">
            <div class="field">
              <label>Chave (use prefixo:id)</label>
              <input id="in-key" value="user:42" />
            </div>
            <div class="field" style="max-width:110px">
              <label>TTL (seg)</label>
              <input id="in-ttl" type="number" min="0" value="25" />
            </div>
          </div>
          <div class="field">
            <label>Valor</label>
            <input id="in-val" value='{"nome":"Ana","plano":"pro"}' />
          </div>
          <div class="form-row">
            <button id="act-set" class="btn btn-primary">💾 Executar SET</button>
            <button id="act-sample" class="btn btn-secondary">+ Gravar 4 chaves exemplo</button>
          </div>
        </div>
        <div class="callout green">
          <strong>Observe à direita:</strong> apenas o shard da chave acende em laranja — todos os outros shards continuam 100% livres para outras threads! No painel de <em>Anatomia da Memória</em>, compare o bloco único do CrabCache com as várias alocações do Redis.
        </div>
      `;
    },
    bind() {
      document.getElementById("act-set").onclick = () => {
        const k = document.getElementById("in-key").value.trim() || "user:42";
        const v = document.getElementById("in-val").value;
        const ttl = Number(document.getElementById("in-ttl").value);
        cmdSet(k, v, ttl > 0 ? ttl : null);
      };
      document.getElementById("act-sample").onclick = () => {
        cmdSet("user:1", '{"nome":"Ana"}', 45);
        cmdSet("user:2", '{"nome":"Bruno"}', 45);
        cmdSet("session:a9", '{"token":"xyz","role":"admin"}', 15);
        cmdSet("product:77", '{"sku":"CRAB-01","preco":99}', null);
      };
    },
  },
  {
    title: "Etapa 4 — Leitura (GET), Remoção (DEL) e Expiração (TTL)",
    render() {
      return `
        <h2>4. Leitura (<code>GET</code>), <code>DEL</code> e Expiração (<code>TTL</code>)</h2>
        <p>Toda leitura passa por uma <strong>checagem dupla</strong> em nanossegundos: o TTL venceu? A geração do prefixo mudou? Se sim, o dado é descartado na hora (<em>lazy expiration</em>).</p>
        <div class="control-box">
          <div class="field">
            <label>Chave alvo</label>
            <input id="in-op-key" value="user:42" />
          </div>
          <div class="form-row">
            <button id="act-get" class="btn btn-cyan">🔍 GET</button>
            <button id="act-del" class="btn btn-red">🗑️ DEL</button>
            <button id="act-short-ttl" class="btn btn-secondary">⏱️ Gravar chave com TTL 5s</button>
            <button id="act-sweep" class="btn btn-secondary">🧹 Rodar expire_cycle</button>
          </div>
        </div>
        <ul class="concept-list">
          <li><strong>Lazy expiration:</strong> experimente criar a chave de 5s, esperar zerar e clicar em <code>GET</code> — ela some instantaneamente.</li>
          <li><strong>Background sweep:</strong> mesmo sem ninguém dar <code>GET</code>, o <code>expire_cycle</code> limpa chaves vencidas em background.</li>
          <li><strong>Dica:</strong> você também pode clicar diretamente em <code>GET</code> ou <code>DEL</code> na lista <em>Chaves em RAM</em> à direita.</li>
        </ul>
      `;
    },
    bind() {
      document.getElementById("act-get").onclick = () => {
        const k = document.getElementById("in-op-key").value.trim();
        if (k) cmdGet(k);
      };
      document.getElementById("act-del").onclick = () => {
        const k = document.getElementById("in-op-key").value.trim();
        if (k) cmdDel(k);
      };
      document.getElementById("act-short-ttl").onclick = () => {
        cmdSet("otp:login", "codigo-849201", 5);
        document.getElementById("in-op-key").value = "otp:login";
      };
      document.getElementById("act-sweep").onclick = () => backgroundExpireSweep();
    },
  },
  {
    title: "Etapa 5 — Invalidação em Massa: PREFIX.DEL O(1) vs SCAN O(N)",
    render() {
      return `
        <h2>5. Invalidação em Massa: <code>PREFIX.DEL</code> vs <code>SCAN</code></h2>
        <p>Imagine que o menu mudou e você precisa invalidar <strong>100.000 chaves <code>user_menu:*</code></strong> sem afetar <code>user_perm:*</code>.</p>
        <div class="control-box">
          <div class="form-row">
            <button id="act-seed-prefix" class="btn btn-secondary">1. Popular user_menu:* e user_perm:*</button>
            <button id="act-prefix-del" class="btn btn-primary">2. Executar PREFIX.DEL user_menu:</button>
          </div>
          <div class="race-box">
            <div class="race-row">
              <div style="display:flex;justify-content:space-between">
                <strong>🦀 CrabCache — PREFIX.DEL (O(1))</strong>
                <span class="mono small" id="race-crab-lbl">${state.race.crabLabel}</span>
              </div>
              <div class="race-track"><div id="race-crab-bar" class="race-fill crab" style="width:${state.race.crabPct}%"></div></div>
            </div>
            <div class="race-row">
              <div style="display:flex;justify-content:space-between">
                <strong>Redis — SCAN + UNLINK (O(N))</strong>
                <span class="mono small" id="race-redis-lbl">${state.race.redisLabel}</span>
              </div>
              <div class="race-track"><div id="race-redis-bar" class="race-fill redis" style="width:${state.race.redisPct}%"></div></div>
            </div>
          </div>
        </div>
        <div class="callout">
          <strong>Veja acontecer:</strong> após clicar em <code>PREFIX.DEL user_menu:</code>, olhe a lista de chaves à direita — todas as <code>user_menu:*</code> ficam <em>riscadas/invisíveis</em> em 1 único incremento atômico de geração, enquanto <code>user_perm:*</code> segue 100% viva!
        </div>
      `;
    },
    bind() {
      document.getElementById("act-seed-prefix").onclick = () => {
        for (let i = 1; i <= 6; i++) {
          cmdSet(`user_menu:${i}`, `["home","relatorio_${i}"]`, null);
        }
        for (let i = 1; i <= 3; i++) {
          cmdSet(`user_perm:${i}`, `["read","write"]`, null);
        }
        state.race = { crabPct: 0, redisPct: 0, crabLabel: "Pronto", redisLabel: "Pronto" };
        renderStage();
      };
      document.getElementById("act-prefix-del").onclick = () => {
        cmdPrefixDel("user_menu:");
        // Animate O(1) vs O(N) visual comparison
        state.race.crabPct = 100;
        state.race.crabLabel = "0,211 ms (1 operação O(1))";
        state.race.redisPct = 8;
        state.race.redisLabel = "varrendo chaves...";
        renderStage();

        let p = 8;
        const timer = setInterval(() => {
          p += 12;
          if (p >= 100) {
            p = 100;
            clearInterval(timer);
            state.race.redisLabel = "307,2 ms (O(N) — ~1.456× mais lento)";
          } else {
            state.race.redisLabel = `SCAN cursor... ${p}%`;
          }
          state.race.redisPct = p;
          const bar = document.getElementById("race-redis-bar");
          const lbl = document.getElementById("race-redis-lbl");
          if (bar) bar.style.width = `${p}%`;
          if (lbl) lbl.textContent = state.race.redisLabel;
        }, 160);
      };
    },
  },
  {
    title: "Etapa 6 — Console Interativo Livre (redis-cli simulado)",
    render() {
      return `
        <h2>6. Console Livre (<code>redis-cli</code>)</h2>
        <p>Experimente comandos reais e veja os shards, gerações de prefixo e memória reagindo ao vivo à direita.</p>
        <div class="cli-box">
          <div id="cli-out" class="cli-out">Digite um comando e pressione Enter.
Exemplos:
  PING
  SET user:10 "Ola CrabCache" EX 20
  GET user:10
  TTL user:10
  DEL user:10
  PREFIX.DEL user:
  PREFIX.INFO
  INFO memory
  FLUSHALL</div>
          <div class="cli-input-row">
            <span class="cli-prompt">127.0.0.1:6379&gt;</span>
            <input id="cli-in" placeholder='SET user:99 "teste" EX 30' autocomplete="off" />
          </div>
        </div>
        <div class="callout green">
          <strong>Próximos módulos planejados:</strong> Módulo 2 (CrabPack v2 &amp; Eviction), Módulo 3 (Persistência Forkless &amp; SWR), Módulo 4 (Lua + Streams + ACL) e Módulo 5 (Cluster 16.384 slots + Failover).
        </div>
      `;
    },
    bind() {
      const inp = document.getElementById("cli-in");
      const out = document.getElementById("cli-out");
      inp.focus();
      inp.onkeydown = (e) => {
        if (e.key !== "Enter") return;
        const raw = inp.value.trim();
        if (!raw) return;
        inp.value = "";
        const res = runCliCommand(raw);
        out.textContent += `\n127.0.0.1:6379> ${raw}\n${res}`;
        out.scrollTop = out.scrollHeight;
      };
    },
  },
];

function runCliCommand(raw) {
  const parts = raw.match(/(?:[^\s"]+|"[^"]*")+/g) || [];
  if (!parts.length) return "";
  const cmd = parts[0].toUpperCase();
  const unquote = (s) => (s && s.startsWith('"') && s.endsWith('"') ? s.slice(1, -1) : s);

  if (cmd === "PING") {
    ensureRunning();
    addLog("CLI: PING → PONG", "ok");
    return "PONG";
  }
  if (cmd === "SET" && parts.length >= 3) {
    const key = unquote(parts[1]);
    const val = unquote(parts[2]);
    let ttl = null;
    if (parts[3] && parts[3].toUpperCase() === "EX" && parts[4]) {
      ttl = Number(parts[4]);
    }
    return cmdSet(key, val, ttl);
  }
  if (cmd === "GET" && parts[1]) return cmdGet(unquote(parts[1]));
  if (cmd === "DEL" && parts[1]) return cmdDel(unquote(parts[1]));
  if (cmd === "TTL" && parts[1]) return cmdTtl(unquote(parts[1]));
  if (cmd === "PREFIX.DEL" && parts[1]) return cmdPrefixDel(unquote(parts[1]));
  if (cmd === "PREFIX.INFO") {
    ensureRunning();
    if (!state.prefixes.size) return "(vazio)";
    return [...state.prefixes.entries()]
      .map(([p, m]) => `${p} gen=${m.gen} hits=${m.hits} misses=${m.misses} invalidations=${m.invalidations}`)
      .join("\n");
  }
  if (cmd === "INFO") {
    ensureRunning();
    const totalMem = [...state.entries.values()].reduce((a, e) => a + e.bytes, 0);
    return `# Memory\nused_memory:${totalMem}\nused_memory_human:${fmtBytes(totalMem)}\nshards:${state.totalShards}\nio_threads:${state.threads}`;
  }
  if (cmd === "FLUSHALL") {
    ensureRunning();
    state.entries.clear();
    addLog("FLUSHALL: todas as chaves removidas; used_memory=0.", "warn");
    renderAll();
    return "+OK";
  }
  return `(erro) Comando não simulado neste módulo: ${cmd}`;
}

/* ---------- Right Panel Renderers ---------- */

function renderMemoryInspector(op, data) {
  const el = document.getElementById("memory-inspector");
  const lat = document.getElementById("viz-op-latency");

  if (op === "SET") {
    lat.textContent = "p50 ~0,41 ms · 1 alocação";
    el.innerHTML = `
      <div class="mem-compare">
        <div class="mem-box crab">
          <strong>🦀 CrabCache (Shard #${data.realShard})</strong>
          <div class="mem-blocks">
            <span class="block-chip">Entry (16 B fixo)</span>
            <span class="block-chip contig">[ "${data.key}" | "${data.value.slice(0, 18)}${data.value.length > 18 ? "…" : ""}"${data.ttlBytes ? " | TTL 8B" : ""} ]</span>
          </div>
          <div class="small" style="color:var(--muted);margin-top:6px">
            Total contabilizado: <strong>${data.bytes} B</strong> · Apenas <strong>1 alocação</strong> de payload + Entry em bloco fixo <code>Chunked</code>.
          </div>
        </div>
        <div class="mem-box redis">
          <strong>Redis tradicional (comparação)</strong>
          <div class="mem-blocks">
            <span class="block-chip redis-alloc">dictEntry</span>
            <span class="block-chip redis-alloc">sds key</span>
            <span class="block-chip redis-alloc">robj</span>
            <span class="block-chip redis-alloc">sds val</span>
            ${data.ttlBytes ? '<span class="block-chip redis-alloc">dict expires</span>' : ""}
          </div>
          <div class="small" style="color:var(--muted);margin-top:6px">
            Várias alocações separadas no heap + múltiplos saltos de ponteiro na CPU.
          </div>
        </div>
      </div>
    `;
  } else if (op === "GET") {
    lat.textContent = "HIT · p50 ~0,45 ms";
    el.innerHTML = `
      <div class="mem-box crab">
        <strong>🔍 GET "${data.key}" → Shard #${data.realShard} (HIT)</strong>
        <div class="small" style="color:var(--muted);margin-top:4px">
          1. Lookup direto na tabela <code>hashbrown</code> · 2. TTL válido &amp; geração <code>${data.gen}</code> atual · 3. Valor devolvido no buffer RESP e LFU atualizado para <code>${data.lfu}</code>.
        </div>
      </div>
    `;
  } else if (op === "MISS") {
    lat.textContent = "MISS · nil";
    el.innerHTML = `
      <div class="mem-box redis">
        <strong>❌ GET "${data.key}" → Shard #${data.realShard} (MISS)</strong>
        <div class="small" style="color:var(--muted);margin-top:4px">${data.reason}</div>
      </div>
    `;
  } else if (op === "DEL") {
    lat.textContent = `DEL · -${data.bytes} B`;
    el.innerHTML = `
      <div class="mem-box crab">
        <strong>🗑️ DEL "${data.key}" → Shard #${data.realShard}</strong>
        <div class="small" style="color:var(--muted);margin-top:4px">
          Removida da tabela hash, <code>swap_remove</code> no bloco <code>Chunked</code> (sem fragmentar o vetor) e <strong>${data.bytes} B</strong> subtraídos de <code>used_memory</code>.
        </div>
      </div>
    `;
  } else if (op === "PREFIX_DEL") {
    lat.textContent = "O(1) · ~211 µs";
    el.innerHTML = `
      <div class="mem-box crab">
        <strong>⚡ PREFIX.DEL "${data.prefix}" → Nova geração = ${data.newGen}</strong>
        <div class="small" style="color:var(--muted);margin-top:4px">
          Operação atômica O(1) no <code>PrefixRegistry</code>. Nenhuma chave precisou ser varrida agora — leituras futuras descartam gerações &lt; ${data.newGen} na hora e o background limpa a RAM gradualmente.
        </div>
      </div>
    `;
  }
}

function renderAll() {
  // Header stats
  const hdrStatus = document.getElementById("hdr-status");
  hdrStatus.textContent = state.running ? "Online :6379" : "Parado";
  hdrStatus.className = state.running ? "status-on" : "status-off";

  let liveKeys = 0;
  let totalBytes = 0;
  const bucketCounts = new Array(DISPLAY_SHARDS).fill(0);

  for (const entry of state.entries.values()) {
    totalBytes += entry.bytes;
    if (!isStaleOrExpired(entry)) {
      liveKeys++;
      bucketCounts[entry.bucket]++;
    }
  }

  document.getElementById("hdr-keys").textContent = String(liveKeys);
  document.getElementById("hdr-mem").textContent = fmtBytes(totalBytes);
  document.getElementById("hdr-shards").textContent = state.running ? String(state.totalShards) : "0";

  // IO Threads
  const ioGrid = document.getElementById("io-threads-grid");
  const netInfo = document.getElementById("viz-net-info");
  if (!state.running) {
    netInfo.textContent = "socket fechado";
    ioGrid.innerHTML = `<div class="empty-state">Inicie o CrabCache na Etapa 1 para ver as threads de I/O e o socket TCP (backlog 4096).</div>`;
  } else {
    const activeThreads = Math.min(state.threads, Math.max(1, Math.ceil(state.conns / 32)));
    netInfo.textContent = `TCP :6379 (backlog ${state.backlog}) · ${state.conns} conn(s)`;
    let html = "";
    for (let i = 0; i < state.threads; i++) {
      const isAct = i < activeThreads;
      const share = isAct ? Math.ceil(state.conns / activeThreads) : 0;
      const pct = Math.min(100, Math.round((share / 32) * 100));
      html += `
        <div class="io-thread ${isAct ? "active" : "idle"}">
          <div style="display:flex;justify-content:space-between">
            <strong>IO Thread #${i}</strong>
            <span class="mono">${isAct ? `${share} conn` : "dormindo"}</span>
          </div>
          <div class="io-bar"><div class="io-bar-fill" style="width:${pct}%"></div></div>
        </div>
      `;
    }
    ioGrid.innerHTML = html;
  }

  // Shards Grid
  const shardsGrid = document.getElementById("shards-grid");
  const activeBuckets = bucketCounts.filter((c) => c > 0).length;
  document.getElementById("viz-shard-info").textContent = state.running
    ? `${activeBuckets}/${DISPLAY_SHARDS} grupos com chaves (${state.totalShards} shards reais)`
    : "servidor parado";

  let sHtml = "";
  for (let i = 0; i < DISPLAY_SHARDS; i++) {
    const cls = [
      "shard-cell",
      bucketCounts[i] > 0 ? "has-keys" : "",
      state.lastHitBucket === i ? "hit" : "",
    ]
      .filter(Boolean)
      .join(" ");
    sHtml += `<div class="${cls}"><span class="s-id">S#${i}</span><span class="s-cnt">${bucketCounts[i]}</span></div>`;
  }
  shardsGrid.innerHTML = sHtml;

  // Prefix Registry
  const pEl = document.getElementById("prefix-table");
  if (!state.prefixes.size) {
    pEl.innerHTML = `<div class="empty-state">Nenhum prefixo registrado ainda.</div>`;
  } else {
    pEl.innerHTML = [...state.prefixes.entries()]
      .map(
        ([p, m]) => `
        <div class="prefix-row">
          <span><strong>${p}</strong> <span style="color:var(--muted)">H:${m.hits} M:${m.misses}</span></span>
          <span class="gen-badge">gen ${m.gen}</span>
        </div>`
      )
      .join("");
  }

  // Keys List
  const kEl = document.getElementById("keys-list");
  if (!state.entries.size) {
    kEl.innerHTML = `<div class="empty-state">Banco vazio.</div>`;
  } else {
    kEl.innerHTML = [...state.entries.values()]
      .map((e) => {
        const stale = isStaleOrExpired(e);
        let ttlStr = "∞";
        if (e.expiresAt !== null) {
          const rem = Math.max(0, Math.ceil((e.expiresAt - nowMs()) / 1000));
          ttlStr = rem > 0 ? `${rem}s` : "exp!";
        }
        return `
          <div class="key-item ${stale ? "stale" : ""}">
            <div>
              <strong>${e.key}</strong>
              <span style="color:var(--muted)"> (S#${e.realShard}, g${e.gen}, ttl:${ttlStr})</span>
            </div>
            <div class="key-actions">
              <button onclick="window._uiGet('${e.key.replace(/'/g, "\\'")}')">GET</button>
              <button onclick="window._uiDel('${e.key.replace(/'/g, "\\'")}')">DEL</button>
            </div>
          </div>
        `;
      })
      .join("");
  }
}

function renderLogs() {
  const el = document.getElementById("event-log");
  el.innerHTML = state.logs
    .map((l) => `<div class="log-line ${l.level}">[${l.ts}] ${l.text}</div>`)
    .join("");
}

function renderStage() {
  const s = STAGES[state.step];
  document.getElementById("stage-content").innerHTML = s.render();
  s.bind();

  document.querySelectorAll(".step-btn").forEach((btn) => {
    btn.classList.toggle("active", Number(btn.dataset.step) === state.step);
  });
  document.getElementById("stage-indicator").textContent = `Etapa ${state.step + 1} de ${STAGES.length}`;
  document.getElementById("btn-prev").disabled = state.step === 0;
  document.getElementById("btn-next").disabled = state.step === STAGES.length - 1;
}

/* ---------- Wire global navigation ---------- */

window._uiGet = (k) => cmdGet(k);
window._uiDel = (k) => cmdDel(k);

document.querySelectorAll(".step-btn").forEach((btn) => {
  btn.onclick = () => {
    state.step = Number(btn.dataset.step);
    renderStage();
  };
});

document.getElementById("btn-prev").onclick = () => {
  if (state.step > 0) {
    state.step--;
    renderStage();
  }
};

document.getElementById("btn-next").onclick = () => {
  if (state.step < STAGES.length - 1) {
    state.step++;
    renderStage();
  }
};

document.getElementById("btn-clear-log").onclick = () => {
  state.logs = [];
  renderLogs();
};

// Live TTL countdown refresh every 1s
setInterval(() => {
  if (state.entries.size > 0) renderAll();
}, 1000);

// Initial render
addLog("Bem-vindo ao Guia Interativo do CrabCache! Comece clicando em 'Iniciar CrabCache' na Etapa 1.", "accent");
renderStage();
renderAll();

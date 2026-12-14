//! 内嵌零外部依赖响应式 Web 管理端（登录页 + 完整远程管理单页应用）。

pub const LOGIN_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Basalt 管理工具 - 登录</title>
<style>
  :root { color-scheme: dark light; --bg:#171717; --card:#242424; --fg:#f3f3f3; --muted:#a1a1a1; --border:#2e2e2e; --accent:#f28b50; --danger:#e04f5f; }
  body { margin:0; font-family:system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif; background:var(--bg); color:var(--fg); min-height:100vh; display:flex; align-items:center; justify-content:center; padding:20px; box-sizing:border-box; }
  .box { width:100%; max-width:380px; background:var(--card); border:1px solid var(--border); border-radius:12px; padding:28px; box-shadow:0 12px 32px rgba(0,0,0,.35); }
  h1 { margin:0 0 6px; font-size:20px; }
  p { margin:0 0 20px; color:var(--muted); font-size:13px; }
  label { display:block; font-size:13px; color:var(--muted); margin:12px 0 6px; }
  input { width:100%; box-sizing:border-box; padding:10px 12px; border-radius:8px; border:1px solid var(--border); background:#141414; color:var(--fg); font-size:14px; }
  button { width:100%; margin-top:20px; padding:11px; border-radius:8px; border:none; background:var(--accent); color:#1a1a1a; font-size:14px; font-weight:600; cursor:pointer; }
  button:disabled { opacity:.5; cursor:not-allowed; }
  .err { margin-top:12px; color:#fca5a5; font-size:13px; min-height:18px; }
</style>
</head>
<body>
<form class="box" id="f">
  <h1>Basalt 轻量管理工具</h1>
  <p>局域网 / Tailscale 远程管理登录</p>
  <label>用户名</label>
  <input id="u" autocomplete="username" value="admin" required>
  <label>密码</label>
  <input id="p" type="password" autocomplete="current-password" required autofocus>
  <button type="submit" id="btn">登录</button>
  <div class="err" id="err"></div>
</form>
<script>
const base = location.pathname.replace(/\/login\/?$/, '').replace(/\/$/, '');
document.getElementById('f').addEventListener('submit', async (e) => {
  e.preventDefault();
  const btn = document.getElementById('btn');
  const err = document.getElementById('err');
  btn.disabled = true; err.textContent = '';
  try {
    const r = await fetch(base + '/api/login', {
      method: 'POST',
      headers: {'Content-Type':'application/json'},
      body: JSON.stringify({ username: document.getElementById('u').value, password: document.getElementById('p').value })
    });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) { err.textContent = d.error || ('登录失败 (HTTP ' + r.status + ')'); btn.disabled = false; return; }
    location.href = (base || '') + '/';
  } catch (ex) {
    err.textContent = '网络请求失败：' + ex;
    btn.disabled = false;
  }
});
</script>
</body>
</html>"#;

pub const APP_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Basalt 轻量管理工具</title>
<style>
  :root { --bg:#171717; --surface:#202020; --card:#242424; --fg:#f3f3f3; --muted:#a1a1a1; --border:#2e2e2e; --accent:#f28b50; --ok:#4caf50; --warn:#e6a23c; --danger:#e04f5f; }
  * { box-sizing:border-box; }
  body { margin:0; font-family:system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif; background:var(--bg); color:var(--fg); display:flex; min-height:100vh; }
  aside { width:220px; background:var(--surface); border-right:1px solid var(--border); padding:16px 12px; display:flex; flex-direction:column; gap:6px; flex-shrink:0; }
  aside h2 { margin:4px 8px 2px; font-size:16px; }
  aside .sub { margin:0 8px 12px; font-size:12px; color:var(--muted); }
  .nav { padding:9px 12px; border-radius:8px; border:none; background:transparent; color:var(--fg); text-align:left; cursor:pointer; font-size:14px; }
  .nav:hover { background:#2c2c2c; }
  .nav.active { background:var(--accent); color:#fff; font-weight:600; }
  main { flex:1; padding:22px; overflow:auto; max-width:1280px; }
  .row { display:grid; grid-template-columns:repeat(auto-fit,minmax(300px,1fr)); gap:14px; margin-bottom:16px; }
  .card { background:var(--card); border:1px solid var(--border); border-radius:10px; padding:16px; margin-bottom:16px; }
  .card h3 { margin:0 0 12px; font-size:15px; display:flex; align-items:center; justify-content:space-between; }
  .badge { display:inline-block; padding:3px 9px; border-radius:999px; font-size:12px; font-weight:600; background:#334155; }
  .badge.ok { background:rgba(16,185,129,.2); color:#34d399; }
  .badge.warn { background:rgba(245,158,11,.2); color:#fbbf24; }
  .badge.busy { background:rgba(59,130,246,.2); color:#60a5fa; }
  .btns { display:flex; flex-wrap:wrap; gap:8px; }
  button.btn { padding:8px 14px; border-radius:8px; border:1px solid var(--border); background:#2c2c2c; color:var(--fg); cursor:pointer; font-size:13px; }
  button.btn.primary { background:var(--accent); border-color:var(--accent); color:#1a1a1a; font-weight:600; }
  button.btn.danger { background:var(--danger); border-color:var(--danger); color:#1a1a1a; font-weight:600; }
  button.btn:disabled { opacity:.45; cursor:not-allowed; }
  .bar { height:8px; background:#141414; border-radius:4px; overflow:hidden; margin:6px 0 10px; }
  .bar > i { display:block; height:100%; background:var(--accent); }
  .kv { display:flex; justify-content:space-between; font-size:13px; padding:4px 0; border-bottom:1px solid rgba(255,255,255,.04); }
  .kv span:first-child { color:var(--muted); }
  pre.log { background:#141414; border:1px solid var(--border); border-radius:8px; padding:10px; height:240px; overflow:auto; font-size:12px; margin:0; white-space:pre-wrap; font-family:ui-monospace,Consolas,monospace; }
  textarea.cfg { width:100%; height:440px; background:#141414; color:#f3f3f3; border:1px solid var(--border); border-radius:8px; padding:12px; font-family:ui-monospace,Consolas,monospace; font-size:13px; }
  .chat-box { height:380px; overflow:auto; background:#141414; border:1px solid var(--border); border-radius:8px; padding:12px; margin-bottom:10px; }
  .msg { padding:10px 12px; border-radius:8px; margin-bottom:10px; font-size:14px; white-space:pre-wrap; }
  .msg.user { background:rgba(242,139,80,.16); }
  .msg.assistant { background:#202020; }
  .msg .meta { font-size:11px; color:var(--muted); margin-bottom:4px; }
  .msg .think { font-size:12px; color:var(--muted); border-left:2px solid var(--border); padding-left:8px; margin-bottom:6px; }
  .input-row { display:flex; gap:8px; }
  .input-row input { flex:1; padding:10px; border-radius:8px; border:1px solid var(--border); background:#141414; color:var(--fg); }
  .page { display:none; }
  .page.active { display:block; }
  canvas.exp { width:100%; height:220px; display:block; background:#141414; border-radius:8px; }
  @media (max-width:760px) { body { flex-direction:column; } aside { width:100%; flex-direction:row; flex-wrap:wrap; align-items:center; } aside h2, aside .sub { display:none; } }
</style>
</head>
<body>
<aside>
  <h2>Basalt 助手</h2>
  <div class="sub" id="side-phase">连接中...</div>
  <button class="nav active" data-p="overview">概览</button>
  <button class="nav" data-p="config">Basalt 配置</button>
  <button class="nav" data-p="engines">引擎管理</button>
  <button class="nav" data-p="models">模型管理</button>
  <button class="nav" data-p="chat">对话测试</button>
  <div style="flex:1"></div>
  <button class="nav" id="logout-btn" style="color:#fca5a5">退出登录</button>
</aside>
<main>
  <section id="p-overview" class="page active">
    <div style="display:flex;align-items:center;gap:10px;margin-bottom:16px;">
      <h2 style="margin:0">概览</h2>
      <span class="badge" id="ov-badge">-</span>
      <span id="ov-busy" style="font-size:13px;color:var(--muted)"></span>
    </div>
    <div id="ov-err" style="color:#fca5a5;margin-bottom:10px;font-size:13px"></div>
    <div id="ov-rel" style="color:#34d399;margin-bottom:10px;font-size:13px"></div>
    <div class="row">
      <div class="card">
        <h3>引擎与模型</h3>
        <div class="kv"><span>当前模型</span><span id="ov-model">-</span></div>
        <div class="kv"><span>引擎版本 / PID</span><span id="ov-ver">-</span></div>
        <div class="kv"><span>上下文 / KV</span><span id="ov-ctx">-</span></div>
        <div class="kv"><span>API 地址</span><span id="ov-api">-</span></div>
      </div>
      <div class="card">
        <h3>显存与内存</h3>
        <div class="kv"><span id="ov-gpu-name">GPU</span><span id="ov-gpu-val">-</span></div>
        <div class="bar"><i id="ov-gpu-bar" style="width:0%"></i></div>
        <div class="kv"><span>系统内存</span><span id="ov-ram-val">-</span></div>
        <div class="bar"><i id="ov-ram-bar" style="width:0%"></i></div>
        <div class="kv"><span>解码 / 预填充</span><span id="ov-tps">-</span></div>
      </div>
    </div>
    <div class="card">
      <h3>模型接口与控制</h3>
      <div class="btns">
        <button class="btn primary" id="b-start" onclick="engCmd('start')">启动 Basalt</button>
        <button class="btn danger" id="b-stop" onclick="engCmd('stop')">停止</button>
        <button class="btn" id="b-restart" onclick="engCmd('restart')">重启</button>
        <button class="btn" id="b-unload" onclick="engCmd('unload')">卸载模型</button>
        <button class="btn primary" id="b-load" onclick="engCmd('load')">加载模型</button>
      </div>
    </div>
    <div class="row">
      <div class="card"><h3>硬件实时指标</h3>
        <div class="kv"><span>CPU 负载</span><span id="m-cpu">-</span></div>
        <div class="kv"><span>系统内存</span><span id="m-ram">-</span></div>
        <div class="kv"><span>磁盘读写</span><span id="m-disk">-</span></div>
        <div class="kv"><span>网络收发</span><span id="m-net">-</span></div>
        <div class="kv"><span>GPU 负载 / 显存</span><span id="m-gpu">-</span></div>
      </div>
      <div class="card"><h3>引擎侧指标</h3>
        <div class="kv"><span>解码 / 预填充</span><span id="m-tps">-</span></div>
        <div class="kv"><span>草稿命中率</span><span id="m-draft">-</span></div>
        <div class="kv"><span>前缀缓存命中</span><span id="m-prefix">-</span></div>
        <div class="kv"><span>运行 / 排队槽位</span><span id="m-slots">-</span></div>
        <div class="kv"><span>显存专家槽位</span><span id="m-exp-slots">-</span></div>
      </div>
    </div>
    <div class="card">
      <h3>MoE 专家分布图 <span id="exp-meta" style="font-size:12px;color:var(--muted)">-</span></h3>
      <canvas class="exp" id="exp-cv"></canvas>
    </div>
    <div class="card">
      <h3>控制台日志 <button class="btn" onclick="clearLogs()">清空</button></h3>
      <pre class="log" id="ov-log"></pre>
    </div>
  </section>

  <section id="p-config" class="page">
    <div class="card">
      <h3>原生 basalt_config.json <span class="badge" id="cfg-lock">-</span></h3>
      <div class="btns" style="margin-bottom:10px">
        <button class="btn primary" id="cfg-save" onclick="saveCfg()">保存写回</button>
        <button class="btn" id="cfg-fmt" onclick="fmtCfg()">格式化</button>
        <button class="btn" onclick="loadCfg()">重新读取</button>
        <span id="cfg-msg" style="font-size:13px;color:var(--muted);align-self:center"></span>
      </div>
      <textarea class="cfg" id="cfg-text" spellcheck="false"></textarea>
    </div>
  </section>

  <section id="p-engines" class="page">
    <div class="card">
      <h3>引擎管理 <div class="btns"><button class="btn primary" onclick="checkUpd()">检查 GitHub 更新</button><button class="btn" onclick="loadEngines()">刷新</button></div></h3>
      <div id="eng-upd" style="font-size:13px;color:var(--muted);margin-bottom:12px"></div>
      <div id="eng-list"></div>
    </div>
  </section>

  <section id="p-models" class="page">
    <div class="card">
      <h3>本地 .basalt 模型 <button class="btn" onclick="loadModels()">刷新</button></h3>
      <div id="mod-list"></div>
    </div>
  </section>

  <section id="p-chat" class="page">
    <div class="card">
      <h3>对话测试 <button class="btn" onclick="chatMsgs=[];renderChat()">清空</button></h3>
      <div class="chat-box" id="chat-box"></div>
      <div class="input-row">
        <input id="chat-in" placeholder="输入测试提示词，回车发送..." onkeydown="if(event.key==='Enter')sendChat()">
        <button class="btn primary" id="chat-send" onclick="sendChat()">发送</button>
      </div>
    </div>
  </section>
</main>
<script>
const BASE = location.pathname.replace(/\/$/, '');
const phaseMap = { stopped:['未运行',''], starting:['启动中','busy'], unloaded:['运行中（已卸载）','warn'], loading:['加载模型中','busy'], loaded:['运行中（已加载）','ok'], unloading:['卸载模型中','busy'], stopping:['停止中','busy'] };
let lastSnap = null, chatMsgs = [];

document.querySelectorAll('.nav[data-p]').forEach(b => b.onclick = () => {
  document.querySelectorAll('.nav[data-p]').forEach(x => x.classList.remove('active'));
  document.querySelectorAll('.page').forEach(x => x.classList.remove('active'));
  b.classList.add('active');
  document.getElementById('p-' + b.dataset.p).classList.add('active');
  if (b.dataset.p === 'config') loadCfg();
  if (b.dataset.p === 'engines') loadEngines();
  if (b.dataset.p === 'models') loadModels();
});

document.getElementById('logout-btn').onclick = async () => {
  await fetch(BASE + '/api/logout', { method:'POST' });
  location.href = BASE + '/login';
};

async function api(path, opts) {
  const r = await fetch(BASE + path, opts);
  if (r.status === 401) { location.href = BASE + '/login'; throw new Error('unauthorized'); }
  return r;
}

async function engCmd(cmd) {
  await api('/api/engine/' + cmd, { method:'POST' });
  setTimeout(poll, 300);
}

async function clearLogs() {
  await api('/api/logs/clear', { method:'POST' });
  document.getElementById('ov-log').textContent = '';
}

async function poll() {
  try {
    const r = await api('/api/snapshot');
    const s = await r.json();
    lastSnap = s;
    const [label, cls] = phaseMap[s.phase] || [s.phase, ''];
    document.getElementById('side-phase').textContent = label;
    const b = document.getElementById('ov-badge'); b.textContent = label; b.className = 'badge ' + cls;
    document.getElementById('ov-busy').textContent = s.busy_message || '';
    document.getElementById('ov-err').textContent = s.last_error || s.config_error || '';
    document.getElementById('ov-rel').textContent = s.last_release_note || '';
    document.getElementById('ov-model').textContent = s.model_name || '-';
    document.getElementById('ov-ver').textContent = (s.engine_version || '-') + ' / ' + (s.managed_pid || (s.external_running ? '外部进程' : '-'));
    document.getElementById('ov-ctx').textContent = (s.context_native || '-') + ' / ' + (s.kv || '-');
    document.getElementById('ov-api').textContent = s.api_base || '-';

    const gpu = (s.hardware.gpus || [])[0];
    if (gpu) {
      const ug = (gpu.vram_used_mib/1024).toFixed(2), tg = (gpu.vram_total_mib/1024).toFixed(2);
      document.getElementById('ov-gpu-name').textContent = gpu.name;
      document.getElementById('ov-gpu-val').textContent = `${ug} / ${tg} GiB · ${gpu.util_pct}% · ${gpu.temp_c}°C`;
      document.getElementById('ov-gpu-bar').style.width = (gpu.vram_total_mib ? (gpu.vram_used_mib*100/gpu.vram_total_mib) : 0).toFixed(1) + '%';
    }
    const ru = (s.hardware.ram_used_bytes/1073741824).toFixed(2), rt = (s.hardware.ram_total_bytes/1073741824).toFixed(2);
    document.getElementById('ov-ram-val').textContent = `${ru} / ${rt} GiB`;
    document.getElementById('ov-ram-bar').style.width = (s.hardware.ram_total_bytes ? (s.hardware.ram_used_bytes*100/s.hardware.ram_total_bytes) : 0).toFixed(1) + '%';
    document.getElementById('ov-tps').textContent = `${s.decode_tps ? s.decode_tps.toFixed(1) : '-'} / ${s.prefill_tps ? s.prefill_tps.toFixed(1) : '-'} tok/s`;

    const running = s.phase !== 'stopped';
    const busy = ['starting','loading','unloading','stopping'].includes(s.phase);
    document.getElementById('b-start').disabled = running || busy || !!s.config_error;
    document.getElementById('b-stop').disabled = !running || busy;
    document.getElementById('b-restart').disabled = !running || busy;
    document.getElementById('b-unload').disabled = s.phase !== 'loaded';
    document.getElementById('b-load').disabled = s.phase !== 'unloaded';

    // Monitor tab
    document.getElementById('m-cpu').textContent = `${s.hardware.cpu_usage_pct.toFixed(1)}% (${s.hardware.cpu_cores} 核)`;
    document.getElementById('m-ram').textContent = `${ru} / ${rt} GiB`;
    document.getElementById('m-disk').textContent = `读 ${s.hardware.disk_read_mbps.toFixed(1)} · 写 ${s.hardware.disk_write_mbps.toFixed(1)} MB/s`;
    document.getElementById('m-net').textContent = `↓ ${s.hardware.net_down_mbps.toFixed(2)} · ↑ ${s.hardware.net_up_mbps.toFixed(2)} MB/s`;
    document.getElementById('m-gpu').textContent = gpu ? `${gpu.util_pct}% · ${(gpu.vram_used_mib/1024).toFixed(2)}/${(gpu.vram_total_mib/1024).toFixed(2)} GiB` : '-';
    if (s.metrics) {
      const m = s.metrics;
      document.getElementById('m-tps').textContent = `${m.decode_tps.toFixed(1)} / ${m.prefill_tps.toFixed(1)} tok/s`;
      document.getElementById('m-draft').textContent = m.draft_total ? `${(m.draft_ok*100/m.draft_total).toFixed(1)}% (${m.draft_ok}/${m.draft_total})` : '-';
      document.getElementById('m-prefix').textContent = `${m.prefix_hit_pct.toFixed(1)}%`;
      document.getElementById('m-slots').textContent = `${m.running} / ${m.waiting}`;
      document.getElementById('m-exp-slots').textContent = m.expert_slots ? `${m.expert_slots} / ${m.expert_total || '-'}` : '-';
      drawExp(m.experts_map);
    }

    const lr = await api('/api/logs');
    const logs = await lr.json();
    const box = document.getElementById('ov-log');
    box.textContent = logs.slice(-200).map(l => `[${l.time}] ${l.text}`).join('\n');
    box.scrollTop = box.scrollHeight;
  } catch (e) {}
}

function drawExp(map) {
  const cv = document.getElementById('exp-cv');
  const ctx = cv.getContext('2d');
  const tier = (map && map.tier) || [];
  const routed = (map && map.routed) || [];
  const w = cv.clientWidth || 720, h = 220;
  cv.width = w; cv.height = h;
  ctx.clearRect(0, 0, w, h);
  if (!tier.length) { document.getElementById('exp-meta').textContent = '暂无专家采样'; return; }
  document.getElementById('exp-meta').textContent = `采样 ${tier.length} / ${map.total || tier.length}`;
  let cols = tier.length, rows = 1, cell = 0;
  for (let r = 4; r <= 72; r++) {
    const c = Math.ceil(tier.length / r);
    const sz = Math.min((w - 12) / c, (h - 12) / r);
    if (sz > cell) { cols = c; rows = r; cell = sz; }
  }
  cell = Math.min(cell, 24);
  const gap = cell > 6 ? 1 : 0.5;
  const ox = (w - cols * cell) / 2, oy = (h - rows * cell) / 2;
  const pal = ['#3b82f6','#06b6d4','#64748b','#f59e0b'];
  for (let i = 0; i < tier.length; i++) {
    const t = Math.min(3, Math.max(0, tier[i]));
    const hot = (routed[i] || 0) > 0;
    ctx.globalAlpha = hot ? 1 : (t === 0 ? 0.82 : 0.42);
    ctx.fillStyle = pal[t];
    ctx.fillRect(ox + (i % cols) * cell, oy + Math.floor(i / cols) * cell, cell - gap, cell - gap);
  }
  ctx.globalAlpha = 1;
}

async function loadCfg() {
  const r = await api('/api/config/basalt');
  const d = await r.json();
  document.getElementById('cfg-text').value = d.raw_text || '';
  document.getElementById('cfg-text').readOnly = !!d.locked;
  document.getElementById('cfg-save').disabled = !!d.locked;
  document.getElementById('cfg-fmt').disabled = !!d.locked;
  const lk = document.getElementById('cfg-lock');
  lk.textContent = d.locked ? '运行中已锁定' : '可编辑';
  lk.className = 'badge ' + (d.locked ? 'warn' : 'ok');
  document.getElementById('cfg-msg').textContent = d.error || (d.path || '');
}

function fmtCfg() {
  try {
    const t = document.getElementById('cfg-text');
    t.value = JSON.stringify(JSON.parse(t.value), null, 2) + '\n';
    document.getElementById('cfg-msg').textContent = '已格式化';
  } catch (e) { document.getElementById('cfg-msg').textContent = 'JSON 语法错误：' + e.message; }
}

async function saveCfg() {
  const raw = document.getElementById('cfg-text').value;
  try { JSON.parse(raw); } catch (e) { document.getElementById('cfg-msg').textContent = '已拦截保存：' + e.message; return; }
  const r = await api('/api/config/basalt', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({ raw_text: raw }) });
  const d = await r.json();
  document.getElementById('cfg-msg').textContent = r.ok ? '已保存写回原生配置文件' : (d.error || '保存失败');
}

function escHtml(s) {
  return String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
}
async function loadEngines() {
  const r = await api('/api/engines');
  const d = await r.json();
  const uc = d.update_cache || {};
  const upd = uc.latest;
  const parts = [];
  if (uc.checked_at) parts.push(`<span style="color:var(--muted)">上次检查：${escHtml(uc.checked_at)}</span>`);
  if (uc.error) parts.push(`<div style="margin:6px 0;padding:8px 10px;border-radius:8px;background:rgba(245,158,11,.14);color:#fbbf24;border:1px solid rgba(245,158,11,.3)">检查更新异常：${escHtml(uc.error)}</div>`);
  if (upd) {
    parts.push(`<div>GitHub 最新版本：<b>v${escHtml(upd.version)}</b> ${d.download.running ? `（${escHtml(d.download.message)}）` : `<button class="btn primary" onclick="dlEngine()">下载安装</button>`}</div>`);
  } else if (!uc.error) {
    parts.push('点击「检查 GitHub 更新」查看最新版本');
  }
  document.getElementById('eng-upd').innerHTML = parts.join('<br>');
  document.getElementById('eng-list').innerHTML = (d.engines || []).map(e => {
    const active = d.active_exe && e.exe_path.toLowerCase() === d.active_exe.toLowerCase();
    return `<div class="kv"><span><b>${e.name}</b> (v${e.version || '?'}, ${e.size_mb} MB) ${active ? '<span class="badge ok">当前</span>' : ''}</span><span>${active ? '' : `<button class="btn" onclick="switchEng('${e.exe_path.replace(/\\/g,'\\\\')}')">切换</button>`}</span></div>`;
  }).join('') || '<div style="color:var(--muted);font-size:13px">暂无本地引擎</div>';
}

async function checkUpd() { await api('/api/engines/check-update', { method:'POST' }); loadEngines(); }
async function dlEngine() { await api('/api/engines/download', { method:'POST' }); setTimeout(loadEngines, 500); }
async function switchEng(exe) { await api('/api/engines/switch', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({ exe_path: exe }) }); loadEngines(); }

async function loadModels() {
  const r = await api('/api/models');
  const d = await r.json();
  document.getElementById('mod-list').innerHTML = (d.models || []).map(m =>
    `<div class="kv"><span><b>${m.name}</b> (${m.size_gib.toFixed(2)} GiB · ${m.expert_format || '-'})</span><span><button class="btn" onclick="useModel('${m.path.replace(/\\/g,'\\\\')}','${m.name}')">在配置中使用</button></span></div>`
  ).join('') || '<div style="color:var(--muted);font-size:13px">暂无本地 .basalt 模型</div>';
}
async function useModel(path, alias) {
  const r = await api('/api/models/use', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({ model_path: path, alias }) });
  const d = await r.json();
  alert(r.ok ? '已更新原生配置中的模型' : (d.error || '更新失败'));
}

function renderChat() {
  const box = document.getElementById('chat-box');
  box.innerHTML = chatMsgs.map(m => `<div class="msg ${m.role}"><div class="meta">${m.role === 'user' ? '你' : '模型'} ${m.meta || ''}</div>${m.think ? `<div class="think">${m.think}</div>` : ''}<div>${m.content}</div></div>`).join('');
  box.scrollTop = box.scrollHeight;
}

async function sendChat() {
  const inp = document.getElementById('chat-in');
  const txt = inp.value.trim(); if (!txt) return;
  inp.value = '';
  chatMsgs.push({ role:'user', content:txt, think:'', meta:'' });
  const reply = { role:'assistant', content:'', think:'', meta:'生成中...' };
  chatMsgs.push(reply); renderChat();
  const t0 = performance.now(); let ttft = null;
  const r = await api('/api/chat', {
    method:'POST',
    headers:{'Content-Type':'application/json'},
    body: JSON.stringify({ model: (lastSnap && lastSnap.model_name) || 'model', messages: chatMsgs.filter(m => m.content).map(m => ({role:m.role, content:m.content})), stream: true, max_tokens: 1024, temperature: 0.7 })
  });
  const reader = r.body.getReader(); const dec = new TextDecoder(); let buf = '';
  while (true) {
    const { value, done } = await reader.read(); if (done) break;
    buf += dec.decode(value, { stream:true });
    const lines = buf.split('\n'); buf = lines.pop();
    for (const ln of lines) {
      const s = ln.trim(); if (!s.startsWith('data:')) continue;
      const p = s.slice(5).trim(); if (p === '[DONE]') continue;
      try {
        const j = JSON.parse(p);
        const d = j.choices && j.choices[0] && j.choices[0].delta;
        if (d) {
          if (d.reasoning_content || d.reasoning) { if (!ttft) ttft = (performance.now()-t0)/1000; reply.think += (d.reasoning_content || d.reasoning); }
          if (d.content) { if (!ttft) ttft = (performance.now()-t0)/1000; reply.content += d.content; }
          renderChat();
        }
      } catch (e) {}
    }
  }
  const total = ((performance.now()-t0)/1000).toFixed(2);
  reply.meta = `首字 ${(ttft || 0).toFixed(2)}s · 总耗时 ${total}s`;
  renderChat();
}

poll();
setInterval(poll, 2000);
</script>
</body>
</html>"#;

let allRoutes = [];
let pendingFix = null;

function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
}

function fmtUs(us) {
  if (us >= 1000) return `${(us / 1000).toFixed(2)} ms`;
  return `${us} µs`;
}

document.querySelectorAll('.tab').forEach(btn => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('.tab').forEach(b => b.classList.remove('active'));
    document.querySelectorAll('.panel').forEach(p => p.classList.remove('active'));
    btn.classList.add('active');
    const id = btn.dataset.tab;
    document.getElementById(`tab-${id}`).classList.add('active');
    if (id === 'history') loadHistory();
    if (id === 'routes') loadRoutes();
    if (id === 'config') loadConfig();
  });
});

async function loadHealth() {
  const res = await fetch('/api/health');
  const d = await res.json();
  document.getElementById('statusMeta').textContent =
    `v${d.version} · ${d.routes_count} routes · ${d.bangs_count} bangs · ${d.bookmarks_count} bookmarks · semantic:${d.semantic_engine} · llm:${d.llm_provider} (${d.ai_tier})`;
  const origin = `http://${d.bind === '0.0.0.0' ? '127.0.0.1' : d.bind}:${d.port}`;
  document.getElementById('setupSearchUrl').textContent = `${origin}/?q=%s`;
  document.getElementById('setupSuggestUrl').textContent = `${origin}/suggest?q=%s`;
  document.getElementById('setupXmlUrl').textContent = `${origin}/opensearch.xml`;
  updateStats(d.stats);
}

function updateStats(s) {
  if (!s) return;
  document.getElementById('stTotal').textContent = s.total_queries;
  document.getElementById('stP50').textContent = fmtUs(s.p50_us);
  document.getElementById('stP95').textContent = fmtUs(s.p95_us);
  document.getElementById('stAi').textContent = `${s.ai_rate_pct.toFixed(1)}%`;
  document.getElementById('stPriv').textContent = s.privacy_blocks;
  document.getElementById('stCorr').textContent = s.corrections_count;
}

document.getElementById('testForm').addEventListener('submit', async e => {
  e.preventDefault();
  const q = document.getElementById('testInput').value.trim();
  if (!q) return;
  const allow_llm = document.getElementById('allowLlm').checked;
  const res = await fetch('/api/test', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ query: q, allow_llm }),
  });
  const t = await res.json();
  const stages = (t.timings || []).map(s =>
    `<tr><td><span class="badge ${esc(s.stage)}">${esc(s.stage)}</span></td><td>${fmtUs(s.elapsed_us)}</td><td>${esc(s.result)}</td></tr>`
  ).join('');
  const cands = (t.semantic_candidates || []).map(c =>
    `<li><code>${esc(c.route_id)}</code> <strong>${c.score.toFixed(3)}</strong> — ${esc(c.matched_text)}</li>`
  ).join('');
  document.getElementById('traceOut').classList.remove('muted');
  document.getElementById('traceOut').innerHTML = `
    <div class="trace-grid">
      <div class="k">Stage / Reason</div><div><span class="badge ${esc(t.stage)}">${esc(t.stage)}</span> ${esc(t.reason)}</div>
      <div class="k">Route ID</div><div><code>${esc(t.route_id)}</code></div>
      <div class="k">Target URL</div><div><a href="${esc(t.target_url)}" target="_blank" rel="noreferrer">${esc(t.target_url)}</a></div>
      <div class="k">Total Latency</div><div><strong>${fmtUs(t.total_us)}</strong></div>
      <div class="k">Privacy</div><div>${t.privacy?.blocked ? `<span class="badge blocked">BLOCKED</span> ${esc((t.privacy.reasons||[]).join(', '))}` : '<span class="badge stage0">clean</span>'}</div>
      ${t.rewritten_query ? `<div class="k">Rewritten</div><div><code>${esc(t.rewritten_query)}</code></div>` : ''}
      ${t.llm_skipped_reason ? `<div class="k">LLM Note</div><div>${esc(t.llm_skipped_reason)} ${esc(t.llm_error || '')}</div>` : ''}
    </div>
    <table><thead><tr><th>Stage</th><th>Time</th><th>Result</th></tr></thead><tbody>${stages}</tbody></table>
    ${cands ? `<p class="sub" style="margin-top:12px">Semantic candidates (${esc(t.semantic_engine)}, margin=${(t.semantic_margin||0).toFixed(3)}):</p><ul>${cands}</ul>` : ''}
    <div style="margin-top:12px"><button class="btn-sec btn-sm" onclick='openFix(${JSON.stringify(t.query)}, ${JSON.stringify(t.route_id)})'>Correct this route…</button></div>
  `;
});

async function loadHistory() {
  const res = await fetch('/api/history?limit=100');
  const d = await res.json();
  updateStats(d.stats);
  const body = document.getElementById('historyBody');
  if (!d.items.length) {
    body.innerHTML = '<tr><td colspan="5" class="muted">No queries routed yet.</td></tr>';
    return;
  }
  body.innerHTML = d.items.map(item => `
    <tr>
      <td>${esc(item.query)} ${item.privacy_blocked ? '<span class="badge blocked">privacy</span>' : ''}</td>
      <td><span class="badge ${esc(item.stage)}">${esc(item.stage)}</span></td>
      <td><code>${esc(item.route_id)}</code></td>
      <td>${fmtUs(item.latency_us)}</td>
      <td><button class="btn-sec btn-sm" onclick='openFix(${JSON.stringify(item.query)}, ${JSON.stringify(item.route_id)})'>Fix</button></td>
    </tr>
  `).join('');
}

document.getElementById('refreshHistory').addEventListener('click', loadHistory);
document.getElementById('clearHistory').addEventListener('click', async () => {
  await fetch('/api/history', { method: 'DELETE' });
  loadHistory();
});

async function loadRoutes() {
  const res = await fetch('/api/routes');
  const d = await res.json();
  allRoutes = d.routes || [];
  document.getElementById('routesMeta').textContent =
    `${allRoutes.length} routes · ${d.bangs_count} bangs · ${d.bookmarks_count} bookmarks`;
  document.getElementById('routesBody').innerHTML = allRoutes.map(r => `
    <tr>
      <td><code>${esc(r.id)}</code></td>
      <td>${esc(r.name)}</td>
      <td>${(r.bangs || []).map(b => `<code>!${esc(b)}</code>`).join(' ')}</td>
      <td>${esc(r.category)}</td>
      <td><code>${esc(r.url_template)}</code></td>
    </tr>
  `).join('');
}

async function loadConfig() {
  const res = await fetch('/api/config');
  const d = await res.json();
  document.getElementById('cfgPath').textContent = d.path;
  document.getElementById('cfgEditor').value = d.toml;
}

document.getElementById('saveConfig').addEventListener('click', async () => {
  const toml = document.getElementById('cfgEditor').value;
  const msg = document.getElementById('cfgMsg');
  const res = await fetch('/api/config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ toml }),
  });
  const d = await res.json();
  if (res.ok) {
    msg.className = 'msg ok';
    msg.textContent = `Saved and hot-reloaded (${d.routes_count} routes).`;
    loadHealth();
  } else {
    msg.className = 'msg err';
    msg.textContent = d.error || 'Save failed';
  }
});

async function openFix(query, wrong) {
  if (!allRoutes.length) await loadRoutes();
  pendingFix = { query, wrong };
  document.getElementById('fixQuery').textContent = query;
  document.getElementById('fixWrong').textContent = wrong;
  const sel = document.getElementById('fixSelect');
  sel.innerHTML = allRoutes.map(r => `<option value="${esc(r.id)}">${esc(r.id)} — ${esc(r.name)}</option>`).join('');
  document.getElementById('fixModal').hidden = false;
}

document.getElementById('fixCancel').addEventListener('click', () => {
  document.getElementById('fixModal').hidden = true;
});

document.getElementById('fixSave').addEventListener('click', async () => {
  if (!pendingFix) return;
  const correct_route_id = document.getElementById('fixSelect').value;
  await fetch('/api/correct', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      query: pendingFix.query,
      wrong_route_id: pendingFix.wrong,
      correct_route_id,
    }),
  });
  document.getElementById('fixModal').hidden = true;
  loadHealth();
  loadHistory();
});

loadHealth();
loadRoutes();

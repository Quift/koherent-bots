pub const PWA_MANIFEST_JSON: &str = r##"{
  "name": "Koherent Life OS",
  "short_name": "Koherent",
  "description": "Human & Agentic OODA Task, Document, and Storage Engine (work.koherent.se)",
  "start_url": "/",
  "display": "standalone",
  "background_color": "#11131a",
  "theme_color": "#11131a",
  "icons": [
    {
      "src": "/icon.svg",
      "sizes": "any",
      "type": "image/svg+xml",
      "purpose": "any maskable"
    }
  ]
}"##;

pub const PWA_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
  <rect width="128" height="128" rx="24" fill="#11131a"/>
  <rect x="10" y="10" width="108" height="108" rx="18" fill="none" stroke="#7aa2f7" stroke-width="4"/>
  <path d="M38 34v60M38 64l34-30M54 50l26 44" stroke="#c0caf5" stroke-width="10" stroke-linecap="round" stroke-linejoin="round" fill="none"/>
  <circle cx="92" cy="38" r="9" fill="#9ece6a"/>
</svg>"##;

pub const PWA_SW_JS: &str = r##"self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("fetch", (event) => {
  if (event.request.method !== "GET") return;
  event.respondWith(fetch(event.request));
});
"##;

pub const INDEX_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
  <meta name="theme-color" content="#11131a">
  <link rel="manifest" href="/manifest.webmanifest">
  <link rel="icon" href="/icon.svg" type="image/svg+xml">
  <title>Koherent — work.koherent.se</title>
  <style>
    :root {
      --bg: #11131a;
      --panel: #181b24;
      --panel-hover: #202431;
      --border: #2a3042;
      --fg: #d8dee9;
      --muted: #828bb8;
      --accent: #7aa2f7;
      --ok: #9ece6a;
      --warn: #e0af68;
      --urgent: #f7768e;
      --font: "JetBrainsMono Nerd Font", "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    }
    @media (prefers-color-scheme: light) {
      :root {
        --bg: #f4f6fb;
        --panel: #ffffff;
        --panel-hover: #eef2fa;
        --border: #d8dee9;
        --fg: #1e2230;
        --muted: #5c657d;
        --accent: #2e5cb8;
        --ok: #2e7d32;
        --warn: #b26a00;
        --urgent: #c62828;
      }
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      background: var(--bg);
      color: var(--fg);
      font-family: var(--font);
      font-size: 14px;
      line-height: 1.5;
      padding-bottom: env(safe-area-inset-bottom, 20px);
    }
    header {
      position: sticky;
      top: 0;
      z-index: 20;
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      padding: 12px 18px;
      background: var(--panel);
      border-bottom: 1px solid var(--border);
    }
    .brand {
      display: flex;
      align-items: center;
      gap: 10px;
      font-weight: 700;
      letter-spacing: 0.04em;
    }
    .pill {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      padding: 3px 9px;
      border-radius: 4px;
      font-size: 12px;
      border: 1px solid var(--border);
      background: var(--bg);
      color: var(--muted);
    }
    .pill.ok { color: var(--ok); border-color: var(--ok); }
    .pill.urgent { color: var(--urgent); border-color: var(--urgent); }
    .pill.warn { color: var(--warn); border-color: var(--warn); }
    .pill.accent { color: var(--accent); border-color: var(--accent); }
    button, .btn {
      font-family: var(--font);
      font-size: 12px;
      font-weight: 600;
      padding: 7px 12px;
      border-radius: 4px;
      border: 1px solid var(--border);
      background: var(--panel-hover);
      color: var(--fg);
      cursor: pointer;
      text-decoration: none;
    }
    button:hover, .btn:hover { border-color: var(--accent); }
    button.primary, .btn.primary {
      background: var(--accent);
      color: #11131a;
      border-color: var(--accent);
    }
    button.urgent {
      background: var(--urgent);
      color: #11131a;
      border-color: var(--urgent);
    }
    main {
      max-width: 1180px;
      margin: 0 auto;
      padding: 16px;
      display: grid;
      gap: 16px;
    }
    .card {
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 6px;
      padding: 16px;
    }
    .card.gate-card {
      border-color: var(--urgent);
    }
    .card.now-card {
      border-left: 4px solid var(--accent);
    }
    h2, h3 {
      margin: 0 0 10px 0;
      font-size: 13px;
      text-transform: uppercase;
      letter-spacing: 0.06em;
      color: var(--muted);
    }
    .now-title {
      font-size: 18px;
      font-weight: 700;
      margin-bottom: 10px;
    }
    .task-row, .case-row, .doc-row {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      padding: 8px 10px;
      border-bottom: 1px solid var(--border);
    }
    .task-row:last-child, .case-row:last-child, .doc-row:last-child { border-bottom: none; }
    .task-row:hover, .case-row:hover { background: var(--panel-hover); }
    .task-label {
      display: flex;
      align-items: center;
      gap: 10px;
      cursor: pointer;
      flex: 1;
    }
    .task-done { text-decoration: line-through; color: var(--muted); }
    .tabs {
      display: flex;
      gap: 8px;
      overflow-x: auto;
      padding-bottom: 4px;
    }
    .tabs button.active {
      border-color: var(--accent);
      color: var(--accent);
    }
    input, select, textarea {
      font-family: var(--font);
      font-size: 13px;
      padding: 8px 10px;
      border-radius: 4px;
      border: 1px solid var(--border);
      background: var(--bg);
      color: var(--fg);
      width: 100%;
    }
    .row-form {
      display: flex;
      gap: 8px;
      margin-top: 10px;
      flex-wrap: wrap;
    }
    .row-form input { flex: 1; min-width: 180px; }
    .login-box {
      max-width: 440px;
      margin: 64px auto;
    }
    .hidden { display: none !important; }
    @media (max-width: 640px) {
      .case-row, .doc-row { flex-direction: column; align-items: flex-start; }
    }
  </style>
</head>
<body>
  <header>
    <div class="brand">
      <span>KOHERENT</span>
      <span id="actorBadge" class="pill hidden"></span>
      <span id="docBadge" class="pill hidden"></span>
    </div>
    <div id="topActions" class="hidden" style="display:flex;gap:8px;flex-wrap:wrap;">
      <button onclick="triggerOodaScan()">OODA Scan</button>
      <a class="btn" href="/caldav/calendar.ics" target="_blank">iCal / CalDAV</a>
      <button onclick="logout()">Sign Out</button>
    </div>
  </header>

  <div id="loginView" class="card login-box hidden">
    <h2>Sign in to work.koherent.se</h2>
    <p style="color:var(--muted);margin-top:0;">Authenticate via local Zitadel OIDC (Passkey / WebAuthn) or paste a personal access token.</p>
    <div id="oidcLoginWrap" style="margin-bottom:16px;">
      <a class="btn primary" href="/auth/login" style="display:block;text-align:center;padding:10px;">Sign in with Zitadel (Positronic ID)</a>
    </div>
    <form onsubmit="submitTokenLogin(event)" class="row-form">
      <input id="tokenInput" type="password" placeholder="Bearer token (koh_...)" required>
      <button type="submit">Token Login</button>
    </form>
    <p id="loginError" style="color:var(--urgent);font-size:12px;"></p>
  </div>

  <main id="appView" class="hidden">
    <section id="gatesSection" class="card gate-card hidden">
      <h2 style="color:var(--urgent);">Human Gates — Agent Waiting for Decision</h2>
      <div id="gatesList"></div>
    </section>

    <section class="card now-card">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;">
        <h2>Now Focus</h2>
        <div id="nowActions"></div>
      </div>
      <div id="nowTitle" class="now-title">No active Now focus selected</div>
      <div id="nowTasks"></div>
      <form id="addTaskForm" onsubmit="submitNewTask(event)" class="row-form hidden">
        <input id="newTaskTitle" type="text" placeholder="Add step to current Now case..." required>
        <button type="submit">+ Step</button>
      </form>
    </section>

    <section class="card">
      <h2>Quick Capture (Inbox / Case / Agent Job)</h2>
      <form onsubmit="submitNewCase(event)" class="row-form">
        <input id="newCaseTitle" type="text" placeholder="Case or agent job title (press 'n' to focus)..." required>
        <select id="newCaseAssignee" style="width:auto;">
          <option value="">Assign: Me</option>
          <option value="pierre-emil">@pierre-emil</option>
          <option value="solveig">@solveig</option>
          <option value="hermes">@hermes (Agent)</option>
        </select>
        <select id="newCasePrio" style="width:auto;">
          <option value="high">High</option>
          <option value="critical">Critical</option>
          <option value="medium" selected>Medium</option>
          <option value="low">Low</option>
        </select>
        <input id="newCaseStart" type="datetime-local" style="width:auto;" title="Planned Start">
        <button type="submit" class="primary">Create</button>
      </form>
    </section>

    <div class="tabs">
      <button id="tabCases" class="active" onclick="switchTab('cases')">Active Cases</button>
      <button id="tabHermes" onclick="switchTab('hermes')">Hermes Queue</button>
      <button id="tabProjects" onclick="switchTab('projects')">Projects &amp; NAS Tiering</button>
      <button id="tabDocs" onclick="switchTab('docs')">OODA Document Manifest</button>
    </div>

    <section id="panelCases" class="card">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;margin-bottom:10px;">
        <h2 style="margin:0;" id="casesHeading">Active Cases</h2>
        <input id="caseFilterInput" type="search" placeholder="Filter cases (/)" oninput="renderCases()" style="max-width:260px;">
      </div>
      <div id="casesList"></div>
    </section>

    <section id="panelProjects" class="card hidden">
      <h2>Projects &amp; Hot/Cold Media Storage</h2>
      <div id="projectsList"></div>
    </section>

    <section id="panelDocs" class="card hidden">
      <h2>OODA Document Manifest (BLAKE3 Tracked)</h2>
      <div id="docsList"></div>
    </section>
  </main>

  <script>
    if ("serviceWorker" in navigator) {
      navigator.serviceWorker.register("/sw.js").catch(() => {});
    }

    let state = { me: null, summary: null, cases: [], projects: [], docs: [], tab: "cases", sse: null };

    function esc(s) {
      const d = document.createElement("div");
      d.textContent = String(s ?? "");
      return d.innerHTML;
    }

    async function api(path, opts = {}) {
      const res = await fetch(path, {
        credentials: "same-origin",
        headers: { "Content-Type": "application/json", ...(opts.headers || {}) },
        ...opts
      });
      if (res.status === 401) {
        showLogin();
        throw new Error("unauthorized");
      }
      return res.json();
    }

    function showLogin() {
      document.getElementById("loginView").classList.remove("hidden");
      document.getElementById("appView").classList.add("hidden");
      document.getElementById("topActions").classList.add("hidden");
      document.getElementById("actorBadge").classList.add("hidden");
      document.getElementById("docBadge").classList.add("hidden");
    }

    async function submitTokenLogin(ev) {
      ev.preventDefault();
      const token = document.getElementById("tokenInput").value.trim();
      const res = await fetch("/auth/token-session", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ token })
      });
      if (!res.ok) {
        document.getElementById("loginError").textContent = "Invalid or revoked Bearer token.";
        return;
      }
      document.getElementById("tokenInput").value = "";
      document.getElementById("loginError").textContent = "";
      await boot();
    }

    async function logout() {
      await fetch("/auth/logout", { method: "POST" });
      if (state.sse) { state.sse.close(); state.sse = null; }
      showLogin();
    }

    async function refreshAll() {
      const [summary, casesRes, projRes, docsRes] = await Promise.all([
        api("/api/v1/summary"),
        api("/api/v1/cases"),
        api("/api/v1/projects"),
        api("/api/v1/documents")
      ]);
      state.summary = summary;
      state.cases = casesRes.cases || [];
      state.projects = projRes.projects || [];
      state.docs = docsRes.documents || [];
      render();
    }

    function render() {
      const s = state.summary;
      if (!s) return;

      const actorBadge = document.getElementById("actorBadge");
      actorBadge.textContent = "@" + s.actor_id;
      actorBadge.className = "pill accent";

      const docBadge = document.getElementById("docBadge");
      const stale = (s.doc_health.stale || 0) + (s.doc_health.missing || 0);
      docBadge.textContent = stale > 0 ? `Docs: ${stale} stale/missing` : `Docs OK (${s.doc_health.fresh})`;
      docBadge.className = "pill " + (stale > 0 ? "urgent" : "ok");

      // Human Gates
      const gatesSec = document.getElementById("gatesSection");
      const gatesList = document.getElementById("gatesList");
      if (s.human_gates && s.human_gates.length > 0) {
        gatesSec.classList.remove("hidden");
        gatesList.innerHTML = s.human_gates.map(g => `
          <div class="case-row">
            <div>
              <strong>${esc(g.title)}</strong>
              <div style="color:var(--urgent);font-size:12px;">${esc(g.gate_prompt || g.status_detail)}</div>
            </div>
            <div style="display:flex;gap:6px;">
              <button class="primary" onclick="resolveGate('${esc(g.id)}')">Approve &amp; Resume Hermes</button>
            </div>
          </div>
        `).join("");
      } else {
        gatesSec.classList.add("hidden");
      }

      // Now Card
      const nowTitle = document.getElementById("nowTitle");
      const nowTasks = document.getElementById("nowTasks");
      const nowActions = document.getElementById("nowActions");
      const addTaskForm = document.getElementById("addTaskForm");
      if (s.now_case) {
        nowTitle.textContent = `[${s.now_case.priority}] ${s.now_case.title}`;
        addTaskForm.classList.remove("hidden");
        nowActions.innerHTML = `
          <button onclick="handToHermes('${esc(s.now_case.id)}')">Hand to Hermes</button>
          <button class="primary" onclick="closeCase('${esc(s.now_case.id)}')">Complete Case</button>
        `;
        nowTasks.innerHTML = (s.now_case_tasks || []).map(t => `
          <div class="task-row" onclick="toggleTask('${esc(t.id)}')">
            <div class="task-label ${t.done ? 'task-done' : ''}">
              <span>${t.done ? '[x]' : '[ ]'}</span>
              <span>${esc(t.title)}</span>
            </div>
          </div>
        `).join("");
      } else {
        nowTitle.textContent = "No active Now task selected";
        nowTasks.innerHTML = "";
        nowActions.innerHTML = "";
        addTaskForm.classList.add("hidden");
      }

      renderCases();
      renderProjects();
      renderDocs();
    }

    function renderCases() {
      const q = (document.getElementById("caseFilterInput").value || "").toLowerCase();
      let list = state.cases;
      if (state.tab === "hermes") {
        list = list.filter(c => c.assignee_id === "hermes" || c.agent_state !== "idle");
        document.getElementById("casesHeading").textContent = `Hermes & Agent Queue (${list.length})`;
      } else {
        list = list.filter(c => c.status !== "parked");
        document.getElementById("casesHeading").textContent = `Active Cases (${list.length})`;
      }
      if (q) {
        list = list.filter(c => c.title.toLowerCase().includes(q) || c.id.toLowerCase().includes(q));
      }
      document.getElementById("casesList").innerHTML = list.slice(0, 80).map(c => `
        <div class="case-row">
          <div>
            <div>
              ${c.is_now ? '<span class="pill accent">NOW</span> ' : ''}
              <span class="pill">${esc(c.priority)}</span>
              <span class="pill">${esc(c.status)}</span>
              <span class="pill">@${esc(c.assignee_id)}</span>
              ${c.planned_start ? `<span class="pill warn">${esc(c.planned_start)}</span>` : ''}
            </div>
            <div style="margin-top:4px;font-weight:600;">${esc(c.title)}</div>
          </div>
          <div style="display:flex;gap:6px;flex-wrap:wrap;">
            <button onclick="setNow('${esc(c.id)}')">Focus Now</button>
            <button onclick="handToHermes('${esc(c.id)}')">→ Hermes</button>
            <button onclick="closeCase('${esc(c.id)}')">Close</button>
          </div>
        </div>
      `).join("");
    }

    function renderProjects() {
      document.getElementById("projectsList").innerHTML = state.projects.map(p => {
        const isCold = p.storage_tier === "cold_nas";
        const tierClass = isCold ? "warn" : "ok";
        const actionBtn = p.products_dir
          ? (isCold
              ? `<button class="primary" onclick="hydrateProject('${esc(p.id)}')">Hydrate to SSD</button>`
              : `<button onclick="offloadProject('${esc(p.id)}')">Offload Heavy Media → NAS</button>`)
          : "";
        return `
          <div class="case-row">
            <div>
              <span class="pill ${tierClass}">${esc(p.storage_tier.toUpperCase())}</span>
              <span class="pill">${esc(p.status)}</span>
              <strong style="margin-left:6px;">${esc(p.title)}</strong>
              ${p.products_dir ? `<div style="color:var(--muted);font-size:12px;">${esc(p.products_dir)}</div>` : ''}
            </div>
            <div>${actionBtn}</div>
          </div>
        `;
      }).join("");
    }

    function renderDocs() {
      document.getElementById("docsList").innerHTML = state.docs.map(d => {
        const cls = d.freshness_state === "fresh" ? "ok" : "urgent";
        const shortHash = d.blake3_hash ? d.blake3_hash.slice(0, 12) : "no-hash";
        return `
          <div class="doc-row">
            <div>
              <span class="pill ${cls}">${esc(d.freshness_state.toUpperCase())}</span>
              <strong style="margin-left:6px;">${esc(d.title)}</strong>
              <div style="color:var(--muted);font-size:12px;">${esc(d.file_path)} · BLAKE3: ${esc(shortHash)}</div>
            </div>
            <button onclick="verifyDoc('${esc(d.id)}')">Verify Fresh</button>
          </div>
        `;
      }).join("");
    }

    function switchTab(tab) {
      state.tab = tab;
      ["Cases", "Hermes", "Projects", "Docs"].forEach(n => {
        document.getElementById("tab" + n).classList.toggle("active", n.toLowerCase() === tab);
      });
      document.getElementById("panelCases").classList.toggle("hidden", !(tab === "cases" || tab === "hermes"));
      document.getElementById("panelProjects").classList.toggle("hidden", tab !== "projects");
      document.getElementById("panelDocs").classList.toggle("hidden", tab !== "docs");
      renderCases();
    }

    async function setNow(id) { await api(`/api/v1/cases/${encodeURIComponent(id)}/now`, { method: "POST" }); await refreshAll(); }
    async function toggleTask(id) { await api(`/api/v1/tasks/${encodeURIComponent(id)}/toggle`, { method: "POST" }); await refreshAll(); }
    async function closeCase(id) { await api(`/api/v1/cases/${encodeURIComponent(id)}/close`, { method: "POST", body: JSON.stringify({ outcome: "Completed via Webapp" }) }); await refreshAll(); }
    async function handToHermes(id) { await api(`/api/v1/cases/${encodeURIComponent(id)}/resolve-gate`, { method: "POST", body: JSON.stringify({ decision: "Queued for Hermes execution", next_assignee: "hermes" }) }); await refreshAll(); }
    async function resolveGate(id) {
      const decision = prompt("Decision / guidance for Hermes:", "Approved");
      if (!decision) return;
      await api(`/api/v1/cases/${encodeURIComponent(id)}/resolve-gate`, { method: "POST", body: JSON.stringify({ decision, next_assignee: "hermes" }) });
      await refreshAll();
    }
    async function verifyDoc(id) { await api(`/api/v1/documents/${encodeURIComponent(id)}/verify`, { method: "POST" }); await refreshAll(); }
    async function triggerOodaScan() { await api("/api/v1/ooda/scan", { method: "POST" }); await refreshAll(); }
    async function offloadProject(id) { await api(`/api/v1/projects/${encodeURIComponent(id)}/offload`, { method: "POST", body: JSON.stringify({ dry_run: false }) }); await refreshAll(); }
    async function hydrateProject(id) { await api(`/api/v1/projects/${encodeURIComponent(id)}/hydrate`, { method: "POST" }); await refreshAll(); }

    async function submitNewCase(ev) {
      ev.preventDefault();
      const title = document.getElementById("newCaseTitle").value.trim();
      const assignee = document.getElementById("newCaseAssignee").value || undefined;
      const priority = document.getElementById("newCasePrio").value;
      const startRaw = document.getElementById("newCaseStart").value;
      await api("/api/v1/cases", {
        method: "POST",
        body: JSON.stringify({
          title,
          assignee_id: assignee,
          priority,
          planned_start: startRaw ? new Date(startRaw).toISOString() : undefined
        })
      });
      document.getElementById("newCaseTitle").value = "";
      await refreshAll();
    }

    async function submitNewTask(ev) {
      ev.preventDefault();
      if (!state.summary?.now_case) return;
      const title = document.getElementById("newTaskTitle").value.trim();
      await api(`/api/v1/cases/${encodeURIComponent(state.summary.now_case.id)}/tasks`, {
        method: "POST",
        body: JSON.stringify({ title })
      });
      document.getElementById("newTaskTitle").value = "";
      await refreshAll();
    }

    document.addEventListener("keydown", (e) => {
      if (["INPUT", "TEXTAREA", "SELECT"].includes(document.activeElement?.tagName)) return;
      if (e.key === "n") { e.preventDefault(); document.getElementById("newCaseTitle").focus(); }
      if (e.key === "/") { e.preventDefault(); document.getElementById("caseFilterInput").focus(); }
    });

    async function boot() {
      try {
        const me = await api("/api/v1/auth/me");
        state.me = me;
        document.getElementById("loginView").classList.add("hidden");
        document.getElementById("appView").classList.remove("hidden");
        document.getElementById("topActions").classList.remove("hidden");
        await refreshAll();
        if (state.sse) state.sse.close();
        state.sse = new EventSource("/api/v1/events/stream");
        state.sse.onmessage = () => refreshAll();
        ["case.created","case.now_set","case.claimed","case.gate_opened","case.gate_resolved","case.closed","task.toggled","task.created","document.verified","ooda.issues_detected"].forEach(evName => {
          state.sse.addEventListener(evName, () => refreshAll());
        });
      } catch (_) {
        showLogin();
      }
    }

    boot();
  </script>
</body>
</html>
"##;

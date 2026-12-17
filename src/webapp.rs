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
    main.wide-main { max-width: 1680px; }
    .crm-toolbar {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      gap: 8px;
      margin-bottom: 12px;
    }
    .crm-toolbar select, .crm-toolbar input { width: auto; min-width: 150px; }
    .crm-board {
      display: flex;
      gap: 12px;
      overflow-x: auto;
      padding-bottom: 10px;
      align-items: flex-start;
    }
    .crm-col {
      min-width: 265px;
      max-width: 285px;
      flex: 0 0 270px;
      background: var(--bg);
      border: 1px solid var(--border);
      border-radius: 6px;
      padding: 10px;
      display: flex;
      flex-direction: column;
      gap: 8px;
    }
    .crm-col.drag-over {
      border-color: var(--accent);
      background: var(--panel-hover);
    }
    .crm-col-head {
      display: flex;
      justify-content: space-between;
      align-items: flex-start;
      gap: 6px;
      border-bottom: 1px solid var(--border);
      padding-bottom: 8px;
    }
    .crm-deal-card {
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 5px;
      padding: 9px;
      cursor: grab;
      display: flex;
      flex-direction: column;
      gap: 5px;
    }
    .crm-deal-card:hover { border-color: var(--accent); }
    .crm-deal-card.tier-A { border-left: 3px solid var(--ok); }
    .crm-deal-card.tier-B { border-left: 3px solid var(--accent); }
    .crm-deal-card.tier-C { border-left: 3px solid var(--muted); }
    .crm-subbox {
      background: var(--bg);
      border: 1px solid var(--border);
      border-radius: 6px;
      padding: 12px;
      margin-bottom: 12px;
    }
    .crm-table {
      width: 100%;
      border-collapse: collapse;
      font-size: 12px;
      margin-top: 8px;
    }
    .crm-table th, .crm-table td {
      text-align: left;
      padding: 6px 8px;
      border-bottom: 1px solid var(--border);
      vertical-align: top;
    }
    .crm-table th { color: var(--muted); font-weight: 600; }
    .crm-detail-grid {
      display: grid;
      grid-template-columns: 1fr 1fr;
      gap: 14px;
    }
    .tag-bar {
      display: flex;
      flex-wrap: wrap;
      gap: 5px;
      margin-bottom: 10px;
      align-items: center;
    }
    .tag-chip {
      display: inline-flex;
      align-items: center;
      gap: 4px;
      padding: 2px 8px;
      border-radius: 12px;
      font-size: 11px;
      border: 1px solid var(--border);
      background: var(--bg);
      color: var(--muted);
      cursor: pointer;
    }
    .tag-chip:hover { border-color: var(--accent); color: var(--fg); }
    .tag-chip.active { background: var(--accent); color: #11131a; border-color: var(--accent); font-weight: 700; }
    @media (max-width: 900px) { .crm-detail-grid { grid-template-columns: 1fr; } }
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
      <button id="tabCrm" onclick="switchTab('crm')">AI Sales &amp; CRM Pipes</button>
      <button id="tabFin" onclick="switchTab('fin')">Ekonomi &amp; Bokf&ouml;ring</button>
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

    <section id="panelCrm" class="card hidden">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:10px;">
        <h2 style="margin:0;">AI-Native Sales &amp; CRM Pipelines</h2>
        <div style="display:flex;gap:8px;flex-wrap:wrap;">
          <button onclick="toggleCrmPanel('newPipe')">+ Ny Pipe</button>
          <button class="primary" onclick="toggleCrmPanel('universe')">+ Mass-skapa Deals (Universe)</button>
        </div>
      </div>

      <div class="crm-toolbar">
        <select id="crmPipeSelect" onchange="selectCrmPipe(this.value)"></select>
        <input id="crmBoardQuery" type="search" placeholder="Filtrera deals i pipen..." oninput="renderCrmBoard()" style="min-width:190px;">
        <select id="crmBoardTier" onchange="renderCrmBoard()" style="min-width:100px;">
          <option value="">Alla tiers</option>
          <option value="A">Tier A</option>
          <option value="B">Tier B</option>
          <option value="C">Tier C</option>
        </select>
        <span id="crmPipeMeta" class="pill"></span>
      </div>
      <div id="crmBoardTags" class="tag-bar"></div>

      <div id="crmNewPipeBox" class="crm-subbox hidden">
        <h3>Skapa ny AI-Native Pipeline</h3>
        <form onsubmit="submitNewPipe(event)" class="row-form">
          <select id="newPipeOrg" style="width:auto;"></select>
          <input id="newPipeName" type="text" placeholder="Namn, t.ex. Publierai Lokalpress SE" required>
          <select id="newPipePreset" style="width:auto;">
            <option value="ai-native-b2b">Preset: AI-Native B2B (Kontaktjakt → Research → Gåva → Gate → Skickad)</option>
            <option value="podcast">Preset: Podcast-tourné (Avsnitt → Kontakt → Pitch → Gate → Inspelning)</option>
            <option value="investor">Preset: Investerare &amp; Partners (Tes → PDF-dragning → Gate → Möte)</option>
            <option value="consulting">Preset: Konsult (Data-research → Offert → Gate → Uppdrag)</option>
          </select>
          <button type="submit" class="primary">Skapa Pipe</button>
          <button type="button" onclick="toggleCrmPanel('none')">Stäng</button>
        </form>
      </div>

      <div id="crmUniverseBox" class="crm-subbox hidden">
        <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
          <h3 style="margin:0;">Universe — Filtrera target orgs &amp; mass-skapa deals</h3>
          <button type="button" onclick="toggleCrmPanel('none')">Stäng</button>
        </div>
        <div class="crm-toolbar" style="margin-top:8px;">
          <select id="uOrg" onchange="loadUniverseFacetsAndList()"></select>
          <select id="uSegment" onchange="loadUniverseList()"><option value="">Alla segment</option></select>
          <select id="uCountry" onchange="loadUniverseList()"><option value="">Alla länder</option></select>
          <select id="uTier" onchange="loadUniverseList()">
            <option value="">Alla tiers</option>
            <option value="A">Tier A</option>
            <option value="B">Tier B</option>
            <option value="C">Tier C</option>
          </select>
          <select id="uTag" onchange="loadUniverseList()"><option value="">Alla taggar</option></select>
          <input id="uQuery" type="search" placeholder="Sök bolag / varför nu..." oninput="loadUniverseList()">
          <select id="uLimit" onchange="loadUniverseList()" style="min-width:90px;">
            <option value="25">Visa 25</option>
            <option value="50" selected>Visa 50</option>
            <option value="150">Visa 150</option>
          </select>
          <label style="display:inline-flex;align-items:center;gap:5px;font-size:12px;">
            <input id="uExcludeInPipe" type="checkbox" checked onchange="loadUniverseList()" style="width:auto;">
            Dölj redan i pipen
          </label>
        </div>
        <div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:6px;">
          <button type="button" onclick="toggleAllUniverse(true)">Markera alla</button>
          <button type="button" onclick="toggleAllUniverse(false)">Avmarkera</button>
          <button type="button" class="primary" onclick="batchCreateSelectedDeals()" id="uCreateBtn">Mass-skapa markerade deals</button>
          <input id="uBatchTagInput" type="text" placeholder="Ny tagg (t.ex. prio-jan)..." style="width:180px;">
          <button type="button" onclick="batchTagSelectedAccounts()">+ Tagga markerade</button>
          <span id="uCountInfo" class="pill"></span>
        </div>
        <div style="max-height:320px;overflow-y:auto;">
          <table class="crm-table">
            <thead>
              <tr>
                <th style="width:28px;"></th>
                <th>Tier</th>
                <th>Organisation</th>
                <th>Segment</th>
                <th>Taggar</th>
                <th>Kontakter</th>
                <th>Varför nu / Signal</th>
              </tr>
            </thead>
            <tbody id="uTableBody"></tbody>
          </table>
        </div>
      </div>

      <div id="crmBoard" class="crm-board"></div>

      <div id="crmDealDetail" class="crm-subbox hidden" style="margin-top:14px;"></div>
    </section>

    <section id="panelProjects" class="card hidden">
      <h2>Projects &amp; Hot/Cold Media Storage</h2>
      <div id="projectsList"></div>
    </section>

    <section id="panelDocs" class="card hidden">
      <h2>OODA Document Manifest (BLAKE3 Tracked)</h2>
      <div id="docsList"></div>
    </section>

    <section id="panelFin" class="card hidden">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:10px;">
        <h2 style="margin:0;">Ekonomi, Bokf&ouml;ring &amp; Fakturering (E14)</h2>
        <div style="display:flex;gap:8px;flex-wrap:wrap;">
          <button onclick="toggleFinModal('newBook')">+ Ny Bok</button>
          <button onclick="downloadSie4e()">Ladda ner SIE 4E (.se)</button>
        </div>
      </div>

      <div class="crm-toolbar" style="margin-bottom:10px;">
        <select id="finBookSelect" onchange="selectFinBook(this.value)"></select>
        <span id="finBookMeta" class="pill"></span>
        <label style="font-size:12px;display:flex;align-items:center;gap:4px;">
          <input id="finIncludeDrafts" type="checkbox" checked onchange="loadFinBook(state.finBookId)"> Inkludera utkast i rapport
        </label>
      </div>

      <div class="tabs" style="margin-bottom:12px;">
        <button id="finSubOverview" class="active" onclick="switchFinSub('overview')">&Ouml;versikt &amp; Rapporter</button>
        <button id="finSubVouchers" onclick="switchFinSub('vouchers')">Verifikat</button>
        <button id="finSubBank" onclick="switchFinSub('bank')">Bankavst&auml;mning</button>
        <button id="finSubConsulting" onclick="switchFinSub('consulting')">Tid &amp; Cool Company</button>
        <button id="finSubBudget" onclick="switchFinSub('budget')">Familjens Mat &amp; Budget</button>
      </div>

      <div id="finModalNewBook" class="card hidden" style="margin-bottom:12px;border-color:var(--accent);">
        <h3 style="margin-top:0;">Skapa ny bokf&ouml;ringsbok</h3>
        <form onsubmit="submitNewFinBook(event)" style="display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:8px;">
          <input id="finNewBookName" placeholder="Namn (t.ex. Publierai AB)" required>
          <select id="finNewBookOrg"></select>
          <select id="finNewBookType">
            <option value="ab">Aktiebolag (AB)</option>
            <option value="ef">Enskild firma</option>
            <option value="inc">US Inc / Delaware</option>
            <option value="consulting">Konsult / Cool Company</option>
            <option value="household">Hush&aring;ll / Familj</option>
            <option value="personal">Privat</option>
          </select>
          <select id="finNewBookChart">
            <option value="bas2026">BAS 2026 (Sverige)</option>
            <option value="us_gaap">US GAAP (Delaware)</option>
            <option value="household">Hush&aring;llskontoplan</option>
            <option value="consulting">Konsultkontoplan</option>
          </select>
          <input id="finNewBookOrgNr" placeholder="Org.nr / EIN (valfritt)">
          <input id="finNewBookCur" value="SEK" placeholder="Valuta (SEK/USD/EUR)">
          <button type="submit" class="primary">Skapa bok</button>
          <button type="button" onclick="toggleFinModal(null)">Avbryt</button>
        </form>
      </div>

      <div id="finViewOverview"></div>
      <div id="finViewVouchers" class="hidden"></div>
      <div id="finViewBank" class="hidden"></div>
      <div id="finViewConsulting" class="hidden"></div>
      <div id="finViewBudget" class="hidden"></div>
    </section>
  </main>

  <script>
    if ("serviceWorker" in navigator) {
      navigator.serviceWorker.register("/sw.js").catch(() => {});
    }

    let state = {
      me: null, summary: null, cases: [], projects: [], docs: [], orgs: [],
      crmPipes: [], crmPipeId: null, crmBoard: null, crmBoardTagSet: new Set(), crmAccounts: [], crmSelected: new Set(), crmDealDetail: null,
      finBooks: [], finBookId: null, finSub: "overview", finAccounts: [], finVouchers: [], finBankTxs: [], finReport: null, finBudget: null, finTime: [], finInvoices: [], finConsulting: null,
      tab: "cases", sse: null
    };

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
      const [summary, casesRes, projRes, docsRes, orgsRes, pipesRes, finBooksRes] = await Promise.all([
        api("/api/v1/summary"),
        api("/api/v1/cases"),
        api("/api/v1/projects"),
        api("/api/v1/documents"),
        api("/api/v1/orgs"),
        api("/api/v1/crm/pipelines"),
        api("/api/v1/finance/books").catch(() => ({ books: [] }))
      ]);
      state.summary = summary;
      state.cases = casesRes.cases || [];
      state.projects = projRes.projects || [];
      state.docs = docsRes.documents || [];
      state.orgs = orgsRes.orgs || [];
      state.crmPipes = pipesRes.pipelines || [];
      state.finBooks = finBooksRes.books || [];
      if (!state.crmPipeId && state.crmPipes.length > 0) {
        state.crmPipeId = state.crmPipes[0].id;
      }
      if (!state.finBookId && state.finBooks.length > 0) {
        state.finBookId = state.finBooks[0].id;
      }
      if (state.tab === "crm" && state.crmPipeId) {
        await loadCrmBoard(state.crmPipeId);
      }
      if (state.tab === "fin" && state.finBookId) {
        await loadFinBook(state.finBookId);
      }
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
      renderCrmChrome();
      if (state.tab === "crm") renderCrmBoard();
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
      ["Cases", "Hermes", "Crm", "Fin", "Projects", "Docs"].forEach(n => {
        document.getElementById("tab" + n).classList.toggle("active", n.toLowerCase() === tab);
      });
      document.getElementById("appView").classList.toggle("wide-main", tab === "crm" || tab === "fin");
      document.getElementById("panelCases").classList.toggle("hidden", !(tab === "cases" || tab === "hermes"));
      document.getElementById("panelCrm").classList.toggle("hidden", tab !== "crm");
      document.getElementById("panelFin").classList.toggle("hidden", tab !== "fin");
      document.getElementById("panelProjects").classList.toggle("hidden", tab !== "projects");
      document.getElementById("panelDocs").classList.toggle("hidden", tab !== "docs");
      renderCases();
      if (tab === "crm") {
        renderCrmChrome();
        if (state.crmPipeId) loadCrmBoard(state.crmPipeId);
      }
      if (tab === "fin") {
        renderFinChrome();
        if (state.finBookId) loadFinBook(state.finBookId);
      }
    }

    // ---- E13 AI-Native Sales & CRM UI ----
    function renderCrmChrome() {
      const pipeSel = document.getElementById("crmPipeSelect");
      if (state.crmPipes.length === 0) {
        pipeSel.innerHTML = `<option value="">Inga pipes ännu — klicka "+ Ny Pipe"</option>`;
      } else {
        pipeSel.innerHTML = state.crmPipes.map(p =>
          `<option value="${esc(p.id)}" ${p.id === state.crmPipeId ? "selected" : ""}>[${esc(p.org_id)}] ${esc(p.name)} (${p.deal_count})</option>`
        ).join("");
      }
      const orgOpts = state.orgs.map(o => `<option value="${esc(o.id)}">${esc(o.id)} (${esc(o.kind)})</option>`).join("");
      const newPipeOrg = document.getElementById("newPipeOrg");
      if (newPipeOrg && !newPipeOrg.options.length) newPipeOrg.innerHTML = orgOpts;
      const uOrg = document.getElementById("uOrg");
      if (uOrg && !uOrg.options.length) {
        uOrg.innerHTML = `<option value="">Alla orgs</option>` + orgOpts;
      }
    }

    function toggleCrmPanel(which) {
      document.getElementById("crmNewPipeBox").classList.toggle("hidden", which !== "newPipe");
      document.getElementById("crmUniverseBox").classList.toggle("hidden", which !== "universe");
      if (which === "universe") {
        const curPipe = state.crmPipes.find(p => p.id === state.crmPipeId);
        if (curPipe) document.getElementById("uOrg").value = curPipe.org_id;
        loadUniverseFacetsAndList();
      }
    }

    async function selectCrmPipe(pid) {
      state.crmPipeId = pid || null;
      state.crmDealDetail = null;
      state.crmBoardTagSet = new Set();
      document.getElementById("crmDealDetail").classList.add("hidden");
      if (pid) await loadCrmBoard(pid);
    }

    function toggleBoardTag(tag) {
      if (state.crmBoardTagSet.has(tag)) state.crmBoardTagSet.delete(tag);
      else state.crmBoardTagSet.add(tag);
      renderCrmBoard();
    }

    function dealMatchesBoardFilters(d) {
      const q = (document.getElementById("crmBoardQuery")?.value || "").trim().toLowerCase();
      const tier = document.getElementById("crmBoardTier")?.value || "";
      if (tier && d.account_tier !== tier) return false;
      if (state.crmBoardTagSet.size > 0) {
        const dtags = new Set((d.account_tags || []).map(t => t.toLowerCase()));
        for (const req of state.crmBoardTagSet) {
          if (!dtags.has(req)) return false;
        }
      }
      if (q) {
        const hay = `${d.title} ${d.account_segment} ${d.account_why_now} ${d.primary_contact_name || ''} ${(d.account_tags || []).join(' ')}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    }

    async function loadCrmBoard(pid) {
      const res = await api(`/api/v1/crm/pipelines/${encodeURIComponent(pid)}`);
      state.crmBoard = res.board;
      renderCrmBoard();
    }

    function stageBadgeClass(kind) {
      if (kind === "agent") return "accent";
      if (kind === "gate") return "urgent";
      if (kind === "won") return "ok";
      if (kind === "outreach") return "warn";
      return "";
    }

    function renderCrmBoard() {
      const b = state.crmBoard;
      const meta = document.getElementById("crmPipeMeta");
      const wrap = document.getElementById("crmBoard");
      const tagBar = document.getElementById("crmBoardTags");
      if (!b) {
        meta.textContent = "Ingen pipe vald";
        tagBar.innerHTML = "";
        wrap.innerHTML = `<div style="color:var(--muted);">Skapa eller välj en pipeline ovan.</div>`;
        return;
      }
      // Compute tag counts across all deals in this pipeline
      const tagCounts = new Map();
      for (const col of b.columns) {
        for (const d of col.deals) {
          for (const t of (d.account_tags || [])) {
            const k = t.toLowerCase();
            tagCounts.set(k, (tagCounts.get(k) || 0) + 1);
          }
        }
      }
      const sortedTags = Array.from(tagCounts.entries()).sort((a, c) => c[1] - a[1] || a[0].localeCompare(c[0]));
      if (sortedTags.length > 0) {
        tagBar.innerHTML = `<span style="font-size:11px;color:var(--muted);">Taggar:</span>` +
          sortedTags.slice(0, 28).map(([t, n]) =>
            `<span class="tag-chip ${state.crmBoardTagSet.has(t) ? 'active' : ''}" onclick="toggleBoardTag('${esc(t)}')">#${esc(t)} (${n})</span>`
          ).join("") +
          (state.crmBoardTagSet.size > 0 ? `<button style="padding:2px 7px;font-size:11px;" onclick="state.crmBoardTagSet.clear();renderCrmBoard();">Rensa filter</button>` : '');
      } else {
        tagBar.innerHTML = "";
      }

      const filteredCols = b.columns.map(col => ({
        stage: col.stage,
        deals: col.deals.filter(dealMatchesBoardFilters)
      }));
      const shownCount = filteredCols.reduce((acc, c) => acc + c.deals.length, 0);
      meta.textContent = `Org: ${b.pipeline.org_id} · ${b.columns.length} steg · visar ${shownCount} / ${b.total_deals} deals`;

      wrap.innerHTML = filteredCols.map((col, idx) => {
        const st = col.stage;
        const nextSt = filteredCols[idx + 1]?.stage;
        const kindLabel = st.agent_profile ? `${st.stage_kind.toUpperCase()}:${st.agent_profile}` : st.stage_kind.toUpperCase();
        const visibleIds = col.deals.map(d => d.id);
        const batchBtn = (nextSt && col.deals.length > 0)
          ? `<button style="padding:3px 7px;font-size:11px;" title="Flytta ${col.deals.length} synliga deals till ${esc(nextSt.name)}" onclick="batchMoveIds('${esc(nextSt.id)}', ${esc(JSON.stringify(visibleIds))})">→ Alla (${col.deals.length})</button>`
          : "";
        return `
          <div class="crm-col" ondragover="event.preventDefault();this.classList.add('drag-over')" ondragleave="this.classList.remove('drag-over')" ondrop="onDealDrop(event,'${esc(st.id)}')">
            <div class="crm-col-head">
              <div>
                <div style="font-weight:700;font-size:13px;">${st.position}. ${esc(st.name)} <span style="color:var(--muted);">(${col.deals.length})</span></div>
                <div style="margin-top:4px;display:flex;gap:4px;flex-wrap:wrap;">
                  <span class="pill ${stageBadgeClass(st.stage_kind)}" style="font-size:10px;padding:1px 6px;">${esc(kindLabel)}</span>
                  ${st.auto_create_case ? '<span class="pill" style="font-size:10px;padding:1px 6px;">auto-case</span>' : ''}
                </div>
              </div>
              ${batchBtn}
            </div>
            ${col.deals.slice(0, 60).map(d => `
              <div class="crm-deal-card tier-${esc(d.account_tier)}" draggable="true" ondragstart="event.dataTransfer.setData('text/plain','${esc(d.id)}')" onclick="openDealDetail('${esc(d.id)}')">
                <div style="display:flex;justify-content:space-between;align-items:center;gap:4px;">
                  <strong style="font-size:13px;">${esc(d.title)}</strong>
                  <span class="pill ${d.account_tier === 'A' ? 'ok' : ''}" style="font-size:10px;padding:1px 5px;">${esc(d.account_tier)}</span>
                </div>
                <div style="font-size:11px;color:var(--muted);">
                  ${esc(d.account_segment)}${d.account_country ? ' · ' + esc(d.account_country) : ''}
                </div>
                ${(d.account_tags || []).length ? `<div style="display:flex;gap:3px;flex-wrap:wrap;">${d.account_tags.slice(0, 4).map(t => `<span class="pill" style="font-size:9px;padding:0 4px;">#${esc(t)}</span>`).join("")}</div>` : ''}
                <div style="font-size:11px;color:${d.primary_contact_name ? 'var(--fg)' : 'var(--warn)'};">
                  ${d.primary_contact_name ? esc(d.primary_contact_name) + (d.primary_contact_email ? ' · ' + esc(d.primary_contact_email) : '') : 'Saknar kontakt'}
                </div>
                ${d.account_why_now ? `<div style="font-size:11px;color:var(--muted);line-height:1.35;">${esc(d.account_why_now.slice(0, 95))}${d.account_why_now.length > 95 ? '…' : ''}</div>` : ''}
                <div style="display:flex;justify-content:space-between;align-items:center;gap:4px;margin-top:3px;flex-wrap:wrap;">
                  <div style="display:flex;gap:4px;flex-wrap:wrap;">
                    ${d.artifacts.length ? `<span class="pill ok" style="font-size:10px;padding:1px 5px;">📎 ${d.artifacts.length}</span>` : ''}
                    ${d.active_case_id ? `<span class="pill ${d.active_case_state === 'blocked_on_human' ? 'urgent' : 'accent'}" style="font-size:10px;padding:1px 5px;">case:${esc(d.active_case_state || 'active')}</span>` : ''}
                  </div>
                  ${nextSt ? `<button style="padding:2px 7px;font-size:11px;" onclick="event.stopPropagation();moveDeal('${esc(d.id)}','${esc(nextSt.id)}')">→</button>` : ''}
                </div>
              </div>
            `).join("")}
            ${col.deals.length > 60 ? `<div style="font-size:11px;color:var(--muted);text-align:center;">+ ${col.deals.length - 60} till — filtrera med taggar ovan</div>` : ''}
          </div>
        `;
      }).join("");
    }

    async function submitNewPipe(ev) {
      ev.preventDefault();
      const res = await api("/api/v1/crm/pipelines", {
        method: "POST",
        body: JSON.stringify({
          org_id: document.getElementById("newPipeOrg").value,
          name: document.getElementById("newPipeName").value.trim(),
          preset: document.getElementById("newPipePreset").value
        })
      });
      document.getElementById("newPipeName").value = "";
      state.crmPipeId = res.board.pipeline.id;
      toggleCrmPanel("none");
      await refreshAll();
    }

    async function loadUniverseFacetsAndList() {
      const org = document.getElementById("uOrg").value;
      const q = org ? `?org_id=${encodeURIComponent(org)}` : "";
      const fRes = await api(`/api/v1/crm/accounts/facets${q}`);
      const f = fRes.facets || { segments: [], countries: [], tags: [] };
      document.getElementById("uSegment").innerHTML = `<option value="">Alla segment</option>` +
        f.segments.map(([s, n]) => `<option value="${esc(s)}">${esc(s)} (${n})</option>`).join("");
      document.getElementById("uCountry").innerHTML = `<option value="">Alla länder</option>` +
        f.countries.map(([c, n]) => `<option value="${esc(c)}">${esc(c)} (${n})</option>`).join("");
      document.getElementById("uTag").innerHTML = `<option value="">Alla taggar</option>` +
        (f.tags || []).map(([t, n]) => `<option value="${esc(t)}">#${esc(t)} (${n})</option>`).join("");
      await loadUniverseList();
    }

    async function loadUniverseList() {
      const params = new URLSearchParams();
      const org = document.getElementById("uOrg").value;
      const seg = document.getElementById("uSegment").value;
      const country = document.getElementById("uCountry").value;
      const tier = document.getElementById("uTier").value;
      const tag = document.getElementById("uTag").value;
      const q = document.getElementById("uQuery").value.trim();
      const lim = document.getElementById("uLimit").value;
      if (org) params.set("org_id", org);
      if (seg) params.set("segment", seg);
      if (country) params.set("country", country);
      if (tier) params.set("tier", tier);
      if (tag) params.set("tag", tag);
      if (q) params.set("q", q);
      if (lim) params.set("limit", lim);
      if (document.getElementById("uExcludeInPipe").checked && state.crmPipeId) {
        params.set("exclude_pipeline_id", state.crmPipeId);
      }
      const res = await api(`/api/v1/crm/accounts?${params.toString()}`);
      state.crmAccounts = res.accounts || [];
      state.crmSelected = new Set(state.crmAccounts.map(a => a.id));
      renderUniverseTable();
    }

    function renderUniverseTable() {
      document.getElementById("uCountInfo").textContent = `${state.crmSelected.size} / ${state.crmAccounts.length} markerade`;
      document.getElementById("uCreateBtn").textContent = `Mass-skapa ${state.crmSelected.size} deals i vald pipe`;
      document.getElementById("uTableBody").innerHTML = state.crmAccounts.map(a => `
        <tr>
          <td><input type="checkbox" ${state.crmSelected.has(a.id) ? "checked" : ""} onchange="toggleUniverseRow('${esc(a.id)}',this.checked)" style="width:auto;"></td>
          <td><span class="pill ${a.tier === 'A' ? 'ok' : ''}">${esc(a.tier)}</span></td>
          <td><strong>${esc(a.name)}</strong><div style="color:var(--muted);font-size:11px;">${esc(a.country)}${a.region ? ' · ' + esc(a.region) : ''}</div></td>
          <td>${esc(a.segment)}</td>
          <td>${(a.tags || []).map(t => `<span class="pill" style="font-size:10px;padding:0 5px;margin:1px;">#${esc(t)}</span>`).join("")}</td>
          <td>${a.contact_count}</td>
          <td style="color:var(--muted);">${esc((a.why_now || a.size_signal || '').slice(0, 120))}</td>
        </tr>
      `).join("");
    }

    async function batchTagSelectedAccounts() {
      const raw = document.getElementById("uBatchTagInput").value.trim();
      if (!raw || state.crmSelected.size === 0) return;
      const tags = raw.split(",").map(s => s.trim()).filter(Boolean);
      await api("/api/v1/crm/accounts/batch-tag", {
        method: "POST",
        body: JSON.stringify({ account_ids: Array.from(state.crmSelected), add: tags })
      });
      document.getElementById("uBatchTagInput").value = "";
      await loadUniverseFacetsAndList();
      await refreshAll();
    }

    function toggleUniverseRow(id, checked) {
      if (checked) state.crmSelected.add(id); else state.crmSelected.delete(id);
      document.getElementById("uCountInfo").textContent = `${state.crmSelected.size} / ${state.crmAccounts.length} markerade`;
      document.getElementById("uCreateBtn").textContent = `Mass-skapa ${state.crmSelected.size} deals i vald pipe`;
    }

    function toggleAllUniverse(on) {
      state.crmSelected = on ? new Set(state.crmAccounts.map(a => a.id)) : new Set();
      renderUniverseTable();
    }

    async function batchCreateSelectedDeals() {
      if (!state.crmPipeId) { alert("Välj eller skapa en pipeline först."); return; }
      const ids = Array.from(state.crmSelected);
      if (ids.length === 0) return;
      await api("/api/v1/crm/deals/batch", {
        method: "POST",
        body: JSON.stringify({ pipeline_id: state.crmPipeId, account_ids: ids })
      });
      await loadUniverseList();
      await refreshAll();
    }

    async function onDealDrop(ev, stageId) {
      ev.preventDefault();
      ev.currentTarget.classList.remove("drag-over");
      const dealId = ev.dataTransfer.getData("text/plain");
      if (dealId) await moveDeal(dealId, stageId);
    }

    async function moveDeal(dealId, stageId, dispatch) {
      await api(`/api/v1/crm/deals/${encodeURIComponent(dealId)}/move`, {
        method: "POST",
        body: JSON.stringify({ stage_id: stageId, dispatch: dispatch ?? null })
      });
      await refreshAll();
      if (state.crmDealDetail?.deal?.id === dealId) await openDealDetail(dealId);
    }

    async function batchMoveIds(toStageId, dealIds) {
      if (!state.crmPipeId || !dealIds || dealIds.length === 0) return;
      await api("/api/v1/crm/deals/batch-move", {
        method: "POST",
        body: JSON.stringify({ pipeline_id: state.crmPipeId, to_stage_id: toStageId, deal_ids: dealIds })
      });
      await refreshAll();
    }

    async function updateAccountTag(accountId, addList, removeList, dealId) {
      await api(`/api/v1/crm/accounts/${encodeURIComponent(accountId)}/tags`, {
        method: "POST",
        body: JSON.stringify({ add: addList, remove: removeList })
      });
      await refreshAll();
      if (dealId) await openDealDetail(dealId);
    }

    async function submitDealAddTag(ev, accountId, dealId) {
      ev.preventDefault();
      const raw = document.getElementById("dealNewTag").value.trim();
      if (!raw) return;
      const tags = raw.split(",").map(s => s.trim()).filter(Boolean);
      await updateAccountTag(accountId, tags, [], dealId);
    }

    async function openDealDetail(dealId) {
      const res = await api(`/api/v1/crm/deals/${encodeURIComponent(dealId)}`);
      state.crmDealDetail = res.detail;
      const d = res.detail.deal;
      const a = res.detail.account;
      const box = document.getElementById("crmDealDetail");
      box.classList.remove("hidden");
      box.innerHTML = `
        <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:10px;">
          <div>
            <strong style="font-size:16px;">${esc(d.title)}</strong>
            <span class="pill ${d.account_tier === 'A' ? 'ok' : ''}" style="margin-left:6px;">Tier ${esc(a.tier)}</span>
            <span class="pill">${esc(a.segment)} · ${esc(a.country)}</span>
            ${d.active_case_id ? `<span class="pill accent">Case: ${esc(d.active_case_id)} (${esc(d.active_case_state || 'active')})</span>` : ''}
          </div>
          <button onclick="document.getElementById('crmDealDetail').classList.add('hidden')">Stäng</button>
        </div>
        <div class="crm-detail-grid">
          <div>
            <h3>Målorganisation &amp; AI-kontext</h3>
            <div style="font-size:12px;display:grid;gap:4px;">
              <div><strong>Storlekssignal:</strong> ${esc(a.size_signal || '-')}</div>
              <div><strong>Nuläge:</strong> ${esc(a.current_solution || '-')}</div>
              <div><strong>Varför nu:</strong> ${esc(a.why_now || '-')}</div>
              <div><strong>Beslutsfattare (roll):</strong> ${esc(a.decision_maker_role || '-')}</div>
              <div><strong>Webb:</strong> ${a.website ? `<a href="${esc(a.website)}" target="_blank" style="color:var(--accent);">${esc(a.website)}</a>` : '-'}</div>
            </div>
            <h3 style="margin-top:12px;">Taggar</h3>
            <div class="tag-bar" style="margin-bottom:6px;">
              ${(a.tags || []).map(t => `<span class="tag-chip" title="Klicka för att ta bort" onclick="updateAccountTag('${esc(a.id)}',[],['${esc(t)}'],'${esc(d.id)}')">#${esc(t)} ×</span>`).join("") || '<span style="font-size:11px;color:var(--muted);">Inga taggar</span>'}
            </div>
            <form onsubmit="submitDealAddTag(event,'${esc(a.id)}','${esc(d.id)}')" class="row-form" style="margin-top:0;">
              <input id="dealNewTag" type="text" placeholder="Lägg till tagg(ar), kommaseparerat..." required>
              <button type="submit">+ Tagg</button>
            </form>
            ${d.summary_md ? `
              <h3 style="margin-top:12px;">Manus / Deal-kontext</h3>
              <pre style="white-space:pre-wrap;font-family:var(--font);font-size:12px;background:var(--panel);border:1px solid var(--border);border-radius:4px;padding:10px;margin:0;max-height:240px;overflow-y:auto;">${esc(d.summary_md)}</pre>
            ` : ''}
            <h3 style="margin-top:12px;">Personer i affären (${(res.detail.deal_contacts || []).length})</h3>
            ${(res.detail.deal_contacts || []).map(dc => {
              const c = dc.contact;
              const ext = (c.account_id && c.account_id !== a.id && dc.contact_account_name)
                ? ` <span class="pill warn" style="font-size:10px;">från ${esc(dc.contact_account_name)}</span>` : '';
              return `
                <div style="font-size:12px;padding:5px 0;border-bottom:1px solid var(--border);display:flex;justify-content:space-between;align-items:center;gap:6px;">
                  <div>
                    ${dc.is_primary ? '<span style="color:var(--ok);">★</span> ' : ''}<strong>${esc(c.name)}</strong>
                    <span class="pill accent" style="font-size:10px;padding:0 5px;">${esc(dc.deal_role)}</span>${ext}
                    <div style="color:var(--muted);font-size:11px;">
                      ${esc(c.role || '')}${c.email ? ` · <a href="mailto:${esc(c.email)}" style="color:var(--accent);">${esc(c.email)}</a>` : ''}${c.phone ? ` · <a href="tel:${esc(c.phone)}" style="color:var(--accent);">${esc(c.phone)}</a>` : ''}
                    </div>
                  </div>
                  <button style="padding:2px 6px;font-size:11px;" title="Ta bort koppling från deal" onclick="unlinkDealContact('${esc(d.id)}','${esc(c.id)}')">×</button>
                </div>
              `;
            }).join("") || '<div style="font-size:12px;color:var(--muted);">Inga personer kopplade till dealen ännu.</div>'}

            ${(() => {
              const linkedIds = new Set((res.detail.deal_contacts || []).map(x => x.contact_id));
              const others = (res.detail.contacts || []).filter(c => !linkedIds.has(c.id));
              if (!others.length) return '';
              return `<div style="margin-top:8px;font-size:11px;color:var(--muted);">Övriga på organisationen:</div>` +
                others.map(c => `
                  <div style="font-size:12px;padding:3px 0;display:flex;justify-content:space-between;align-items:center;gap:6px;">
                    <span>${esc(c.name)} (${esc(c.role || '-')}) ${esc(c.email)}</span>
                    <button style="padding:2px 6px;font-size:11px;" onclick="linkExistingDealContact('${esc(d.id)}','${esc(c.id)}','stakeholder',false)">+ Koppla</button>
                  </div>
                `).join("");
            })()}

            <form onsubmit="submitNewDealContact(event,'${esc(d.id)}')" class="row-form" style="margin-top:8px;">
              <input id="dcName" type="text" placeholder="Ny kontakt: namn..." style="min-width:120px;" required>
              <input id="dcRole" type="text" placeholder="Titel (t.ex. VD)" style="min-width:100px;">
              <input id="dcEmail" type="email" placeholder="E-post" style="min-width:130px;">
              <input id="dcPhone" type="text" placeholder="Telefon" style="min-width:100px;">
              <select id="dcDealRole" style="width:auto;">
                <option value="decision_maker">decision_maker</option>
                <option value="champion">champion</option>
                <option value="stakeholder" selected>stakeholder</option>
                <option value="technical">technical</option>
                <option value="billing">billing</option>
                <option value="connector">connector</option>
                <option value="referral">referral</option>
              </select>
              <button type="submit">+ Skapa &amp; koppla</button>
            </form>

            <div class="row-form" style="margin-top:6px;">
              <input id="dcSearchInput" type="search" placeholder="Sök befintlig person (t.ex. referral / extern connector)..." oninput="searchContactsForDeal('${esc(d.id)}')">
              <select id="dcLinkRole" style="width:auto;">
                <option value="referral">referral</option>
                <option value="connector">connector</option>
                <option value="champion">champion</option>
                <option value="decision_maker">decision_maker</option>
                <option value="stakeholder">stakeholder</option>
              </select>
            </div>
            <div id="dcSearchResults" style="font-size:12px;margin-top:4px;"></div>
            <h3 style="margin-top:12px;">Artefakter (${d.artifacts.length})</h3>
            ${d.artifacts.map(ar => `
              <div style="font-size:12px;padding:4px 0;border-bottom:1px solid var(--border);">
                <span class="pill ok" style="font-size:10px;">${esc(ar.kind)}</span> <strong>${esc(ar.title)}</strong>
                <div style="color:var(--muted);font-size:11px;">${esc(ar.path)}</div>
              </div>
            `).join("") || '<div style="font-size:12px;color:var(--muted);">Inga artefakter bifogade ännu.</div>'}
            <form onsubmit="submitDealArtifact(event,'${esc(d.id)}')" class="row-form">
              <input id="artKind" type="text" placeholder="Typ (gift_pdf, research_brief...)" style="min-width:110px;" required>
              <input id="artTitle" type="text" placeholder="Titel" required>
              <input id="artPath" type="text" placeholder="Sökväg eller URL" required>
              <button type="submit">+ Artefakt</button>
            </form>
          </div>
          <div>
            <h3>Flytta steg / Dispatch till Hermes</h3>
            <div class="row-form" style="margin-top:0;margin-bottom:12px;">
              <select id="detailStageSel" style="width:auto;flex:1;">
                ${res.detail.stages.map(st => `<option value="${esc(st.id)}" ${st.id === d.stage_id ? 'selected' : ''}>${st.position}. ${esc(st.name)} [${esc(st.stage_kind)}]</option>`).join("")}
              </select>
              <button class="primary" onclick="moveDeal('${esc(d.id)}', document.getElementById('detailStageSel').value, true)">Flytta &amp; Dispatcha Case</button>
              <button onclick="moveDeal('${esc(d.id)}', document.getElementById('detailStageSel').value, false)">Bara flytta</button>
            </div>
            <h3>Tidslinje (${res.detail.interactions.length})</h3>
            <form onsubmit="submitDealNote(event,'${esc(d.id)}')" class="row-form" style="margin-top:0;margin-bottom:10px;">
              <select id="noteKind" style="width:auto;">
                <option value="note">Notis</option>
                <option value="research">Research</option>
                <option value="email_draft">Mejlutkast</option>
                <option value="email_sent">Mejl skickat</option>
                <option value="email_reply">Svar mottaget</option>
                <option value="call">Samtal</option>
                <option value="meeting">Möte</option>
              </select>
              <input id="noteSummary" type="text" placeholder="Logga händelse..." required>
              <button type="submit">Logga</button>
            </form>
            <div style="max-height:220px;overflow-y:auto;font-size:12px;">
              ${res.detail.interactions.map(it => `
                <div style="padding:4px 0;border-bottom:1px solid var(--border);">
                  <span style="color:var(--muted);">${esc(it.created_at.slice(0,16).replace('T',' '))}</span>
                  <span class="pill" style="font-size:10px;padding:1px 5px;">${esc(it.kind)}</span>
                  ${esc(it.summary)}
                </div>
              `).join("")}
            </div>
          </div>
        </div>
      `;
    }

    async function submitDealArtifact(ev, dealId) {
      ev.preventDefault();
      await api(`/api/v1/crm/deals/${encodeURIComponent(dealId)}/attach`, {
        method: "POST",
        body: JSON.stringify({
          kind: document.getElementById("artKind").value.trim(),
          title: document.getElementById("artTitle").value.trim(),
          path: document.getElementById("artPath").value.trim()
        })
      });
      await openDealDetail(dealId);
      await refreshAll();
    }

    async function submitDealNote(ev, dealId) {
      ev.preventDefault();
      await api("/api/v1/crm/interactions", {
        method: "POST",
        body: JSON.stringify({
          deal_id: dealId,
          kind: document.getElementById("noteKind").value,
          summary: document.getElementById("noteSummary").value.trim()
        })
      });
      await openDealDetail(dealId);
    }

    async function linkExistingDealContact(dealId, contactId, dealRole, isPrimary) {
      await api(`/api/v1/crm/deals/${encodeURIComponent(dealId)}/contacts`, {
        method: "POST",
        body: JSON.stringify({ contact_id: contactId, deal_role: dealRole, is_primary: !!isPrimary })
      });
      await openDealDetail(dealId);
      await refreshAll();
    }

    async function unlinkDealContact(dealId, contactId) {
      await api(`/api/v1/crm/deals/${encodeURIComponent(dealId)}/contacts/${encodeURIComponent(contactId)}/unlink`, {
        method: "POST",
        body: JSON.stringify({})
      });
      await openDealDetail(dealId);
      await refreshAll();
    }

    async function submitNewDealContact(ev, dealId) {
      ev.preventDefault();
      await api(`/api/v1/crm/deals/${encodeURIComponent(dealId)}/contacts`, {
        method: "POST",
        body: JSON.stringify({
          name: document.getElementById("dcName").value.trim(),
          role: document.getElementById("dcRole").value.trim(),
          email: document.getElementById("dcEmail").value.trim(),
          phone: document.getElementById("dcPhone").value.trim(),
          deal_role: document.getElementById("dcDealRole").value,
          is_primary: false
        })
      });
      await openDealDetail(dealId);
      await refreshAll();
    }

    async function searchContactsForDeal(dealId) {
      const q = (document.getElementById("dcSearchInput")?.value || "").trim();
      const box = document.getElementById("dcSearchResults");
      if (q.length < 2) { box.innerHTML = ""; return; }
      const res = await api(`/api/v1/crm/contacts?q=${encodeURIComponent(q)}&limit=8`);
      const role = document.getElementById("dcLinkRole")?.value || "referral";
      box.innerHTML = (res.contacts || []).map(c => `
        <div style="display:flex;justify-content:space-between;align-items:center;padding:3px 0;border-bottom:1px solid var(--border);">
          <span><strong>${esc(c.name)}</strong> (${esc(c.role || c.org_id)}) ${esc(c.email)}</span>
          <button style="padding:2px 6px;font-size:11px;" onclick="linkExistingDealContact('${esc(dealId)}','${esc(c.id)}','${esc(role)}',false)">+ Koppla som ${esc(role)}</button>
        </div>
      `).join("") || '<span style="color:var(--muted);">Ingen träff</span>';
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

    // ---- E14 Ledger & Finance UI ----
    function fmtMoney(minor, cur = "SEK") {
      const n = Number(minor || 0) / 100;
      return n.toLocaleString("sv-SE", { minimumFractionDigits: 2, maximumFractionDigits: 2 }) + " " + cur;
    }

    function toggleFinModal(which) {
      document.getElementById("finModalNewBook").classList.toggle("hidden", which !== "newBook");
      if (which === "newBook") {
        const sel = document.getElementById("finNewBookOrg");
        sel.innerHTML = state.orgs.map(o => `<option value="${esc(o.id)}">${esc(o.name)} (${esc(o.id)})</option>`).join("");
      }
    }

    function switchFinSub(sub) {
      state.finSub = sub;
      [["overview","Overview"],["vouchers","Vouchers"],["bank","Bank"],["consulting","Consulting"],["budget","Budget"]].forEach(([k, suf]) => {
        document.getElementById("finSub" + suf).classList.toggle("active", k === sub);
        document.getElementById("finView" + suf).classList.toggle("hidden", k !== sub);
      });
      renderFinPanels();
    }

    function renderFinChrome() {
      const sel = document.getElementById("finBookSelect");
      if (!state.finBooks.length) {
        sel.innerHTML = `<option value="">Inga b&ouml;cker &auml;n</option>`;
        document.getElementById("finBookMeta").textContent = "Skapa f&ouml;rsta boken";
        return;
      }
      sel.innerHTML = state.finBooks.map(b =>
        `<option value="${esc(b.id)}" ${b.id === state.finBookId ? "selected" : ""}>${esc(b.name)} [${esc(b.chart_standard)} &middot; ${esc(b.currency)}] (${b.voucher_count} ver, ${b.unmatched_tx_count} omatchade)</option>`
      ).join("");
      const cur = state.finBooks.find(b => b.id === state.finBookId);
      if (cur) {
        document.getElementById("finBookMeta").textContent = `${cur.org_id} · ${cur.entity_type}${cur.org_number ? " · " + cur.org_number : ""}`;
      }
    }

    async function selectFinBook(bookId) {
      state.finBookId = bookId;
      renderFinChrome();
      const book = state.finBooks.find(b => b.id === bookId);
      if (book && book.entity_type === "household") state.finSub = "budget";
      else if (book && book.entity_type === "consulting") state.finSub = "consulting";
      else state.finSub = "overview";
      await loadFinBook(bookId);
      switchFinSub(state.finSub);
    }

    async function loadFinBook(bookId) {
      if (!bookId) return;
      const incDrafts = document.getElementById("finIncludeDrafts")?.checked ? "true" : "false";
      const enc = encodeURIComponent(bookId);
      const [accRes, vchRes, txRes, repRes, budRes, timeRes, invRes, conRes] = await Promise.all([
        api(`/api/v1/finance/books/${enc}/accounts`).catch(() => ({ accounts: [] })),
        api(`/api/v1/finance/books/${enc}/vouchers?limit=200`).catch(() => ({ vouchers: [] })),
        api(`/api/v1/finance/books/${enc}/bank-transactions?limit=300`).catch(() => ({ transactions: [] })),
        api(`/api/v1/finance/books/${enc}/report?include_drafts=${incDrafts}`).catch(() => ({ report: null })),
        api(`/api/v1/finance/books/${enc}/household-budget`).catch(() => ({ report: null })),
        api(`/api/v1/finance/books/${enc}/time-entries`).catch(() => ({ entries: [] })),
        api(`/api/v1/finance/books/${enc}/invoices`).catch(() => ({ invoices: [] })),
        api(`/api/v1/finance/books/${enc}/consulting-summary`).catch(() => ({ summary: null }))
      ]);
      state.finAccounts = accRes.accounts || [];
      state.finVouchers = vchRes.vouchers || [];
      state.finBankTxs = txRes.transactions || [];
      state.finReport = repRes.report || null;
      state.finBudget = budRes.report || null;
      state.finTime = timeRes.entries || [];
      state.finInvoices = invRes.invoices || [];
      state.finConsulting = conRes.summary || null;
      renderFinChrome();
      renderFinPanels();
    }

    function renderFinPanels() {
      const book = state.finBooks.find(b => b.id === state.finBookId);
      const cur = book ? book.currency : "SEK";

      // 1. Overview & Reports
      const ov = document.getElementById("finViewOverview");
      const r = state.finReport;
      if (!r) {
        ov.innerHTML = `<p style="color:var(--muted);">Inga bokf&ouml;rda poster eller r&auml;kenskaps&aring;r i vald bok &auml;n.</p>`;
      } else {
        const vat = r.vat;
        ov.innerHTML = `
          <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:8px;margin-bottom:12px;">
            <div class="card"><div style="font-size:11px;color:var(--muted);">Tillg&aring;ngar</div><strong>${esc(fmtMoney(r.total_assets_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">Skulder</div><strong>${esc(fmtMoney(r.total_liabilities_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">Eget kapital</div><strong>${esc(fmtMoney(r.total_equity_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">Int&auml;kter (${esc(r.fiscal_year_label)})</div><strong style="color:var(--ok);">${esc(fmtMoney(r.total_revenue_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">Kostnader</div><strong>${esc(fmtMoney(r.total_expenses_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">Resultat</div><strong style="color:${r.net_result_minor >= 0 ? 'var(--ok)' : 'var(--urgent)'};">${esc(fmtMoney(r.net_result_minor, cur))}</strong></div>
          </div>
          ${book && book.chart_standard === "bas2026" ? `
          <div class="card" style="margin-bottom:12px;">
            <strong>Momsrapport SKV 4700 (${esc(vat.from_date)} &rarr; ${esc(vat.to_date)})</strong>
            <div style="display:flex;gap:14px;flex-wrap:wrap;font-size:13px;margin-top:6px;">
              <span>Ruta 05 F&ouml;rs&auml;ljning: <b>${esc(fmtMoney(vat.box05_sales_se_minor, cur))}</b></span>
              <span>Ruta 10 Utg 25%: <b>${esc(fmtMoney(vat.box10_vat_out_25_minor, cur))}</b></span>
              <span>Ruta 48 Ing moms: <b>${esc(fmtMoney(vat.box48_vat_in_minor, cur))}</b></span>
              <span>Ruta 49 Att betala: <b>${esc(fmtMoney(vat.box49_vat_to_pay_minor, cur))}</b></span>
            </div>
          </div>` : ""}
          <table style="width:100%;border-collapse:collapse;font-size:13px;">
            <thead><tr style="text-align:left;border-bottom:1px solid var(--border);">
              <th>Konto</th><th>Namn</th><th>Klass</th><th style="text-align:right;">IB</th><th style="text-align:right;">Period netto</th><th style="text-align:right;">UB</th>
            </tr></thead>
            <tbody>
              ${r.rows.map(row => `<tr style="border-bottom:1px solid var(--border);">
                <td><code>${esc(row.code)}</code></td>
                <td>${esc(row.name)}</td>
                <td><span class="pill">${esc(row.account_class)}</span></td>
                <td style="text-align:right;">${esc(fmtMoney(row.opening_minor, cur))}</td>
                <td style="text-align:right;">${esc(fmtMoney(row.period_net_minor, cur))}</td>
                <td style="text-align:right;"><strong>${esc(fmtMoney(row.closing_minor, cur))}</strong></td>
              </tr>`).join("")}
            </tbody>
          </table>`;
      }

      // 2. Vouchers
      const vv = document.getElementById("finViewVouchers");
      const accOpts = state.finAccounts.map(a => `<option value="${esc(a.code)}">${esc(a.code)} ${esc(a.name)}</option>`).join("");
      vv.innerHTML = `
        <form onsubmit="submitQuickVoucher(event)" class="card" style="margin-bottom:12px;display:grid;grid-template-columns:repeat(auto-fit,minmax(145px,1fr));gap:8px;align-items:end;">
          <input id="fvDate" type="date" value="${new Date().toISOString().slice(0,10)}" required>
          <input id="fvDesc" placeholder="Beskrivning (t.ex. SEB bankavgift)" required>
          <select id="fvDebAcc">${accOpts}</select>
          <select id="fvCredAcc">${accOpts}</select>
          <input id="fvAmount" type="number" step="0.01" placeholder="Belopp (${esc(cur)})" required>
          <button type="submit" class="primary">+ Skapa utkast</button>
        </form>
        ${state.finVouchers.length === 0 ? `<p style="color:var(--muted);">Inga verifikat i denna bok &auml;n.</p>` :
          state.finVouchers.map(v => `
            <div class="card" style="margin-bottom:8px;border-left:3px solid ${v.status === 'posted' ? 'var(--ok)' : 'var(--accent)'};">
              <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;">
                <div>
                  <span class="pill ${v.status === 'posted' ? 'ok' : 'accent'}">${v.status === 'posted' ? esc(v.series + String(v.voucher_number)) : 'UTKAST'}</span>
                  <strong>${esc(v.voucher_date)}</strong> &mdash; ${esc(v.description)}
                  ${v.counterparty ? `<span style="color:var(--muted);">(${esc(v.counterparty)})</span>` : ""}
                </div>
                <div style="display:flex;gap:6px;align-items:center;">
                  <strong>${esc(fmtMoney(v.total_debit_minor, cur))}</strong>
                  ${v.status === 'draft'
                    ? `<button class="primary" onclick="postFinVoucher('${esc(v.id)}')">Godk&auml;nn &amp; Bokf&ouml;r</button>
                       <button onclick="deleteDraftFinVoucher('${esc(v.id)}')">Ta bort</button>`
                    : `<button onclick="reverseFinVoucher('${esc(v.id)}')">R&auml;ttelseverifikat</button>`}
                </div>
              </div>
              <div style="font-size:12px;margin-top:6px;color:var(--muted);">
                ${v.lines.map(l => `<div><code>${esc(l.account_code)}</code> ${esc(l.account_name)} &mdash; D: ${esc(fmtMoney(l.debit_minor, l.currency))} / K: ${esc(fmtMoney(l.credit_minor, l.currency))}</div>`).join("")}
              </div>
            </div>`).join("")}`;

      // 3. Bank reconciliation
      const bv = document.getElementById("finViewBank");
      bv.innerHTML = state.finBankTxs.length === 0
        ? `<p style="color:var(--muted);">Inga importerade banktransaktioner i denna bok &auml;n.</p>`
        : `<table style="width:100%;border-collapse:collapse;font-size:13px;">
            <thead><tr style="text-align:left;border-bottom:1px solid var(--border);">
              <th>Datum</th><th>Text</th><th style="text-align:right;">Belopp</th><th>Status</th><th>Motkonto &amp; &Aring;tg&auml;rd</th>
            </tr></thead>
            <tbody>
              ${state.finBankTxs.map(t => `<tr style="border-bottom:1px solid var(--border);">
                <td>${esc(t.tx_date)}</td>
                <td>${esc(t.description)} <span style="color:var(--muted);font-size:11px;">${esc(t.source_file)}</span></td>
                <td style="text-align:right;color:${t.amount_minor >= 0 ? 'var(--ok)' : 'inherit'};"><strong>${esc(fmtMoney(t.amount_minor, t.currency))}</strong></td>
                <td><span class="pill ${t.status === 'reconciled' ? 'ok' : t.status === 'draft_matched' ? 'accent' : ''}">${esc(t.status)}</span></td>
                <td>${t.status === 'unmatched' ? `
                  <select id="contra_${esc(t.id)}" style="max-width:210px;">
                    ${state.finAccounts.map(a => `<option value="${esc(a.code)}" ${a.code === t.suggested_account_code ? 'selected' : ''}>${esc(a.code)} ${esc(a.name)}</option>`).join("")}
                  </select>
                  <button onclick="reconcileTx('${esc(t.id)}', false)">Utkast</button>
                  <button class="primary" onclick="reconcileTx('${esc(t.id)}', true)">Bokf&ouml;r</button>` : `<code>${esc(t.voucher_id || '')}</code>`}
                </td>
              </tr>`).join("")}
            </tbody>
          </table>`;

      // 4. Consulting Time & Cool Company
      const cv = document.getElementById("finViewConsulting");
      const cs = state.finConsulting;
      cv.innerHTML = `
        ${cs ? `<div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:8px;margin-bottom:12px;">
          <div class="card"><div style="font-size:11px;color:var(--muted);">Ofakturerat</div><strong>${cs.total_unbilled_hours.toFixed(1)} h (${esc(fmtMoney(cs.total_unbilled_minor, cur))})</strong></div>
          <div class="card"><div style="font-size:11px;color:var(--muted);">Fakturerat exkl. moms</div><strong>${esc(fmtMoney(cs.total_invoiced_net_minor, cur))}</strong></div>
          <div class="card"><div style="font-size:11px;color:var(--muted);">Betalt</div><strong style="color:var(--ok);">${esc(fmtMoney(cs.total_paid_net_minor, cur))}</strong></div>
          <div class="card"><div style="font-size:11px;color:var(--muted);">Utest&aring;ende</div><strong>${esc(fmtMoney(cs.total_outstanding_net_minor, cur))}</strong></div>
          <div class="card"><div style="font-size:11px;color:var(--muted);">Nettol&ouml;n utbetald</div><strong>${esc(fmtMoney(cs.total_net_payout_minor, cur))}</strong></div>
        </div>` : ""}
        <form onsubmit="submitFinTime(event)" class="card" style="margin-bottom:12px;display:grid;grid-template-columns:repeat(auto-fit,minmax(140px,1fr));gap:8px;">
          <input id="ftDate" type="date" value="${new Date().toISOString().slice(0,10)}" required>
          <select id="ftOrg">${state.orgs.map(o => `<option value="${esc(o.id)}">${esc(o.name)}</option>`).join("")}</select>
          <input id="ftHours" type="number" step="0.25" placeholder="Timmar (t.ex. 3.5)" required>
          <input id="ftRate" type="number" value="850" placeholder="kr/h" required>
          <input id="ftDesc" placeholder="Beskrivning av utf&ouml;rt arbete" required>
          <button type="submit" class="primary">+ Logga tid</button>
        </form>
        <h3>Fakturor (Cool Company &amp; leverant&ouml;rer)</h3>
        ${state.finInvoices.length === 0 ? `<p style="color:var(--muted);">Inga fakturor &auml;n.</p>` :
          `<table style="width:100%;border-collapse:collapse;font-size:13px;margin-bottom:14px;">
            <thead><tr style="text-align:left;border-bottom:1px solid var(--border);">
              <th>Datum</th><th>Nr / Kanal</th><th>Motpart</th><th>Period / Timmar</th><th style="text-align:right;">Exkl. moms</th><th style="text-align:right;">Nettol&ouml;n</th><th>Status</th>
            </tr></thead>
            <tbody>${state.finInvoices.map(i => `<tr style="border-bottom:1px solid var(--border);">
              <td>${esc(i.issue_date)}</td>
              <td><code>${esc(i.invoice_number || i.id)}</code> <span class="pill">${esc(i.channel)}</span></td>
              <td>${esc(i.counterparty_name)}</td>
              <td>${esc(i.period_start)}${i.period_end ? " &rarr; " + esc(i.period_end) : ""}${i.hours_billed ? " (" + i.hours_billed + " h)" : ""}</td>
              <td style="text-align:right;"><strong>${esc(fmtMoney(i.net_minor, i.currency))}</strong></td>
              <td style="text-align:right;">${i.net_payout_minor ? esc(fmtMoney(i.net_payout_minor, i.currency)) : "&mdash;"}</td>
              <td>
                <span class="pill ${i.status === 'paid' ? 'ok' : 'accent'}">${esc(i.status)}</span>
                ${i.status !== 'paid' ? `<button onclick="markInvoicePaid('${esc(i.id)}')">Markera betald</button>` : ""}
              </td>
            </tr>`).join("")}</tbody>
          </table>`}
        <h3>Loggade timmar</h3>
        ${state.finTime.length === 0 ? `<p style="color:var(--muted);">Inga tidsrader loggade &auml;n.</p>` :
          `<table style="width:100%;border-collapse:collapse;font-size:13px;">
            <thead><tr style="text-align:left;border-bottom:1px solid var(--border);">
              <th>Datum</th><th>Kund/Org</th><th>Beskrivning</th><th style="text-align:right;">Timmar</th><th style="text-align:right;">Belopp</th><th>Status</th>
            </tr></thead>
            <tbody>${state.finTime.map(t => `<tr style="border-bottom:1px solid var(--border);">
              <td>${esc(t.work_date)}</td>
              <td><code>${esc(t.org_id)}</code></td>
              <td>${esc(t.description)}</td>
              <td style="text-align:right;">${t.hours.toFixed(2)} h</td>
              <td style="text-align:right;">${esc(fmtMoney(t.amount_minor, cur))}</td>
              <td><span class="pill ${t.status === 'invoiced' ? 'ok' : ''}">${esc(t.status)}</span></td>
            </tr>`).join("")}</tbody>
          </table>`}`;

      // 5. Household Rolling 25->24 Budget
      const hb = document.getElementById("finViewBudget");
      const b = state.finBudget;
      if (!b || !b.periods || b.periods.length === 0) {
        hb.innerHTML = `<p style="color:var(--muted);">Inga kvittorader i denna bok &auml;n. V&auml;lj Familjens bok f&ouml;r att se 25&rarr;24-budget och matkategorier.</p>`;
      } else {
        hb.innerHTML = `
          <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:8px;margin-bottom:12px;">
            <div class="card"><div style="font-size:11px;color:var(--muted);">M&aring;lbudget (dag ${b.budget_cycle_day}&rarr;${b.budget_cycle_day-1})</div><strong>${esc(fmtMoney(b.monthly_budget_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">Ackumulerat mat/courses</div><strong>${esc(fmtMoney(b.cumulative_grocery_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">&Ouml;vriga kvitton</div><strong>${esc(fmtMoney(b.cumulative_non_grocery_minor, cur))}</strong></div>
            <div class="card"><div style="font-size:11px;color:var(--muted);">Totalt alla kvitton</div><strong>${esc(fmtMoney(b.cumulative_total_minor, cur))}</strong></div>
          </div>
          ${b.periods.map(p => {
            const pct = Math.min(100, Math.round((p.grocery_total_minor / Math.max(1, p.budget_target_minor)) * 100));
            return `<div class="card" style="margin-bottom:10px;">
              <div style="display:flex;justify-content:space-between;flex-wrap:wrap;gap:8px;">
                <strong>Period ${esc(p.budget_period)}</strong>
                <span>Courses: <b>${esc(fmtMoney(p.grocery_total_minor, cur))}</b> / ${esc(fmtMoney(p.budget_target_minor, cur))} (${pct}%) &middot; Kvar: <b style="color:${p.remaining_minor >= 0 ? 'var(--ok)' : 'var(--urgent)'};">${esc(fmtMoney(p.remaining_minor, cur))}</b> &middot; ${p.receipt_count} kvitton (${p.item_count} rader)</span>
              </div>
              <div style="height:8px;background:var(--border);border-radius:4px;overflow:hidden;margin:8px 0;">
                <div style="height:100%;width:${pct}%;background:${p.remaining_minor >= 0 ? 'var(--ok)' : 'var(--urgent)'};"></div>
              </div>
              <div style="display:flex;gap:12px;flex-wrap:wrap;font-size:12px;color:var(--muted);">
                ${p.by_category.slice(0, 8).map(([c, amt]) => `<span>${esc(c)}: <b>${esc(fmtMoney(amt, cur))}</b></span>`).join("")}
              </div>
              <div style="display:flex;gap:12px;flex-wrap:wrap;font-size:11px;color:var(--muted);margin-top:4px;">
                Butiker: ${p.by_store.slice(0, 6).map(([s, amt]) => `${esc(s)} (${esc(fmtMoney(amt, cur))})`).join(" · ")}
              </div>
            </div>`;
          }).join("")}`;
      }
    }

    async function submitNewFinBook(ev) {
      ev.preventDefault();
      const res = await api("/api/v1/finance/books", {
        method: "POST",
        body: JSON.stringify({
          name: document.getElementById("finNewBookName").value.trim(),
          org_id: document.getElementById("finNewBookOrg").value,
          entity_type: document.getElementById("finNewBookType").value,
          chart_standard: document.getElementById("finNewBookChart").value,
          org_number: document.getElementById("finNewBookOrgNr").value.trim(),
          currency: document.getElementById("finNewBookCur").value.trim() || "SEK",
          initial_fiscal_year: new Date().getFullYear()
        })
      });
      toggleFinModal(null);
      await refreshAll();
      if (res.book) await selectFinBook(res.book.id);
    }

    async function submitQuickVoucher(ev) {
      ev.preventDefault();
      const amt = Math.round(parseFloat(document.getElementById("fvAmount").value) * 100);
      await api(`/api/v1/finance/books/${encodeURIComponent(state.finBookId)}/vouchers`, {
        method: "POST",
        body: JSON.stringify({
          book_id: state.finBookId,
          voucher_date: document.getElementById("fvDate").value,
          description: document.getElementById("fvDesc").value.trim(),
          lines: [
            { account_code: document.getElementById("fvDebAcc").value, debit_minor: amt, credit_minor: 0 },
            { account_code: document.getElementById("fvCredAcc").value, debit_minor: 0, credit_minor: amt }
          ]
        })
      });
      await loadFinBook(state.finBookId);
    }

    async function postFinVoucher(id) {
      await api(`/api/v1/finance/vouchers/${encodeURIComponent(id)}/post`, { method: "POST", body: "{}" });
      await loadFinBook(state.finBookId);
    }

    async function deleteDraftFinVoucher(id) {
      await api(`/api/v1/finance/vouchers/${encodeURIComponent(id)}`, { method: "DELETE" });
      await loadFinBook(state.finBookId);
    }

    async function reverseFinVoucher(id) {
      const reason = prompt("Orsak till r\u00e4ttelseverifikat (valfritt):") || "";
      await api(`/api/v1/finance/vouchers/${encodeURIComponent(id)}/reverse`, {
        method: "POST",
        body: JSON.stringify({ reason })
      });
      await loadFinBook(state.finBookId);
    }

    async function reconcileTx(txId, autoPost) {
      const contra = document.getElementById("contra_" + txId)?.value;
      await api(`/api/v1/finance/bank-transactions/${encodeURIComponent(txId)}/reconcile`, {
        method: "POST",
        body: JSON.stringify({ contra_account_code: contra, auto_post: autoPost })
      });
      await loadFinBook(state.finBookId);
    }

    async function submitFinTime(ev) {
      ev.preventDefault();
      await api(`/api/v1/finance/books/${encodeURIComponent(state.finBookId)}/time-entries`, {
        method: "POST",
        body: JSON.stringify({
          book_id: state.finBookId,
          org_id: document.getElementById("ftOrg").value,
          work_date: document.getElementById("ftDate").value,
          hours: parseFloat(document.getElementById("ftHours").value),
          hourly_rate_minor: Math.round(parseFloat(document.getElementById("ftRate").value) * 100),
          description: document.getElementById("ftDesc").value.trim()
        })
      });
      document.getElementById("ftDesc").value = "";
      await loadFinBook(state.finBookId);
    }

    async function markInvoicePaid(id) {
      const today = new Date().toISOString().slice(0, 10);
      await api(`/api/v1/finance/invoices/${encodeURIComponent(id)}/status`, {
        method: "POST",
        body: JSON.stringify({ status: "paid", paid_date: today })
      });
      await loadFinBook(state.finBookId);
    }

    function downloadSie4e() {
      if (!state.finBookId) return;
      const inc = document.getElementById("finIncludeDrafts")?.checked ? "true" : "false";
      window.location.href = `/api/v1/finance/books/${encodeURIComponent(state.finBookId)}/sie4e?include_drafts=${inc}`;
    }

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

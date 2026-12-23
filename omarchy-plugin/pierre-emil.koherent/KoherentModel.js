.pragma library

var SAFE_ID_RE = /^[A-Za-z0-9_.:-]+$/

function isValidId(value) {
  var s = String(value || "")
  return s.length > 0 && s.length <= 160 && SAFE_ID_RE.test(s)
}

function neutralizeMarkup(value, maxLen) {
  var limit = maxLen || 140
  var s = String(value || "")
    .replace(/[\x00-\x1F\x7F]/g, " ")
    .replace(/[<>&]/g, "")
    .replace(/\s+/g, " ")
    .trim()
  if (s.length > limit) {
    return s.slice(0, limit - 1) + "…"
  }
  return s
}

// Full message for copyable views. Rendered only as PlainText, so & < > and newlines
// stay intact; control and bidi-override characters are dropped (pastejacking).
function cleanMessage(value, maxLen) {
  var limit = maxLen || 8000
  var s = String(value || "")
    .replace(/\r\n?/g, "\n")
    .replace(/[\x00-\x08\x0B-\x1F\x7F-\x9F\u200B-\u200F\u2028-\u202E\u2060-\u2069\uFEFF]/g, "")
    .trim()
  return s.length > limit ? s.slice(0, limit - 1) + "…" : s
}

// Fenced shell blocks. A block that was cut off has no closing fence and is skipped.
function extractCommands(value) {
  var s = cleanMessage(value, 20000)
  var re = /^[ \t]*```[ \t]*([A-Za-z]*)[ \t]*\n([\s\S]*?)\n[ \t]*```[ \t]*$/gm
  var out = []
  var m
  while ((m = re.exec(s)) !== null && out.length < 5) {
    if (/^(bash|sh|shell|zsh)$/i.test(m[1]) && m[2].trim()) out.push(m[2].trim())
  }
  return out
}

function shortDate(raw) {
  var s = String(raw || "").trim()
  if (!s) return ""
  if (s.length >= 16 && s.charAt(10) === "T") {
    return s.slice(5, 10) + " " + s.slice(11, 16)
  }
  if (s.length >= 10) return s.slice(0, 10)
  return neutralizeMarkup(s, 16)
}

// Structured ask from a kanban_block reason: "Subject: …\nNeed: …\nWhy: …\nHow to reply: …".
// Options are the quoted answers in "How to reply" (e.g. "A", "B", "Evola: volym").
function parseAsk(raw) {
  var s = String(raw || "")
  function field(name) {
    var re = new RegExp("(?:^|\\n)\\s*" + name + ":\\s*([\\s\\S]*?)(?=\\n\\s*(?:Subject|Need|Why|How to reply):|$)", "i")
    var m = s.match(re)
    return m ? m[1].trim() : ""
  }
  var subject = field("Subject")
  var need = field("Need")
  var how = field("How to reply")
  var options = []
  var quoted = /["\u201C\u201D]([^"\u201C\u201D\n]{1,40})["\u201C\u201D]/g
  var m
  while ((m = quoted.exec(how)) !== null && options.length < 6) {
    var o = m[1].trim()
    if (o && options.indexOf(o) < 0 && !/^approved?$/i.test(o)) options.push(o)
  }
  return {
    subject: subject,
    need: need,
    how: how,
    options: options,
    needsInput: need !== "" || how !== ""
  }
}

function parseCaseRow(c) {
  if (!c || typeof c !== "object" || !isValidId(c.id)) return null
  var ask = parseAsk(c.gate_prompt || "")
  return {
    id: String(c.id),
    title: neutralizeMarkup(c.title, 96),
    priority: neutralizeMarkup(c.priority || "medium", 16),
    assignee: neutralizeMarkup(c.assignee_id || "pierre-emil", 24),
    agentState: neutralizeMarkup(c.agent_state || "idle", 24),
    status: neutralizeMarkup(c.status || "active", 16),
    isNow: c.is_now === true,
    dueAt: shortDate(c.due_at || c.planned_start || ""),
    hermesId: c.hermes_task_id && isValidId(c.hermes_task_id) ? String(c.hermes_task_id) : "",
    prompt: neutralizeMarkup(ask.need || c.gate_prompt || c.status_detail || "", 600),
    askSubject: neutralizeMarkup(ask.subject, 160),
    askHow: neutralizeMarkup(ask.how, 300),
    askOptions: ask.options.map(function(o) { return neutralizeMarkup(o, 40) }),
    needsInput: ask.needsInput,
    fullPrompt: cleanMessage(c.gate_prompt || c.status_detail || "", 8000),
    commands: extractCommands(c.gate_prompt || c.status_detail || "")
  }
}

function parseSummary(rawText) {
  var text = String(rawText || "").trim()
  if (!text || text.length > 524288) return null
  var data = null
  try {
    data = JSON.parse(text)
  } catch (e) {
    return null
  }
  if (!data || typeof data !== "object") return null

  var nowCase = data.now_case && typeof data.now_case === "object" ? parseCaseRow(data.now_case) : null

  var rawTasks = Array.isArray(data.now_case_tasks) ? data.now_case_tasks : []
  var tasks = []
  for (var i = 0; i < Math.min(rawTasks.length, 15); i++) {
    var t = rawTasks[i]
    if (!t || typeof t !== "object" || !isValidId(t.id)) continue
    tasks.push({
      id: String(t.id),
      title: neutralizeMarkup(t.title, 110),
      done: t.done === true
    })
  }

  var rawToday = Array.isArray(data.today_scheduled_cases) ? data.today_scheduled_cases : []
  var todayCases = []
  for (var td = 0; td < Math.min(rawToday.length, 12); td++) {
    var parsedToday = parseCaseRow(rawToday[td])
    if (parsedToday) todayCases.push(parsedToday)
  }

  var rawCases = Array.isArray(data.active_cases_preview) ? data.active_cases_preview : []
  var cases = []
  for (var ci = 0; ci < Math.min(rawCases.length, 40); ci++) {
    var parsedCase = parseCaseRow(rawCases[ci])
    if (parsedCase) cases.push(parsedCase)
  }

  var rawGates = Array.isArray(data.human_gates) ? data.human_gates : []
  var gates = []
  for (var g = 0; g < Math.min(rawGates.length, 10); g++) {
    var parsedGate = parseCaseRow(rawGates[g])
    if (parsedGate) gates.push(parsedGate)
  }

  var rawHermes = Array.isArray(data.hermes_cards) ? data.hermes_cards : []
  var hermesCards = []
  var hermesWaitingCount = 0
  var hermesRunningCount = 0
  for (var h = 0; h < Math.min(rawHermes.length, 25); h++) {
    var hc = rawHermes[h]
    if (!hc || typeof hc !== "object" || !isValidId(hc.id)) continue
    var hStatus = neutralizeMarkup(hc.status || "ready", 20)
    if (hStatus === "blocked" || hStatus === "review" || hStatus === "failed") hermesWaitingCount++
    if (hStatus === "running" || hStatus === "in_progress") hermesRunningCount++
    hermesCards.push({
      id: String(hc.id),
      title: neutralizeMarkup(hc.title, 96),
      status: hStatus,
      assignee: neutralizeMarkup(hc.assignee || "default", 24),
      blockKind: neutralizeMarkup(hc.block_kind || "", 32),
      comment: cleanMessage(hc.latest_comment, 8000),
      commands: extractCommands(hc.latest_comment),
      caseId: hc.koherent_case_id && isValidId(hc.koherent_case_id) ? String(hc.koherent_case_id) : "",
      needsReply: hStatus === "blocked" || hStatus === "review" || hStatus === "failed"
    })
  }

  var rawNotifs = Array.isArray(data.unread_notifications) ? data.unread_notifications : []
  var notifications = []
  var criticalNotifCount = 0
  for (var n = 0; n < Math.min(rawNotifs.length, 25); n++) {
    var nr = rawNotifs[n]
    if (!nr || typeof nr !== "object" || !isValidId(nr.id)) continue
    var urg = neutralizeMarkup(nr.urgency || "normal", 16)
    if (urg === "critical") criticalNotifCount++
    notifications.push({
      id: String(nr.id),
      sender: neutralizeMarkup(nr.sender_id || "hermes", 24),
      urgency: urg,
      title: neutralizeMarkup(nr.title, 96),
      body: cleanMessage(nr.body, 4000),
      commands: extractCommands(nr.body),
      glyph: neutralizeMarkup(nr.glyph || "", 4),
      sticky: nr.sticky === true,
      caseId: nr.case_id && isValidId(nr.case_id) ? String(nr.case_id) : "",
      actionKind: neutralizeMarkup(nr.action_kind || "", 24),
      deliveredDesktop: Boolean(nr.delivered_desktop_at),
      createdAt: String(nr.created_at || "")
    })
  }

  var rawRuns = Array.isArray(data.active_agent_runs) ? data.active_agent_runs : []
  var docHealth = data.doc_health && typeof data.doc_health === "object" ? data.doc_health : ({})
  var unreadCount = Math.min(999, Math.max(notifications.length, Number(data.unread_notifications_count) || 0))
  var agentRuns = Math.max(rawRuns.length, hermesRunningCount)

  return {
    nowId: nowCase ? nowCase.id : "",
    nowTitle: nowCase ? nowCase.title : "",
    nowPriority: nowCase ? nowCase.priority : "",
    tasks: tasks,
    todayCases: todayCases,
    cases: cases,
    gates: gates,
    gateCount: gates.length,
    hermesCards: hermesCards,
    hermesWaitingCount: hermesWaitingCount,
    notifications: notifications,
    unreadCount: unreadCount,
    criticalNotifCount: criticalNotifCount,
    attentionCount: gates.length + criticalNotifCount,
    agentRunCount: Math.min(999, Math.max(0, agentRuns)),
    openCount: Math.min(9999, Math.max(0, Number(data.open_cases_count) || 0)),
    freshDocs: Math.min(9999, Math.max(0, Number(docHealth.fresh) || 0)),
    staleDocs: Math.min(9999, Math.max(0, Number(docHealth.stale) || 0)) + Math.min(9999, Math.max(0, Number(docHealth.missing) || 0))
  }
}

function filterCases(cases, query) {
  if (!Array.isArray(cases)) return []
  var q = String(query || "").trim().toLowerCase()
  if (!q) return cases
  var out = []
  for (var i = 0; i < cases.length; i++) {
    var c = cases[i]
    if (c.title.toLowerCase().indexOf(q) !== -1
        || c.id.toLowerCase().indexOf(q) !== -1
        || c.assignee.toLowerCase().indexOf(q) !== -1
        || c.priority.toLowerCase().indexOf(q) !== -1) {
      out.push(c)
    }
  }
  return out
}

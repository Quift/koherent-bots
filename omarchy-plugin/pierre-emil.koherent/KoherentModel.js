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

function shortDate(raw) {
  var s = String(raw || "").trim()
  if (!s) return ""
  if (s.length >= 16 && s.charAt(10) === "T") {
    return s.slice(5, 10) + " " + s.slice(11, 16)
  }
  if (s.length >= 10) return s.slice(0, 10)
  return neutralizeMarkup(s, 16)
}

function parseCaseRow(c) {
  if (!c || typeof c !== "object" || !isValidId(c.id)) return null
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
    prompt: neutralizeMarkup(c.gate_prompt || c.status_detail || "", 160)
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
      comment: neutralizeMarkup(hc.latest_comment || "", 180),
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
      body: neutralizeMarkup(nr.body || "", 180),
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

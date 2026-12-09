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

function parseSummary(rawText) {
  var text = String(rawText || "").trim()
  if (!text || text.length > 262144) return null
  var data = null
  try {
    data = JSON.parse(text)
  } catch (e) {
    return null
  }
  if (!data || typeof data !== "object") return null

  var nowCase = data.now_case && typeof data.now_case === "object" ? data.now_case : null
  var rawTasks = Array.isArray(data.now_case_tasks) ? data.now_case_tasks : []
  var tasks = []
  for (var i = 0; i < Math.min(rawTasks.length, 10); i++) {
    var t = rawTasks[i]
    if (!t || typeof t !== "object" || !isValidId(t.id)) continue
    tasks.push({
      id: String(t.id),
      title: neutralizeMarkup(t.title, 110),
      done: t.done === true
    })
  }

  var rawGates = Array.isArray(data.human_gates) ? data.human_gates : []
  var gates = []
  for (var g = 0; g < Math.min(rawGates.length, 6); g++) {
    var gc = rawGates[g]
    if (!gc || typeof gc !== "object" || !isValidId(gc.id)) continue
    gates.push({
      id: String(gc.id),
      title: neutralizeMarkup(gc.title, 90),
      prompt: neutralizeMarkup(gc.gate_prompt || gc.status_detail || "", 140)
    })
  }

  var rawRuns = Array.isArray(data.active_agent_runs) ? data.active_agent_runs : []
  var docHealth = data.doc_health && typeof data.doc_health === "object" ? data.doc_health : ({})

  return {
    nowId: nowCase && isValidId(nowCase.id) ? String(nowCase.id) : "",
    nowTitle: nowCase ? neutralizeMarkup(nowCase.title, 80) : "",
    nowPriority: nowCase ? neutralizeMarkup(nowCase.priority, 16) : "",
    tasks: tasks,
    gates: gates,
    gateCount: gates.length,
    agentRunCount: Math.min(999, Math.max(0, Number(rawRuns.length) || 0)),
    openCount: Math.min(9999, Math.max(0, Number(data.open_cases_count) || 0)),
    freshDocs: Math.min(9999, Math.max(0, Number(docHealth.fresh) || 0)),
    staleDocs: Math.min(9999, Math.max(0, Number(docHealth.stale) || 0)) + Math.min(9999, Math.max(0, Number(docHealth.missing) || 0))
  }
}

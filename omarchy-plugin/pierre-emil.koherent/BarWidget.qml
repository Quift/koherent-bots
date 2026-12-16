import Quickshell
import Quickshell.Io
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "KoherentModel.js" as KoherentModel

BarWidget {
  id: root
  moduleName: "pierre-emil.koherent"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  readonly property string homeDir: Quickshell.env("HOME") || "/home/pierre-emil"
  readonly property string omarchyPath: Quickshell.env("OMARCHY_PATH") || "/home/pierre-emil/.local/share/omarchy"
  property string actorId: {
    var envActor = KoherentModel.neutralizeMarkup(Quickshell.env("KOHERENT_ACTOR"), 32)
    if (envActor && KoherentModel.isValidId(envActor)) return envActor
    var envUser = KoherentModel.neutralizeMarkup(Quickshell.env("USER"), 32)
    if (envUser === "solveig") return "solveig"
    return "pierre-emil"
  }
  readonly property string koherentBin: homeDir + "/.local/bin/koherent"
  readonly property string koherentAppBin: homeDir + "/.local/bin/koherent-app"
  readonly property string stateFilePath: homeDir + "/.local/share/koherent/bar-" + actorId + ".json"

  property string nowId: ""
  property string nowTitle: ""
  property string nowPriority: ""
  property int gateCount: 0
  property int unreadCount: 0
  property int criticalNotifCount: 0
  property int attentionCount: 0
  property int hermesWaitingCount: 0
  property int agentRunCount: 0
  property int openCount: 0
  property int freshDocs: 0
  property int staleDocs: 0

  property var tasksList: []
  property var todayCasesList: []
  property var casesList: []
  property var gatesList: []
  property var hermesCardsList: []
  property var notificationsList: []

  property var notifiedGates: ({})
  property var deliveredNotifKeys: ({})
  property bool initialLoadComplete: false

  readonly property bool opened: panelLoader.item ? panelLoader.item.opened === true : false
  readonly property real openPanelIndicatorWidth: button.labelWidth
  readonly property real openPanelIndicatorHeight: Math.max(Style.space(10), Math.round(Style.bar.iconSlot * 0.55))
  readonly property bool popoutSwitchClosing: panelLoader.item ? panelLoader.item.popoutSwitchClosing === true : false

  function open() {
    if (panelLoader.item) panelLoader.item.open()
  }

  function close() {
    if (panelLoader.item) panelLoader.item.close()
  }

  function togglePanel() {
    if (panelLoader.item) panelLoader.item.toggle()
  }

  function closeForPopoutSwitch() {
    if (panelLoader.item) panelLoader.item.closeForPopoutSwitch()
  }

  function t(key) { return strings.t(key) }
  function tn(key, n) { return strings.tn(key, n) }

  function injectPanel() {
    var target = panelLoader.item
    if (!target) return
    if ("bar" in target) target.bar = root.bar
    if ("settings" in target) target.settings = root.settings
    if ("anchorItem" in target) target.anchorItem = button
    if ("hostWidget" in target) target.hostWidget = root
  }

  onBarChanged: injectPanel()
  onSettingsChanged: injectPanel()

  Commons.Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  FileView {
    id: summaryFile
    path: root.stateFilePath
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: root.applySummary(text())
  }

  Timer {
    interval: 45000
    running: true
    repeat: true
    onTriggered: root.syncHermesQuiet()
  }

  function applySummary(rawContent) {
    var parsed = KoherentModel.parseSummary(rawContent)
    if (!parsed) return

    root.nowId = parsed.nowId
    root.nowTitle = parsed.nowTitle
    root.nowPriority = parsed.nowPriority
    root.tasksList = parsed.tasks
    root.todayCasesList = parsed.todayCases
    root.casesList = parsed.cases
    root.gatesList = parsed.gates
    root.gateCount = parsed.gateCount
    root.hermesCardsList = parsed.hermesCards
    root.hermesWaitingCount = parsed.hermesWaitingCount
    root.notificationsList = parsed.notifications
    root.unreadCount = parsed.unreadCount
    root.criticalNotifCount = parsed.criticalNotifCount
    root.attentionCount = parsed.attentionCount
    root.agentRunCount = parsed.agentRunCount
    root.openCount = parsed.openCount
    root.freshDocs = parsed.freshDocs
    root.staleDocs = parsed.staleDocs

    // Deliver any newly queued multi-device agent notifications (`koherent_notify`) to Omarchy desktop
    var nextDelivered = ({})
    for (var n = 0; n < parsed.notifications.length; n++) {
      var notif = parsed.notifications[n]
      var dKey = notif.id + ":" + notif.createdAt
      nextDelivered[dKey] = true
      if (!notif.deliveredDesktop && !root.deliveredNotifKeys[dKey]) {
        root.deliverDesktopNotification(notif)
      }
    }
    root.deliveredNotifKeys = nextDelivered

    var seenGates = ({})
    for (var i = 0; i < parsed.gates.length; i++) {
      var gate = parsed.gates[i]
      seenGates[gate.id] = true
      // Hermes-mirrored gates are announced by Hermes Desktop; don't double-notify.
      if (root.initialLoadComplete && !root.notifiedGates[gate.id] && !gate.hermesId && parsed.notifications.length === 0) {
        root.sendGateNotification(gate)
      }
    }
    root.notifiedGates = seenGates
    root.initialLoadComplete = true
  }

  function deliverDesktopNotification(notif) {
    var notifyBin = root.omarchyPath + "/bin/omarchy-notification-send"
    var urg = (notif.urgency === "low" || notif.urgency === "critical") ? notif.urgency : "normal"
    var args = [notifyBin, "--app-name", "Tasks", "-u", urg]
    if (notif.glyph) {
      args.push("-g", notif.glyph)
    }
    if (notif.sticky) {
      args.push("--sticky")
    }
    args.push(KoherentModel.neutralizeMarkup(notif.title, 96))
    if (notif.body) {
      args.push(KoherentModel.neutralizeMarkup(notif.body, 180))
    }
    if (notif.actionKind === "approve_gate" && notif.caseId && KoherentModel.isValidId(notif.caseId)) {
      args.push(
        "--action",
        strings.t("panel.approve"),
        root.koherentBin,
        "--actor",
        root.actorId,
        "hermes",
        "reply",
        notif.caseId,
        "--message",
        "Approved"
      )
    }
    args.push(
      "--action",
      strings.t("notify.openTasks"),
      "omarchy-shell",
      "shell",
      "summon",
      "pierre-emil.koherent",
      "{}"
    )
    Quickshell.execDetached(args)
    if (KoherentModel.isValidId(notif.id)) {
      Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "notifications", "ack-desktop", notif.id])
    }
  }

  function sendGateNotification(gate) {
    var notifyBin = root.omarchyPath + "/bin/omarchy-notification-send"
    var body = gate.title + (gate.prompt ? " — " + gate.prompt : "")
    Quickshell.execDetached([
      notifyBin,
      "--app-name",
      "Tasks",
      "-u",
      "critical",
      "--sticky",
      strings.t("notify.gateTitle"),
      KoherentModel.neutralizeMarkup(body, 140),
      "--action",
      strings.t("notify.openTasks"),
      "omarchy-shell",
      "shell",
      "summon",
      "pierre-emil.koherent",
      "{}"
    ])
  }

  function quickAddCase(rawTitle, sendToHermes) {
    var cleanTitle = KoherentModel.neutralizeMarkup(rawTitle, 140)
    if (!cleanTitle) return
    var assignee = sendToHermes ? "hermes" : root.actorId
    Quickshell.execDetached([
      root.koherentBin,
      "--actor",
      root.actorId,
      "add",
      cleanTitle,
      "--priority",
      "high",
      "--assignee",
      assignee
    ])
    if (sendToHermes) {
      syncDelayTimer.restart()
    }
  }

  Timer {
    id: syncDelayTimer
    interval: 350
    repeat: false
    onTriggered: root.syncHermesQuiet()
  }

  function toggleTask(taskId) {
    if (!KoherentModel.isValidId(taskId)) return
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "task", "toggle", taskId])
  }

  function setFocusCase(caseId) {
    if (!KoherentModel.isValidId(caseId)) return
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "now", caseId])
  }

  function dispatchToHermes(caseId) {
    if (!KoherentModel.isValidId(caseId)) return
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "hermes", "dispatch", caseId])
  }

  function replyHermes(caseOrHermesId, rawMessage) {
    if (!KoherentModel.isValidId(caseOrHermesId)) return
    var msg = KoherentModel.neutralizeMarkup(rawMessage, 1000)
    if (!msg) return
    Quickshell.execDetached([
      root.koherentBin,
      "--actor",
      root.actorId,
      "hermes",
      "reply",
      caseOrHermesId,
      "--message",
      msg
    ])
  }

  function closeCase(caseId) {
    if (!KoherentModel.isValidId(caseId)) return
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "close", caseId, "--outcome", "Completed from Tasks panel"])
  }

  function approveGate(caseId) {
    if (!KoherentModel.isValidId(caseId)) return
    Quickshell.execDetached([
      root.koherentBin,
      "--actor",
      root.actorId,
      "hermes",
      "reply",
      caseId,
      "--message",
      "Approved from Omarchy Tasks panel"
    ])
  }

  function dismissNotification(idOrAll) {
    if (idOrAll !== "all" && !KoherentModel.isValidId(idOrAll)) return
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "notifications", "dismiss", idOrAll])
  }

  function syncHermesQuiet() {
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "hermes", "sync"])
  }

  function syncAll() {
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "hermes", "sync"])
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "ooda", "scan"])
  }

  function launchDesktopApp() {
    root.close()
    Quickshell.execDetached([root.koherentAppBin])
  }

  readonly property string barGlyph: {
    if (root.attentionCount > 0 || root.hermesWaitingCount > 0) return "\u{F0028}"
    if (root.agentRunCount > 0) return "\u{F06A9}"
    if (root.nowTitle !== "") return "\u{F012C}"
    return "\u{F0131}"
  }

  readonly property string barLabel: {
    var urgentTotal = root.gateCount + root.unreadCount
    var parts = [root.barGlyph, strings.t("bar.title")]
    if (root.attentionCount > 0) {
      parts.push("!" + Commons.I18n.formatNumber(root.attentionCount))
    } else if (urgentTotal > 0) {
      parts.push(Commons.I18n.formatNumber(urgentTotal))
    } else if (root.agentRunCount > 0) {
      parts.push("•" + Commons.I18n.formatNumber(root.agentRunCount))
    }
    return parts.join("  ")
  }

  readonly property string safeTooltip: {
    if (root.attentionCount > 0) {
      return KoherentModel.neutralizeMarkup(
        strings.tn("bar.tooltipGates", root.attentionCount).arg(Commons.I18n.formatNumber(root.attentionCount)),
        140
      )
    }
    if (root.nowTitle !== "") {
      return KoherentModel.neutralizeMarkup(
        strings.t("bar.tooltipNow").arg(root.nowTitle),
        140
      )
    }
    return KoherentModel.neutralizeMarkup(strings.t("bar.tooltipIdle"), 140)
  }

  Loader {
    id: panelLoader
    active: true
    source: Qt.resolvedUrl("Panel.qml")
    visible: false
    onLoaded: {
      root.injectPanel()
      Qt.callLater(root.injectPanel)
    }
  }

  ShellIpc {
    target: "pierre-emil.koherent"

    function refresh(): void { root.syncAll() }
    function open(): void { root.open() }
    function close(): void { root.close() }
    function show(): void { root.open() }
    function hide(): void { root.close() }
    function toggle(): void { root.togglePanel() }
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    active: root.attentionCount > 0
    text: root.barLabel
    tooltipText: root.opened ? "" : root.safeTooltip
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.RightButton) {
        root.syncAll()
      } else if (mouseButton === Qt.MiddleButton) {
        root.launchDesktopApp()
      } else {
        root.togglePanel()
      }
    }
  }
}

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
  readonly property string stateFilePath: homeDir + "/.local/share/koherent/bar-" + actorId + ".json"

  property string nowId: ""
  property string nowTitle: ""
  property string nowPriority: ""
  property int gateCount: 0
  property int agentRunCount: 0
  property int openCount: 0
  property int freshDocs: 0
  property int staleDocs: 0
  property var tasksList: []
  property var gatesList: []
  property var notifiedGates: ({})
  property bool initialLoadComplete: false
  property bool popupOpen: false

  function close() { popupOpen = false }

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

  function applySummary(rawContent) {
    var parsed = KoherentModel.parseSummary(rawContent)
    if (!parsed) return

    root.nowId = parsed.nowId
    root.nowTitle = parsed.nowTitle
    root.nowPriority = parsed.nowPriority
    root.tasksList = parsed.tasks
    root.gatesList = parsed.gates
    root.gateCount = parsed.gateCount
    root.agentRunCount = parsed.agentRunCount
    root.openCount = parsed.openCount
    root.freshDocs = parsed.freshDocs
    root.staleDocs = parsed.staleDocs

    var seen = ({})
    for (var i = 0; i < parsed.gates.length; i++) {
      var gate = parsed.gates[i]
      seen[gate.id] = true
      if (root.initialLoadComplete && !root.notifiedGates[gate.id]) {
        root.sendGateNotification(gate)
      }
    }
    root.notifiedGates = seen
    root.initialLoadComplete = true
  }

  function sendGateNotification(gate) {
    var notifyBin = root.omarchyPath + "/bin/omarchy-notification-send"
    var body = gate.title + (gate.prompt ? " — " + gate.prompt : "")
    Quickshell.execDetached([notifyBin, strings.t("notify.gateTitle"), KoherentModel.neutralizeMarkup(body, 140)])
  }

  function toggleTask(taskId) {
    if (!KoherentModel.isValidId(taskId)) return
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "task", "toggle", taskId])
  }

  function approveGate(caseId) {
    if (!KoherentModel.isValidId(caseId)) return
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "resolve-gate", caseId, "--decision", "Approved from Omarchy Bar"])
  }

  function runOodaScan() {
    Quickshell.execDetached([root.koherentBin, "--actor", root.actorId, "ooda", "scan"])
  }

  readonly property string barGlyph: {
    if (root.gateCount > 0) return "\u{F0028}"
    if (root.nowTitle !== "") return "\u{F012C}"
    return "\u{F0131}"
  }

  readonly property string clippedNowTitle: {
    var clean = KoherentModel.neutralizeMarkup(root.nowTitle, 34)
    return clean
  }

  readonly property string barLabel: {
    var parts = [root.barGlyph]
    if (root.clippedNowTitle !== "") {
      parts.push(root.clippedNowTitle)
    } else if (root.openCount > 0) {
      parts.push(Commons.I18n.formatNumber(root.openCount))
    }
    if (root.gateCount > 0) {
      parts.push("!" + Commons.I18n.formatNumber(root.gateCount))
    }
    return parts.join("  ")
  }

  readonly property string safeTooltip: {
    if (root.gateCount > 0) {
      return KoherentModel.neutralizeMarkup(
        strings.tn("bar.tooltipGates", root.gateCount).arg(Commons.I18n.formatNumber(root.gateCount)),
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

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    active: root.gateCount > 0
    text: root.barLabel
    tooltipText: root.popupOpen ? "" : root.safeTooltip
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.RightButton) {
        root.runOodaScan()
      } else {
        root.popupOpen = !root.popupOpen
      }
    }
  }

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(340))
    contentHeight: popup.fittedContentHeight(column.implicitHeight)

    Column {
      id: column
      width: parent.width
      spacing: Style.space(10)

      Row {
        width: parent.width
        spacing: Style.space(8)

        Text {
          textFormat: Text.PlainText
          text: strings.t("popup.header")
          color: Commons.Color.popups.text
          font.family: Style.font.family
          font.pixelSize: Style.font.subtitle
          font.bold: true
        }

        Text {
          textFormat: Text.PlainText
          text: "·  @" + KoherentModel.neutralizeMarkup(root.actorId, 24)
          color: Qt.darker(Commons.Color.popups.text, 1.45)
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
          anchors.verticalCenter: parent.verticalCenter
        }
      }

      Column {
        width: parent.width
        spacing: Style.space(4)

        Text {
          textFormat: Text.PlainText
          text: strings.t("popup.nowHeading")
          color: Qt.darker(Commons.Color.popups.text, 1.5)
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
          font.bold: true
        }

        Text {
          width: parent.width
          textFormat: Text.PlainText
          text: root.nowTitle !== "" ? KoherentModel.neutralizeMarkup(root.nowTitle, 90) : strings.t("popup.noFocus")
          color: Commons.Color.popups.text
          font.family: Style.font.family
          font.pixelSize: Style.font.body
          font.bold: root.nowTitle !== ""
          wrapMode: Text.WordWrap
        }

        Repeater {
          model: root.tasksList

          Rectangle {
            required property var modelData
            width: column.width
            height: taskText.implicitHeight + Style.space(8)
            radius: Math.min(4, Style.cornerRadius)
            color: taskMouse.containsMouse ? Qt.rgba(1, 1, 1, 0.08) : "transparent"

            Text {
              id: taskText
              anchors.left: parent.left
              anchors.right: parent.right
              anchors.margins: Style.space(4)
              anchors.verticalCenter: parent.verticalCenter
              textFormat: Text.PlainText
              text: (parent.modelData.done ? "[x]  " : "[ ]  ") + parent.modelData.title
              color: parent.modelData.done ? Qt.darker(Commons.Color.popups.text, 1.5) : Commons.Color.popups.text
              font.family: Style.font.family
              font.pixelSize: Style.font.caption
              elide: Text.ElideRight
            }

            MouseArea {
              id: taskMouse
              anchors.fill: parent
              hoverEnabled: true
              cursorShape: Qt.PointingHandCursor
              onClicked: root.toggleTask(parent.modelData.id)
            }
          }
        }
      }

      Column {
        width: parent.width
        spacing: Style.space(6)
        visible: root.gateCount > 0

        Text {
          textFormat: Text.PlainText
          text: strings.t("popup.gatesHeading")
          color: Commons.Color.urgent
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
          font.bold: true
        }

        Repeater {
          model: root.gatesList

          Rectangle {
            required property var modelData
            width: column.width
            height: gateCol.implicitHeight + Style.space(12)
            radius: Math.min(4, Style.cornerRadius)
            color: Qt.rgba(1, 0.25, 0.25, 0.12)

            Column {
              id: gateCol
              anchors.left: parent.left
              anchors.right: parent.right
              anchors.top: parent.top
              anchors.margins: Style.space(6)
              spacing: Style.space(4)

              Text {
                width: parent.width
                textFormat: Text.PlainText
                text: modelData.title
                color: Commons.Color.popups.text
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
                font.bold: true
                elide: Text.ElideRight
              }

              Text {
                width: parent.width
                textFormat: Text.PlainText
                visible: modelData.prompt !== ""
                text: modelData.prompt
                color: Qt.darker(Commons.Color.popups.text, 1.2)
                font.family: Style.font.family
                font.pixelSize: Style.font.caption
                wrapMode: Text.WordWrap
              }

              Rectangle {
                width: approveLabel.implicitWidth + Style.space(14)
                height: approveLabel.implicitHeight + Style.space(6)
                radius: Math.min(4, Style.cornerRadius)
                color: approveArea.containsMouse ? Commons.Color.accent : Qt.darker(Commons.Color.accent, 1.15)

                Text {
                  id: approveLabel
                  anchors.centerIn: parent
                  textFormat: Text.PlainText
                  text: strings.t("popup.approve")
                  color: Commons.Color.background
                  font.family: Style.font.family
                  font.pixelSize: Style.font.caption
                  font.bold: true
                }

                MouseArea {
                  id: approveArea
                  anchors.fill: parent
                  hoverEnabled: true
                  cursorShape: Qt.PointingHandCursor
                  onClicked: root.approveGate(modelData.id)
                }
              }
            }
          }
        }
      }

      Row {
        width: parent.width
        spacing: Style.space(10)

        Text {
          textFormat: Text.PlainText
          text: strings.tn("popup.openCases", root.openCount).arg(Commons.I18n.formatNumber(root.openCount))
          color: Qt.darker(Commons.Color.popups.text, 1.35)
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
        }

        Text {
          textFormat: Text.PlainText
          visible: root.agentRunCount > 0
          text: "·  " + strings.tn("popup.agentRuns", root.agentRunCount).arg(Commons.I18n.formatNumber(root.agentRunCount))
          color: Commons.Color.accent
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
        }

        Text {
          textFormat: Text.PlainText
          text: "·  " + (
            root.staleDocs > 0
              ? strings.tn("popup.docsStale", root.staleDocs).arg(Commons.I18n.formatNumber(root.staleDocs))
              : strings.t("popup.docsFresh").arg(Commons.I18n.formatNumber(root.freshDocs))
          )
          color: root.staleDocs > 0 ? Commons.Color.urgent : Qt.darker(Commons.Color.popups.text, 1.35)
          font.family: Style.font.family
          font.pixelSize: Style.font.caption
        }
      }
    }
  }
}

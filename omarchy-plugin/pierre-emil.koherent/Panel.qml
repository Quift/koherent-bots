import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "KoherentModel.js" as KoherentModel

Panel {
  id: root
  moduleName: "pierre-emil.koherent"
  ipcTarget: "pierre-emil.koherent"
  manageIpc: false

  property var anchorItem: null
  property var hostWidget: null
  readonly property var barIdentity: hostWidget || root

  readonly property color contentForeground: Commons.Color.popups.text
  readonly property string contentFontFamily: bar ? bar.fontFamily : Style.font.family

  property string activeTab: "today"
  property string filterQuery: ""
  property int cursorIndex: 0
  property string replyTargetId: ""
  property string replyTargetTitle: ""
  // True while an inline gate answer field has focus (keeps j/k/1-4 out of the text).
  property bool gateFieldFocused: false

  readonly property var tabOrder: ["today", "cases", "hermes", "alerts"]

  readonly property var filteredCases: hostWidget
    ? KoherentModel.filterCases(hostWidget.casesList, root.filterQuery)
    : []

  readonly property var currentList: {
    if (!hostWidget) return []
    if (activeTab === "today") return hostWidget.tasksList
    if (activeTab === "cases") return root.filteredCases
    if (activeTab === "hermes") return hostWidget.hermesCardsList
    if (activeTab === "alerts") return hostWidget.notificationsList
    return []
  }

  function t(key) {
    return hostWidget ? hostWidget.t(key) : key
  }

  function switchPanel(direction) {
    if (root.bar && typeof root.bar.switchPanelFrom === "function")
      return root.bar.switchPanelFrom(root.barIdentity, direction)
    return false
  }

  function setTab(nextTab) {
    if (root.tabOrder.indexOf(nextTab) === -1) return
    root.activeTab = nextTab
    root.cursorIndex = 0
    if (nextTab === "hermes" && root.replyTargetId === "" && hostWidget) {
      for (var i = 0; i < hostWidget.hermesCardsList.length; i++) {
        var hc = hostWidget.hermesCardsList[i]
        if (hc.needsReply) {
          root.replyTargetId = hc.caseId || hc.id
          root.replyTargetTitle = hc.title
          break
        }
      }
    }
  }

  function stepTab(delta) {
    var idx = root.tabOrder.indexOf(root.activeTab)
    if (idx < 0) idx = 0
    var nextIdx = (idx + delta + root.tabOrder.length) % root.tabOrder.length
    root.setTab(root.tabOrder[nextIdx])
  }

  function moveCursor(dy) {
    var len = root.currentList.length
    if (len <= 0) {
      root.cursorIndex = 0
      return
    }
    var next = root.cursorIndex + dy
    if (next < 0) next = 0
    if (next >= len) next = len - 1
    root.cursorIndex = next
  }

  function focusKeyCatcher() {
    Qt.callLater(function() {
      if (panel.loadedContent) panel.loadedContent.forceActiveFocus()
    })
  }

  function activateCurrent() {
    if (!hostWidget || root.currentList.length === 0) return
    var idx = Math.max(0, Math.min(root.cursorIndex, root.currentList.length - 1))
    var item = root.currentList[idx]
    if (!item) return
    if (root.activeTab === "today") {
      hostWidget.toggleTask(item.id)
    } else if (root.activeTab === "cases") {
      hostWidget.setFocusCase(item.id)
      root.setTab("today")
    } else if (root.activeTab === "hermes") {
      root.startReply(item.caseId || item.id, item.title)
    } else if (root.activeTab === "alerts") {
      if (item.actionKind === "approve_gate" && item.caseId) {
        hostWidget.approveGate(item.caseId)
      }
      hostWidget.dismissNotification(item.id)
    }
  }

  function deleteCurrent() {
    if (!hostWidget || root.currentList.length === 0) return
    var idx = Math.max(0, Math.min(root.cursorIndex, root.currentList.length - 1))
    var item = root.currentList[idx]
    if (!item) return
    if (root.activeTab === "cases") {
      hostWidget.closeCase(item.id)
    } else if (root.activeTab === "alerts") {
      hostWidget.dismissNotification(item.id)
    }
  }

  function startReply(targetId, targetTitle) {
    root.replyTargetId = targetId
    root.replyTargetTitle = targetTitle
    Qt.callLater(function() {
      if (panel.loadedContent && panel.loadedContent.replyField) {
        panel.loadedContent.replyField.forceActiveFocus()
      }
    })
  }

  function priorityColor(prio) {
    if (prio === "critical") return Commons.Color.urgent
    if (prio === "high") return Commons.Color.warning
    if (prio === "medium") return Commons.Color.accent
    return Commons.Color.muted
  }

  function hermesStatusColor(st) {
    if (st === "blocked" || st === "failed") return Commons.Color.urgent
    if (st === "review") return Commons.Color.warning
    if (st === "running" || st === "in_progress") return Commons.Color.accent
    return Qt.darker(root.contentForeground, 1.3)
  }

  onOpenedChanged: {
    if (!opened) {
      root.filterQuery = ""
    } else if (hostWidget) {
      if (hostWidget.attentionCount > 0 && hostWidget.unreadCount > 0) {
        root.setTab("alerts")
      } else if (hostWidget.hermesWaitingCount > 0) {
        root.setTab("hermes")
      }
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: root.anchorItem
    owner: root.barIdentity
    bar: root.bar
    open: root.opened
    centerOnBar: false
    focusTarget: panel.loadedContent
    contentWidth: panel.fittedContentWidth(Style.space(470))
    contentHeight: panel.fittedContentHeight(panel.loadedContentHeight)

    content: PanelKeyCatcher {
      id: keyCatcher
      property alias quickAddField: quickAddField
      property alias filterField: filterField
      property alias replyField: replyField

      implicitHeight: Math.min(Style.space(560), mainColumn.implicitHeight)
      anchors.fill: parent
      blocked: quickAddField.activeFocus || filterField.activeFocus || replyField.activeFocus || root.gateFieldFocused

      onMoveRequested: function(dx, dy) {
        if (dx !== 0) root.stepTab(dx)
        if (dy !== 0) root.moveCursor(dy)
      }
      onActivateRequested: root.activateCurrent()
      onDeleteRequested: root.deleteCurrent()
      onCloseRequested: root.close()
      onTabRequested: function(direction) { root.switchPanel(direction) }
      onTextKey: function(keyText) {
        if (keyText === "1") root.setTab("today")
        else if (keyText === "2") root.setTab("cases")
        else if (keyText === "3") root.setTab("hermes")
        else if (keyText === "4") root.setTab("alerts")
        else if (keyText === "n" || keyText === "N") {
          quickAddField.forceActiveFocus()
        } else if (keyText === "/") {
          root.setTab("cases")
          Qt.callLater(function() { filterField.forceActiveFocus() })
        } else if ((keyText === "f" || keyText === "F") && root.activeTab === "cases" && root.filteredCases.length > 0) {
          var fc = root.filteredCases[Math.max(0, Math.min(root.cursorIndex, root.filteredCases.length - 1))]
          if (fc && hostWidget) {
            hostWidget.setFocusCase(fc.id)
            root.setTab("today")
          }
        } else if ((keyText === "a" || keyText === "A") && root.activeTab === "cases" && root.filteredCases.length > 0) {
          var ac = root.filteredCases[Math.max(0, Math.min(root.cursorIndex, root.filteredCases.length - 1))]
          if (ac && hostWidget) {
            hostWidget.dispatchToHermes(ac.id)
            root.setTab("hermes")
          }
        } else if ((keyText === "d" || keyText === "D") && root.activeTab === "cases" && root.filteredCases.length > 0) {
          var dc = root.filteredCases[Math.max(0, Math.min(root.cursorIndex, root.filteredCases.length - 1))]
          if (dc && hostWidget) hostWidget.closeCase(dc.id)
        } else if (keyText === "r" || keyText === "R") {
          if (root.activeTab === "hermes" && hostWidget && hostWidget.hermesCardsList.length > 0) {
            var rc = hostWidget.hermesCardsList[Math.max(0, Math.min(root.cursorIndex, hostWidget.hermesCardsList.length - 1))]
            if (rc) root.startReply(rc.caseId || rc.id, rc.title)
          } else if (hostWidget) {
            hostWidget.syncAll()
          }
        } else if ((keyText === "o" || keyText === "O") && hostWidget) {
          hostWidget.launchDesktopApp()
        }
      }

      Flickable {
        id: panelScroll
        anchors.fill: parent
        contentWidth: width
        contentHeight: mainColumn.implicitHeight
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        interactive: contentHeight > height

        Column {
          id: mainColumn
          width: panelScroll.width
          spacing: Style.space(10)

          // ---- 1. Header Row: Title + Live Status + Sync / App Buttons ----
          Item {
            width: parent.width
            height: Math.max(headerLeft.implicitHeight, headerActions.implicitHeight)

            Column {
              id: headerLeft
              anchors.left: parent.left
              anchors.right: headerActions.left
              anchors.rightMargin: Style.space(8)
              anchors.verticalCenter: parent.verticalCenter
              spacing: Style.space(2)

              Row {
                spacing: Style.space(8)

                Text {
                  textFormat: Text.PlainText
                  text: root.t("panel.title")
                  color: root.contentForeground
                  font.family: root.contentFontFamily
                  font.pixelSize: Style.font.subtitle
                  font.bold: true
                }

                Text {
                  textFormat: Text.PlainText
                  text: "@" + (hostWidget ? hostWidget.actorId : "pierre-emil")
                  color: Qt.darker(root.contentForeground, 1.5)
                  font.family: root.contentFontFamily
                  font.pixelSize: Style.font.caption
                  anchors.verticalCenter: parent.verticalCenter
                }
              }

              Row {
                spacing: Style.space(8)

                Text {
                  textFormat: Text.PlainText
                  text: root.t("panel.openCases").arg(Commons.I18n.formatNumber(hostWidget ? hostWidget.openCount : 0))
                  color: Qt.darker(root.contentForeground, 1.35)
                  font.family: root.contentFontFamily
                  font.pixelSize: Style.font.caption
                }

                Text {
                  textFormat: Text.PlainText
                  visible: hostWidget ? hostWidget.agentRunCount > 0 : false
                  text: "· " + root.t("panel.agentRuns").arg(Commons.I18n.formatNumber(hostWidget ? hostWidget.agentRunCount : 0))
                  color: Commons.Color.accent
                  font.family: root.contentFontFamily
                  font.pixelSize: Style.font.caption
                }

                Text {
                  textFormat: Text.PlainText
                  text: "· " + (
                    (hostWidget && hostWidget.staleDocs > 0)
                      ? root.t("panel.docsStale").arg(Commons.I18n.formatNumber(hostWidget.staleDocs))
                      : root.t("panel.docsFresh").arg(Commons.I18n.formatNumber(hostWidget ? hostWidget.freshDocs : 0))
                  )
                  color: (hostWidget && hostWidget.staleDocs > 0) ? Commons.Color.urgent : Qt.darker(root.contentForeground, 1.35)
                  font.family: root.contentFontFamily
                  font.pixelSize: Style.font.caption
                }
              }
            }

            Row {
              id: headerActions
              anchors.right: parent.right
              anchors.verticalCenter: parent.verticalCenter
              spacing: Style.space(6)

              Button {
                text: root.t("panel.sync")
                iconText: "\u{F0450}"
                bordered: true
                focusable: false
                foreground: root.contentForeground
                fontSize: Style.font.caption
                horizontalPadding: Style.space(8)
                verticalPadding: Style.space(4)
                onClicked: if (hostWidget) hostWidget.syncAll()
              }

              Button {
                text: root.t("panel.openApp")
                iconText: "\u{F0379}"
                bordered: true
                focusable: false
                foreground: root.contentForeground
                fontSize: Style.font.caption
                horizontalPadding: Style.space(8)
                verticalPadding: Style.space(4)
                onClicked: if (hostWidget) hostWidget.launchDesktopApp()
              }
            }
          }

          // ---- 2. Always-Ready Quick-Add Input (`n`) ----
          TextField {
            id: quickAddField
            width: parent.width
            placeholderText: root.t("panel.quickAddPlaceholder")
            foreground: root.contentForeground
            font.family: root.contentFontFamily
            font.pixelSize: Style.font.caption

            Keys.onPressed: function(event) {
              if (event.key === Qt.Key_Escape) {
                quickAddField.text = ""
                root.focusKeyCatcher()
                event.accepted = true
              } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                var toHermes = (event.modifiers & Qt.ControlModifier) !== 0
                if (hostWidget && quickAddField.text.trim() !== "") {
                  hostWidget.quickAddCase(quickAddField.text, toHermes)
                  quickAddField.text = ""
                  if (toHermes) root.setTab("hermes")
                  else root.setTab("cases")
                }
                root.focusKeyCatcher()
                event.accepted = true
              }
            }
          }

          // ---- 3. 4-View Tab Switcher (`1` Today · `2` Cases · `3` Hermes 1 · `4` Alerts) ----
          ButtonGroup {
            id: viewTabs
            width: parent.width
            focusable: false
            foreground: root.contentForeground
            accent: Commons.Color.accent
            fontFamily: root.contentFontFamily
            fontSize: Style.font.caption
            value: root.activeTab
            options: [
              {
                value: "today",
                label: root.t("panel.tabToday") + ((hostWidget && hostWidget.gateCount > 0) ? " !" + hostWidget.gateCount : "")
              },
              {
                value: "cases",
                label: root.t("panel.tabCases") + " (" + Commons.I18n.formatNumber(hostWidget ? hostWidget.openCount : 0) + ")"
              },
              {
                value: "hermes",
                label: root.t("panel.tabHermes") + ((hostWidget && hostWidget.hermesCardsList.length > 0) ? " (" + hostWidget.hermesCardsList.length + ")" : "")
              },
              {
                value: "alerts",
                label: root.t("panel.tabAlerts") + ((hostWidget && hostWidget.unreadCount > 0) ? " (" + hostWidget.unreadCount + ")" : "")
              }
            ]
            onChanged: function(val) {
              root.setTab(val)
              root.focusKeyCatcher()
            }
          }

          PanelSeparator { foreground: root.contentForeground }

          // ====================================================================
          // VIEW 1: TODAY (Active Focus + Checklist + Human Gates + Today Schedule)
          // ====================================================================
          Column {
            width: parent.width
            spacing: Style.space(10)
            visible: root.activeTab === "today"

            // Active Focus Section
            Column {
              width: parent.width
              spacing: Style.space(6)

              Item {
                width: parent.width
                height: Math.max(focusHeading.implicitHeight, completeNowBtn.implicitHeight)

                Text {
                  id: focusHeading
                  anchors.left: parent.left
                  anchors.verticalCenter: parent.verticalCenter
                  textFormat: Text.PlainText
                  text: root.t("panel.nowHeading")
                  color: Qt.darker(root.contentForeground, 1.45)
                  font.family: root.contentFontFamily
                  font.pixelSize: Style.font.caption
                  font.bold: true
                }

                Button {
                  id: completeNowBtn
                  visible: hostWidget ? hostWidget.nowId !== "" : false
                  anchors.right: parent.right
                  anchors.verticalCenter: parent.verticalCenter
                  text: root.t("panel.complete")
                  iconText: "\u{F012C}"
                  bordered: true
                  focusable: false
                  foreground: root.contentForeground
                  fontSize: Style.font.caption
                  horizontalPadding: Style.space(8)
                  verticalPadding: Style.space(3)
                  onClicked: if (hostWidget && hostWidget.nowId) hostWidget.closeCase(hostWidget.nowId)
                }
              }

              Text {
                width: parent.width
                textFormat: Text.PlainText
                text: (hostWidget && hostWidget.nowTitle !== "") ? hostWidget.nowTitle : root.t("panel.noFocus")
                color: (hostWidget && hostWidget.nowTitle !== "") ? root.contentForeground : Qt.darker(root.contentForeground, 1.4)
                font.family: root.contentFontFamily
                font.pixelSize: Style.font.body
                font.bold: hostWidget && hostWidget.nowTitle !== ""
                wrapMode: Text.WordWrap
              }

              Repeater {
                model: hostWidget ? hostWidget.tasksList : []

                Rectangle {
                  required property var modelData
                  required property int index
                  width: mainColumn.width
                  height: taskRowText.implicitHeight + Style.space(10)
                  radius: Style.cornerRadius
                  color: (taskRowMouse.containsMouse || (root.activeTab === "today" && root.cursorIndex === index))
                    ? Util.alpha(Commons.Color.accent, 0.14)
                    : "transparent"

                  Text {
                    id: taskRowText
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.margins: Style.space(6)
                    anchors.verticalCenter: parent.verticalCenter
                    textFormat: Text.PlainText
                    text: (parent.modelData.done ? "[x]  " : "[ ]  ") + parent.modelData.title
                    color: parent.modelData.done ? Qt.darker(root.contentForeground, 1.5) : root.contentForeground
                    font.family: root.contentFontFamily
                    font.pixelSize: Style.font.caption
                    elide: Text.ElideRight
                  }

                  MouseArea {
                    id: taskRowMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onEntered: root.cursorIndex = parent.index
                    onClicked: if (hostWidget) hostWidget.toggleTask(parent.modelData.id)
                  }
                }
              }
            }

            // Human Gates Section (Waiting on You)
            Column {
              width: parent.width
              spacing: Style.space(6)
              visible: hostWidget ? hostWidget.gateCount > 0 : false

              PanelSeparator { foreground: root.contentForeground }

              Text {
                textFormat: Text.PlainText
                text: root.t("panel.gatesHeading")
                color: Commons.Color.urgent
                font.family: root.contentFontFamily
                font.pixelSize: Style.font.caption
                font.bold: true
              }

              Repeater {
                model: hostWidget ? hostWidget.gatesList : []

                Rectangle {
                  required property var modelData
                  width: mainColumn.width
                  height: gateCardCol.implicitHeight + Style.space(14)
                  radius: Style.cornerRadius
                  color: Util.alpha(Commons.Color.urgent, 0.14)

                  Column {
                    id: gateCardCol
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.margins: Style.space(8)
                    spacing: Style.space(5)

                    Text {
                      width: parent.width
                      textFormat: Text.PlainText
                      text: modelData.title
                      color: root.contentForeground
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      font.bold: true
                      elide: Text.ElideRight
                    }

                    Text {
                      width: parent.width
                      textFormat: Text.PlainText
                      visible: modelData.askSubject !== ""
                      text: modelData.askSubject
                      color: root.contentForeground
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      wrapMode: Text.WordWrap
                    }

                    Text {
                      width: parent.width
                      textFormat: Text.PlainText
                      visible: modelData.prompt !== ""
                      text: modelData.prompt
                      color: Qt.darker(root.contentForeground, 1.15)
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      wrapMode: Text.WordWrap
                      maximumLineCount: 12
                      elide: Text.ElideRight
                    }

                    Text {
                      width: parent.width
                      textFormat: Text.PlainText
                      visible: modelData.askHow !== ""
                      text: "↪ " + modelData.askHow
                      color: Qt.darker(root.contentForeground, 1.35)
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      font.italic: true
                      wrapMode: Text.WordWrap
                      maximumLineCount: 4
                      elide: Text.ElideRight
                    }

                    // A question (needs_input): answer here. Option chips fill the field;
                    // Enter or Skicka sends. No Approve button: a generic "Approved" is not an answer.
                    Flow {
                      width: parent.width
                      spacing: Style.space(4)
                      visible: modelData.needsInput && modelData.askOptions.length > 0

                      Repeater {
                        model: modelData.askOptions

                        Button {
                          required property string modelData
                          text: modelData
                          bordered: true
                          focusable: false
                          foreground: root.contentForeground
                          fontSize: Style.font.caption
                          horizontalPadding: Style.space(8)
                          verticalPadding: Style.space(2)
                          onClicked: {
                            var cur = gateAnswer.text.trim()
                            gateAnswer.text = cur === "" ? modelData : cur + ", " + modelData
                            gateAnswer.forceActiveFocus()
                          }
                        }
                      }
                    }

                    TextField {
                      id: gateAnswer
                      width: parent.width
                      visible: modelData.needsInput
                      placeholderText: root.t("panel.gateAnswerPlaceholder")
                      foreground: root.contentForeground
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption

                      onActiveFocusChanged: root.gateFieldFocused = activeFocus

                      function send() {
                        if (hostWidget && gateAnswer.text.trim() !== "") {
                          hostWidget.replyHermes(modelData.id, gateAnswer.text)
                          gateAnswer.text = ""
                        }
                        root.focusKeyCatcher()
                      }

                      Keys.onPressed: function(event) {
                        if (event.key === Qt.Key_Escape) {
                          gateAnswer.text = ""
                          root.focusKeyCatcher()
                          event.accepted = true
                        } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                          gateAnswer.send()
                          event.accepted = true
                        }
                      }
                    }

                    Row {
                      spacing: Style.space(6)

                      Button {
                        visible: modelData.needsInput
                        text: root.t("panel.send")
                        selected: true
                        bordered: true
                        focusable: false
                        foreground: root.contentForeground
                        fontSize: Style.font.caption
                        horizontalPadding: Style.space(10)
                        verticalPadding: Style.space(3)
                        onClicked: gateAnswer.send()
                      }

                      Button {
                        visible: !modelData.needsInput
                        text: root.t("panel.approve")
                        selected: true
                        bordered: true
                        focusable: false
                        foreground: root.contentForeground
                        fontSize: Style.font.caption
                        horizontalPadding: Style.space(10)
                        verticalPadding: Style.space(3)
                        onClicked: if (hostWidget) hostWidget.approveGate(modelData.id)
                      }

                      Button {
                        visible: !modelData.needsInput
                        text: root.t("panel.reply")
                        bordered: true
                        focusable: false
                        foreground: root.contentForeground
                        fontSize: Style.font.caption
                        horizontalPadding: Style.space(10)
                        verticalPadding: Style.space(3)
                        onClicked: {
                          root.setTab("hermes")
                          root.startReply(modelData.id, modelData.title)
                        }
                      }
                    }
                  }
                }
              }
            }

            // Today's Scheduled Cases & Deadlines
            Column {
              width: parent.width
              spacing: Style.space(6)

              PanelSeparator { foreground: root.contentForeground }

              Text {
                textFormat: Text.PlainText
                text: root.t("panel.todayHeading")
                color: Qt.darker(root.contentForeground, 1.45)
                font.family: root.contentFontFamily
                font.pixelSize: Style.font.caption
                font.bold: true
              }

              Text {
                visible: !hostWidget || hostWidget.todayCasesList.length === 0
                textFormat: Text.PlainText
                text: root.t("panel.noToday")
                color: Qt.darker(root.contentForeground, 1.5)
                font.family: root.contentFontFamily
                font.pixelSize: Style.font.caption
              }

              Repeater {
                model: hostWidget ? hostWidget.todayCasesList : []

                Rectangle {
                  required property var modelData
                  width: mainColumn.width
                  height: Style.space(30)
                  radius: Style.cornerRadius
                  color: todayCaseMouse.containsMouse ? Util.alpha(Commons.Color.accent, 0.12) : "transparent"

                  Row {
                    anchors.left: parent.left
                    anchors.right: todayPinBtn.left
                    anchors.leftMargin: Style.space(6)
                    anchors.rightMargin: Style.space(6)
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Style.space(8)

                    Rectangle {
                      width: Style.space(6)
                      height: Style.space(6)
                      radius: Style.space(3)
                      color: root.priorityColor(modelData.priority)
                      anchors.verticalCenter: parent.verticalCenter
                    }

                    Text {
                      width: parent.width - Style.space(18)
                      textFormat: Text.PlainText
                      text: (modelData.dueAt ? "[" + modelData.dueAt + "] " : "") + modelData.title
                      color: root.contentForeground
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      elide: Text.ElideRight
                    }
                  }

                  MouseArea {
                    id: todayCaseMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: if (hostWidget) hostWidget.setFocusCase(modelData.id)
                  }

                  PanelActionButton {
                    id: todayPinBtn
                    anchors.right: parent.right
                    anchors.rightMargin: Style.space(4)
                    anchors.verticalCenter: parent.verticalCenter
                    iconText: "\u{F04FE}"
                    tooltipText: root.t("panel.focus")
                    foreground: root.contentForeground
                    onClicked: if (hostWidget) hostWidget.setFocusCase(modelData.id)
                  }
                }
              }
            }
          }

          // ====================================================================
          // VIEW 2: CASES (Live Filter + Focus / Hermes 1 Dispatch / Complete)
          // ====================================================================
          Column {
            width: parent.width
            spacing: Style.space(8)
            visible: root.activeTab === "cases"

            TextField {
              id: filterField
              width: parent.width
              placeholderText: root.t("panel.filterPlaceholder")
              foreground: root.contentForeground
              font.family: root.contentFontFamily
              font.pixelSize: Style.font.caption
              text: root.filterQuery
              onTextChanged: {
                root.filterQuery = text
                root.cursorIndex = 0
              }
              Keys.onPressed: function(event) {
                if (event.key === Qt.Key_Escape || event.key === Qt.Key_Down || event.key === Qt.Key_Return) {
                  root.focusKeyCatcher()
                  event.accepted = true
                }
              }
            }

            Text {
              visible: root.filteredCases.length === 0
              textFormat: Text.PlainText
              text: root.t("panel.noCases")
              color: Qt.darker(root.contentForeground, 1.45)
              font.family: root.contentFontFamily
              font.pixelSize: Style.font.caption
            }

            Repeater {
              model: root.filteredCases.slice(0, 22)

              Rectangle {
                required property var modelData
                required property int index
                width: mainColumn.width
                height: Style.space(34)
                radius: Style.cornerRadius
                color: (caseMouse.containsMouse || root.cursorIndex === index)
                  ? Util.alpha(Commons.Color.accent, 0.15)
                  : (modelData.isNow ? Util.alpha(Commons.Color.accent, 0.07) : "transparent")

                MouseArea {
                  id: caseMouse
                  anchors.fill: parent
                  hoverEnabled: true
                  cursorShape: Qt.PointingHandCursor
                  onEntered: root.cursorIndex = parent.index
                  onClicked: {
                    if (hostWidget) {
                      hostWidget.setFocusCase(parent.modelData.id)
                      root.setTab("today")
                    }
                  }
                }

                Rectangle {
                  id: prioBar
                  width: Style.space(3)
                  height: Style.space(20)
                  radius: 2
                  anchors.left: parent.left
                  anchors.leftMargin: Style.space(5)
                  anchors.verticalCenter: parent.verticalCenter
                  color: root.priorityColor(modelData.priority)
                }

                Column {
                  anchors.left: prioBar.right
                  anchors.leftMargin: Style.space(8)
                  anchors.right: rowActions.left
                  anchors.rightMargin: Style.space(6)
                  anchors.verticalCenter: parent.verticalCenter

                  Text {
                    width: parent.width
                    textFormat: Text.PlainText
                    text: (modelData.isNow ? "★ " : "") + modelData.title
                    color: root.contentForeground
                    font.family: root.contentFontFamily
                    font.pixelSize: Style.font.caption
                    font.bold: modelData.isNow
                    elide: Text.ElideRight
                  }

                  Text {
                    width: parent.width
                    textFormat: Text.PlainText
                    text: "@" + modelData.assignee
                          + (modelData.hermesId ? " · " + modelData.hermesId : "")
                          + (modelData.dueAt ? " · " + modelData.dueAt : "")
                    color: modelData.assignee === "hermes" ? Commons.Color.accent : Qt.darker(root.contentForeground, 1.45)
                    font.family: root.contentFontFamily
                    font.pixelSize: Math.max(10, Style.font.caption - 2)
                    elide: Text.ElideRight
                  }
                }

                Row {
                  id: rowActions
                  anchors.right: parent.right
                  anchors.rightMargin: Style.space(4)
                  anchors.verticalCenter: parent.verticalCenter
                  spacing: Style.space(2)

                  PanelActionButton {
                    iconText: "\u{F04FE}"
                    tooltipText: root.t("panel.focus") + " (f)"
                    foreground: root.contentForeground
                    onClicked: {
                      if (hostWidget) {
                        hostWidget.setFocusCase(modelData.id)
                        root.setTab("today")
                      }
                    }
                  }

                  PanelActionButton {
                    iconText: "\u{F06A9}"
                    tooltipText: root.t("panel.sendHermes") + " (a)"
                    foreground: Commons.Color.accent
                    hoverColor: Commons.Color.accent
                    onClicked: {
                      if (hostWidget) {
                        hostWidget.dispatchToHermes(modelData.id)
                        root.setTab("hermes")
                      }
                    }
                  }

                  PanelActionButton {
                    iconText: "\u{F012C}"
                    tooltipText: root.t("panel.complete") + " (d)"
                    foreground: root.contentForeground
                    onClicked: if (hostWidget) hostWidget.closeCase(modelData.id)
                  }
                }
              }
            }
          }

          // ====================================================================
          // VIEW 3: HERMES 1.0 KANBAN (Live Cards + Inline Human-Wait Reply)
          // ====================================================================
          Column {
            width: parent.width
            spacing: Style.space(8)
            visible: root.activeTab === "hermes"

            // Inline Reply Bar when replying to a blocked/review Hermes 1.0 card
            Column {
              width: parent.width
              spacing: Style.space(4)
              visible: root.replyTargetId !== ""

              Text {
                width: parent.width
                textFormat: Text.PlainText
                text: "↪ " + root.replyTargetTitle
                color: Commons.Color.accent
                font.family: root.contentFontFamily
                font.pixelSize: Style.font.caption
                font.bold: true
                elide: Text.ElideRight
              }

              TextField {
                id: replyField
                width: parent.width
                placeholderText: root.t("panel.replyPlaceholder")
                foreground: root.contentForeground
                font.family: root.contentFontFamily
                font.pixelSize: Style.font.caption

                Keys.onPressed: function(event) {
                  if (event.key === Qt.Key_Escape) {
                    replyField.text = ""
                    root.replyTargetId = ""
                    root.focusKeyCatcher()
                    event.accepted = true
                  } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                    if (hostWidget && root.replyTargetId !== "" && replyField.text.trim() !== "") {
                      hostWidget.replyHermes(root.replyTargetId, replyField.text)
                      replyField.text = ""
                      root.replyTargetId = ""
                    }
                    root.focusKeyCatcher()
                    event.accepted = true
                  }
                }
              }
            }

            Text {
              visible: !hostWidget || hostWidget.hermesCardsList.length === 0
              width: parent.width
              textFormat: Text.PlainText
              text: root.t("panel.noHermes")
              color: Qt.darker(root.contentForeground, 1.45)
              font.family: root.contentFontFamily
              font.pixelSize: Style.font.caption
              wrapMode: Text.WordWrap
            }

            Repeater {
              model: hostWidget ? hostWidget.hermesCardsList : []

              Rectangle {
                required property var modelData
                required property int index
                width: mainColumn.width
                height: hermesCardCol.implicitHeight + Style.space(14)
                radius: Style.cornerRadius
                color: (hermesCardMouse.containsMouse || root.cursorIndex === index)
                  ? Util.alpha(Commons.Color.accent, 0.15)
                  : (modelData.needsReply ? Util.alpha(Commons.Color.urgent, 0.1) : Util.alpha(root.contentForeground, 0.04))

                MouseArea {
                  id: hermesCardMouse
                  anchors.fill: parent
                  hoverEnabled: true
                  cursorShape: Qt.PointingHandCursor
                  onEntered: root.cursorIndex = parent.index
                  onClicked: root.startReply(parent.modelData.caseId || parent.modelData.id, parent.modelData.title)
                }

                Column {
                  id: hermesCardCol
                  anchors.left: parent.left
                  anchors.right: parent.right
                  anchors.top: parent.top
                  anchors.margins: Style.space(8)
                  spacing: Style.space(4)

                  Row {
                    width: parent.width
                    spacing: Style.space(8)

                    Text {
                      textFormat: Text.PlainText
                      text: "[" + modelData.status.toUpperCase() + "]"
                      color: root.hermesStatusColor(modelData.status)
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      font.bold: true
                    }

                    Text {
                      width: parent.width - Style.space(90)
                      textFormat: Text.PlainText
                      text: modelData.title
                      color: root.contentForeground
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      font.bold: true
                      elide: Text.ElideRight
                    }
                  }

                  Text {
                    visible: modelData.comment !== ""
                    width: parent.width
                    textFormat: Text.PlainText
                    text: modelData.comment
                    color: Qt.darker(root.contentForeground, 1.2)
                    font.family: root.contentFontFamily
                    font.pixelSize: Style.font.caption
                    wrapMode: Text.WordWrap
                  }

                  Row {
                    spacing: Style.space(6)
                    visible: modelData.needsReply

                    Button {
                      text: root.t("panel.approve")
                      selected: true
                      bordered: true
                      focusable: false
                      foreground: root.contentForeground
                      fontSize: Style.font.caption
                      horizontalPadding: Style.space(10)
                      verticalPadding: Style.space(3)
                      onClicked: if (hostWidget) hostWidget.replyHermes(modelData.caseId || modelData.id, "Approved")
                    }

                    Button {
                      text: root.t("panel.reply")
                      bordered: true
                      focusable: false
                      foreground: root.contentForeground
                      fontSize: Style.font.caption
                      horizontalPadding: Style.space(10)
                      verticalPadding: Style.space(3)
                      onClicked: root.startReply(modelData.caseId || modelData.id, modelData.title)
                    }
                  }
                }
              }
            }
          }

          // ====================================================================
          // VIEW 4: ALERTS (koherent_notify Multi-Device Agent Notifications)
          // ====================================================================
          Column {
            width: parent.width
            spacing: Style.space(8)
            visible: root.activeTab === "alerts"

            Item {
              width: parent.width
              height: clearAllBtn.implicitHeight
              visible: hostWidget ? hostWidget.notificationsList.length > 0 : false

              Button {
                id: clearAllBtn
                anchors.right: parent.right
                text: root.t("panel.clearAll")
                bordered: true
                focusable: false
                foreground: root.contentForeground
                fontSize: Style.font.caption
                horizontalPadding: Style.space(10)
                verticalPadding: Style.space(3)
                onClicked: if (hostWidget) hostWidget.dismissNotification("all")
              }
            }

            Text {
              visible: !hostWidget || hostWidget.notificationsList.length === 0
              textFormat: Text.PlainText
              text: root.t("panel.noAlerts")
              color: Qt.darker(root.contentForeground, 1.45)
              font.family: root.contentFontFamily
              font.pixelSize: Style.font.caption
            }

            Repeater {
              model: hostWidget ? hostWidget.notificationsList : []

              Rectangle {
                required property var modelData
                required property int index
                width: mainColumn.width
                height: alertCol.implicitHeight + Style.space(14)
                radius: Style.cornerRadius
                color: (root.cursorIndex === index)
                  ? Util.alpha(Commons.Color.accent, 0.15)
                  : (modelData.urgency === "critical" ? Util.alpha(Commons.Color.urgent, 0.12) : Util.alpha(root.contentForeground, 0.05))

                Column {
                  id: alertCol
                  anchors.left: parent.left
                  anchors.right: parent.right
                  anchors.top: parent.top
                  anchors.margins: Style.space(8)
                  spacing: Style.space(4)

                  Row {
                    width: parent.width
                    spacing: Style.space(6)

                    Text {
                      textFormat: Text.PlainText
                      text: modelData.glyph !== "" ? modelData.glyph : "\u{F009A}"
                      color: modelData.urgency === "critical" ? Commons.Color.urgent : Commons.Color.accent
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.body
                    }

                    Text {
                      width: parent.width - Style.space(26)
                      textFormat: Text.PlainText
                      text: modelData.title
                      color: root.contentForeground
                      font.family: root.contentFontFamily
                      font.pixelSize: Style.font.caption
                      font.bold: true
                      elide: Text.ElideRight
                    }
                  }

                  Text {
                    visible: modelData.body !== ""
                    width: parent.width
                    textFormat: Text.PlainText
                    text: modelData.body
                    color: Qt.darker(root.contentForeground, 1.2)
                    font.family: root.contentFontFamily
                    font.pixelSize: Style.font.caption
                    wrapMode: Text.WordWrap
                  }

                  Row {
                    spacing: Style.space(6)

                    Button {
                      visible: modelData.actionKind === "approve_gate" && modelData.caseId !== ""
                      text: root.t("panel.approve")
                      selected: true
                      bordered: true
                      focusable: false
                      foreground: root.contentForeground
                      fontSize: Style.font.caption
                      horizontalPadding: Style.space(10)
                      verticalPadding: Style.space(3)
                      onClicked: {
                        if (hostWidget) {
                          hostWidget.approveGate(modelData.caseId)
                          hostWidget.dismissNotification(modelData.id)
                        }
                      }
                    }

                    Button {
                      text: root.t("panel.dismiss")
                      bordered: true
                      focusable: false
                      foreground: root.contentForeground
                      fontSize: Style.font.caption
                      horizontalPadding: Style.space(10)
                      verticalPadding: Style.space(3)
                      onClicked: if (hostWidget) hostWidget.dismissNotification(modelData.id)
                    }
                  }
                }
              }
            }
          }

          // ---- Footer Keyboard Hint ----
          PanelSeparator { foreground: root.contentForeground }

          Text {
            width: parent.width
            textFormat: Text.PlainText
            text: root.t("panel.keysHint")
            color: Util.alpha(root.contentForeground, 0.55)
            font.family: root.contentFontFamily
            font.pixelSize: Math.max(10, Style.font.caption - 2)
            horizontalAlignment: Text.AlignHCenter
            elide: Text.ElideRight
          }
        }
      }
    }
  }
}

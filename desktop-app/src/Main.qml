import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts

ApplicationWindow {
    id: win
    width: 1020
    height: 700
    minimumWidth: 680
    minimumHeight: 480
    visible: true
    title: "Koherent"
    color: theme.background

    Material.theme: theme.light ? Material.Light : Material.Dark
    Material.accent: theme.accent
    Material.background: theme.background
    Material.foreground: theme.foreground

    readonly property bool rightToLeft: Qt.application.layoutDirection === Qt.RightToLeft
    readonly property bool typing: newCaseDialog.opened

    Shortcut { sequence: "Up"; enabled: !win.typing; onActivated: backend.selectedIndex = Math.max(0, backend.selectedIndex - 1) }
    Shortcut { sequence: "Down"; enabled: !win.typing; onActivated: backend.selectedIndex = backend.selectedIndex + 1 }
    Shortcut { sequence: "Space"; enabled: !win.typing; onActivated: backend.focusSelectedNow() }
    Shortcut { sequence: "N"; enabled: !win.typing; onActivated: newCaseDialog.open() }
    Shortcut { sequence: "H"; enabled: !win.typing; onActivated: backend.handSelectedToHermes() }
    Shortcut { sequence: "D"; enabled: !win.typing; onActivated: backend.completeSelectedCase() }
    Shortcut { sequence: "G"; enabled: !win.typing && backend.gateCount > 0; onActivated: backend.approveFirstGate() }
    Shortcut { sequence: "O"; enabled: !win.typing; onActivated: backend.runOodaScan() }
    Shortcut { sequence: "?"; enabled: !win.typing; onActivated: help.opened ? help.close() : help.open() }
    Shortcut { sequence: "Q"; enabled: !win.typing; onActivated: Qt.quit() }

    Item {
        anchors.fill: parent
        LayoutMirroring.enabled: win.rightToLeft
        LayoutMirroring.childrenInherit: true

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            // Top Focus & OODA status header
            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: headerRow.implicitHeight + 20
                color: theme.colors.lighter_background || theme.background

                RowLayout {
                    id: headerRow
                    anchors.fill: parent
                    anchors.margins: 12
                    spacing: 16

                    Label {
                        text: qsTr("NOW FOCUS")
                        color: theme.accent
                        font.bold: true
                        font.pixelSize: 12
                    }

                    Label {
                        objectName: "nowTitleLabel"
                        Layout.fillWidth: true
                        text: backend.nowTitle !== "" ? backend.nowTitle : qsTr("No active focus selected")
                        font.bold: true
                        font.pixelSize: 15
                        elide: Text.ElideRight
                    }

                    Label {
                        objectName: "openCountLabel"
                        text: qsTr("%Ln open cases", "", backend.openCount)
                        color: theme.foreground
                        opacity: 0.72
                        font.pixelSize: 13
                    }

                    Button {
                        id: oodaButton
                        text: qsTr("OODA Scan")
                        Material.roundedScale: theme.radius
                        focusPolicy: Qt.NoFocus
                        onClicked: backend.runOodaScan()
                    }

                    Button {
                        id: newButton
                        objectName: "newButton"
                        text: qsTr("New Case")
                        highlighted: true
                        Material.roundedScale: theme.radius
                        focusPolicy: Qt.NoFocus
                        onClicked: newCaseDialog.open()
                        contentItem: Label {
                            text: newButton.text
                            font: newButton.font
                            color: theme.accentForeground
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }
                    }
                }
            }

            // Urgent Human Gate Banner when an agent needs a decision
            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: gateRow.implicitHeight + 16
                visible: backend.gateCount > 0
                color: theme.colors.red || "#c62828"

                RowLayout {
                    id: gateRow
                    anchors.fill: parent
                    anchors.margins: 8
                    spacing: 12

                    Label {
                        text: qsTr("%Ln human gates", "", backend.gateCount)
                        color: "white"
                        font.bold: true
                    }

                    Label {
                        Layout.fillWidth: true
                        text: backend.firstGatePrompt
                        color: "white"
                        elide: Text.ElideRight
                    }

                    Button {
                        text: qsTr("Approve Gate")
                        Material.roundedScale: theme.radius
                        focusPolicy: Qt.NoFocus
                        onClicked: backend.approveFirstGate()
                    }
                }
            }

            // Two-pane main body: active cases on left, selected case & Now checklist on right
            RowLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 0

                Rectangle {
                    Layout.preferredWidth: 340
                    Layout.fillHeight: true
                    color: theme.colors.lighter_background || theme.background

                    ListView {
                        id: caseList
                        objectName: "caseList"
                        anchors.fill: parent
                        anchors.margins: 8
                        clip: true
                        spacing: 3
                        model: backend.cases
                        currentIndex: backend.selectedIndex

                        delegate: Rectangle {
                            required property int index
                            required property var modelData
                            width: ListView.view.width
                            height: 48
                            radius: Math.min(4, theme.radius)
                            color: index === backend.selectedIndex ? theme.colors.selection : "transparent"

                            Column {
                                anchors.fill: parent
                                anchors.leftMargin: 10
                                anchors.rightMargin: 10
                                anchors.topMargin: 6
                                spacing: 2

                                Label {
                                    width: parent.width
                                    text: (modelData.isNow ? "★ " : "") + modelData.title
                                    font.bold: modelData.isNow === true
                                    font.pixelSize: 13
                                    elide: Text.ElideRight
                                }

                                Label {
                                    width: parent.width
                                    text: "[" + modelData.priority + "]  @" + modelData.assignee
                                    font.pixelSize: 11
                                    color: theme.foreground
                                    opacity: 0.7
                                    elide: Text.ElideRight
                                }
                            }

                            MouseArea {
                                anchors.fill: parent
                                onClicked: backend.selectedIndex = index
                                onDoubleClicked: {
                                    backend.selectedIndex = index
                                    backend.focusSelectedNow()
                                }
                            }
                        }
                    }

                    Label {
                        objectName: "emptyLabel"
                        anchors.centerIn: parent
                        visible: caseList.count === 0
                        text: qsTr("Press N to create a case")
                        color: theme.foreground
                        opacity: 0.65
                    }
                }

                Item {
                    Layout.fillWidth: true
                    Layout.fillHeight: true

                    ColumnLayout {
                        anchors.fill: parent
                        anchors.margins: 24
                        spacing: 14

                        Label {
                            objectName: "detailTitle"
                            Layout.fillWidth: true
                            text: backend.selectedTitle !== "" ? backend.selectedTitle : qsTr("Select a case to view details")
                            font.pixelSize: 22
                            font.bold: true
                            wrapMode: Text.Wrap
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 10
                            visible: backend.selectedId !== ""

                            Button {
                                id: focusBtn
                                objectName: "focusButton"
                                text: qsTr("Focus Now")
                                highlighted: true
                                Material.roundedScale: theme.radius
                                focusPolicy: Qt.NoFocus
                                onClicked: backend.focusSelectedNow()
                                contentItem: Label {
                                    text: focusBtn.text
                                    font: focusBtn.font
                                    color: theme.accentForeground
                                    horizontalAlignment: Text.AlignHCenter
                                    verticalAlignment: Text.AlignVCenter
                                }
                            }

                            Button {
                                text: qsTr("Hand to Hermes")
                                Material.roundedScale: theme.radius
                                focusPolicy: Qt.NoFocus
                                onClicked: backend.handSelectedToHermes()
                            }

                            Button {
                                text: qsTr("Complete")
                                Material.roundedScale: theme.radius
                                focusPolicy: Qt.NoFocus
                                onClicked: backend.completeSelectedCase()
                            }
                        }

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 4
                            visible: backend.nowTasks.length > 0

                            Repeater {
                                model: backend.nowTasks

                                Rectangle {
                                    required property var modelData
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 30
                                    radius: Math.min(4, theme.radius)
                                    color: "transparent"

                                    Label {
                                        anchors.fill: parent
                                        verticalAlignment: Text.AlignVCenter
                                        text: (modelData.done ? "[x]  " : "[ ]  ") + modelData.title
                                        font.strikeout: modelData.done === true
                                        elide: Text.ElideRight
                                    }

                                    MouseArea {
                                        anchors.fill: parent
                                        cursorShape: Qt.PointingHandCursor
                                        onClicked: backend.toggleTask(modelData.id)
                                    }
                                }
                            }
                        }

                        ScrollView {
                            id: bodyScroll
                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            clip: true

                            Label {
                                width: bodyScroll.availableWidth
                                text: backend.selectedBody
                                wrapMode: Text.Wrap
                                color: theme.colors.dark_foreground || theme.foreground
                            }
                        }
                    }
                }
            }
        }
    }

    Dialog {
        id: newCaseDialog
        objectName: "newCaseDialog"
        anchors.centerIn: Overlay.overlay
        modal: true
        title: qsTr("New Case")
        Material.roundedScale: theme.radius
        background: Rectangle {
            color: theme.background
            border.color: theme.colors.selection
            radius: theme.radius
        }
        standardButtons: Dialog.Ok | Dialog.Cancel
        onOpened: {
            caseTitleField.text = ""
            caseTitleField.forceActiveFocus()
        }
        onAccepted: {
            if (caseTitleField.text.trim() !== "") {
                backend.createCase(caseTitleField.text)
            }
        }

        ColumnLayout {
            LayoutMirroring.enabled: win.rightToLeft
            LayoutMirroring.childrenInherit: true

            TextField {
                id: caseTitleField
                objectName: "caseTitleField"
                implicitWidth: 340
                placeholderText: qsTr("Case title")
                onAccepted: newCaseDialog.accept()
            }
        }
    }

    Popup {
        id: help
        objectName: "help"
        anchors.centerIn: Overlay.overlay
        modal: true
        focus: true
        padding: 24
        background: Rectangle {
            color: theme.background
            border.color: theme.colors.selection
            radius: theme.radius
        }

        ColumnLayout {
            spacing: 8
            LayoutMirroring.enabled: win.rightToLeft
            LayoutMirroring.childrenInherit: true

            Repeater {
                model: [
                    { keys: "Space", action: qsTr("Set selected case as active Now focus") },
                    { keys: "N", action: qsTr("Create a new case") },
                    { keys: "H", action: qsTr("Hand selected case to Hermes") },
                    { keys: "D", action: qsTr("Complete selected case") },
                    { keys: "G", action: qsTr("Approve pending human gate") },
                    { keys: "O", action: qsTr("Run OODA document scan") },
                    { keys: "?", action: qsTr("Show or hide the shortcuts") },
                    { keys: "Q", action: qsTr("Quit") }
                ]
                delegate: RowLayout {
                    required property var modelData
                    spacing: 24

                    Label {
                        Layout.preferredWidth: 64
                        text: modelData.keys
                        color: theme.accent
                        font.bold: true
                    }
                    Label { text: modelData.action }
                }
            }
        }
    }
}

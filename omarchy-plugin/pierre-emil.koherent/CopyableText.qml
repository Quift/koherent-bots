import Quickshell
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

// Agent message: selectable (mouse + Ctrl+C), with a Copy button per shell block.
Column {
  id: box

  property string text: ""
  property var commands: []
  property var panel: null
  property string expandKey: ""
  property color textColor: Commons.Color.popups.text
  property string fontFamily: Style.font.family
  readonly property bool expanded: panel ? panel.expandedTexts[expandKey] === true : false
  readonly property int collapsedHeight: Style.space(130)
  readonly property bool long: body.implicitHeight > collapsedHeight

  spacing: Style.space(4)

  function copy(value) {
    Quickshell.execDetached(["wl-copy", "--", value])
  }

  Item {
    width: parent.width
    height: (box.long && !box.expanded) ? box.collapsedHeight : body.implicitHeight
    clip: true

    TextEdit {
      id: body
      width: parent.width
      text: box.text
      textFormat: TextEdit.PlainText
      readOnly: true
      selectByMouse: true
      persistentSelection: true
      wrapMode: TextEdit.Wrap
      color: box.textColor
      selectionColor: Commons.Color.accent
      selectedTextColor: Commons.Color.popups.background
      font.family: box.fontFamily
      font.pixelSize: Style.font.caption

      HoverHandler { cursorShape: Qt.IBeamCursor }
    }
  }

  Repeater {
    model: box.commands

    Rectangle {
      required property string modelData
      width: box.width
      height: commandColumn.implicitHeight + Style.space(12)
      radius: Style.cornerRadius
      color: Util.alpha(box.textColor, 0.08)

      Column {
        id: commandColumn
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.margins: Style.space(6)
        spacing: Style.space(4)

        TextEdit {
          width: parent.width
          text: modelData
          textFormat: TextEdit.PlainText
          readOnly: true
          selectByMouse: true
          wrapMode: TextEdit.WrapAnywhere
          color: box.textColor
          selectionColor: Commons.Color.accent
          selectedTextColor: Commons.Color.popups.background
          font.family: box.fontFamily
          font.pixelSize: Style.font.caption
        }

        Button {
          property bool copied: false
          text: copied ? (box.panel ? box.panel.t("panel.copied") : "") : (box.panel ? box.panel.t("panel.copyCommand") : "")
          selected: true
          bordered: true
          focusable: false
          foreground: box.textColor
          fontSize: Style.font.caption
          horizontalPadding: Style.space(10)
          verticalPadding: Style.space(3)
          onClicked: {
            box.copy(modelData)
            copied = true
            resetTimer.restart()
          }

          Timer {
            id: resetTimer
            interval: 1500
            onTriggered: parent.copied = false
          }
        }
      }
    }
  }

  Row {
    spacing: Style.space(6)

    Button {
      visible: box.long
      text: box.panel ? box.panel.t(box.expanded ? "panel.showLess" : "panel.showMore") : ""
      bordered: true
      focusable: false
      foreground: box.textColor
      fontSize: Style.font.caption
      horizontalPadding: Style.space(8)
      verticalPadding: Style.space(2)
      onClicked: if (box.panel) box.panel.toggleExpanded(box.expandKey)
    }

    Button {
      text: box.panel ? box.panel.t("panel.copyAll") : ""
      bordered: true
      focusable: false
      foreground: box.textColor
      fontSize: Style.font.caption
      horizontalPadding: Style.space(8)
      verticalPadding: Style.space(2)
      onClicked: box.copy(box.text)
    }
  }
}

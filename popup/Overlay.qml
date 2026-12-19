import QtQuick

// RECA's popup. Listening: a frosted squircle with a live waveform.
// Working (transcribing or thinking): it folds into a circle with RECA's
// twinkling spark. Reply/error: the same glass widens to hold a short
// message until it is clicked away.
Window {
    id: root

    required property Bridge bridge

    readonly property string mode: bridge.state
    readonly property bool shown: mode !== "hidden"
    readonly property bool listening: mode === "listening"
    readonly property bool working: mode === "working"
    readonly property bool speaking: mode === "reply" || mode === "error"

    readonly property color blue: "#3B82F6"
    readonly property color ink: "#F1F5F9"
    readonly property color warning: "#FCA5A5"
    readonly property real maxTextWidth: 440

    width: 560
    height: 320
    color: "transparent"
    flags: Qt.FramelessWindowHint | Qt.WindowDoesNotAcceptFocus
    // Unmapped while hidden, so the next show lands on the active monitor.
    visible: shown || glass.opacity > 0.01

    // Reply sizing: one line when it fits, wrapped otherwise.
    Text {
        id: measureLine
        visible: false
        text: root.bridge.text
        font: replyText.font
    }
    Text {
        id: measureWrapped
        visible: false
        text: root.bridge.text
        font: replyText.font
        width: Math.min(measureLine.implicitWidth + 1, root.maxTextWidth)
        wrapMode: Text.Wrap
        maximumLineCount: 8
    }

    Glass {
        id: glass

        property real targetWidth: root.speaking ? measureWrapped.width + 40
                                 : root.working ? 64 : 176
        property real targetHeight: root.speaking ? Math.max(48, measureWrapped.height + 28) : 64

        width: targetWidth
        height: targetHeight
        x: Math.round((root.width - width) / 2)
        y: root.height - height - 8
        // Squircle: full-height superellipse ends, like a pill but flatter;
        // replies keep the same corners once they grow taller.
        radius: root.speaking ? Math.min(targetHeight / 2, 28) : targetHeight / 2
        exponent: root.working ? 2 : 3.2
        edge: root.listening && root.bridge.handsFree ? Qt.rgba(0.36, 0.58, 0.97, 0.9)
            : hover.hovered && root.speaking ? Qt.rgba(1, 1, 1, 0.32)
            : Qt.rgba(1, 1, 1, 0.14)
        edgeWidth: root.listening && root.bridge.handsFree ? 1.5 : 1

        opacity: root.shown ? 1 : 0
        scale: root.shown ? 1 : 0.9
        transformOrigin: Item.Bottom

        Behavior on targetWidth { NumberAnimation { duration: 300; easing.type: Easing.OutCubic } }
        Behavior on targetHeight { NumberAnimation { duration: 300; easing.type: Easing.OutCubic } }
        Behavior on radius { NumberAnimation { duration: 300; easing.type: Easing.OutCubic } }
        Behavior on exponent { NumberAnimation { duration: 340; easing.type: Easing.InOutSine } }
        Behavior on opacity { NumberAnimation { duration: 180; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: 260; easing.type: Easing.OutBack } }
        Behavior on edge { ColorAnimation { duration: 160 } }

        onXChanged: root.updateInputRegion()
        onYChanged: root.updateInputRegion()
        onWidthChanged: root.updateInputRegion()
        onHeightChanged: root.updateInputRegion()

        // Listening: a live dot that swells with your voice, and a waveform.
        Row {
            anchors.centerIn: parent
            spacing: 14
            opacity: root.listening ? 1 : 0
            visible: opacity > 0

            Behavior on opacity { NumberAnimation { duration: root.listening ? 220 : 90 } }

            Item {
                width: 10
                height: 26

                Rectangle {
                    anchors.centerIn: parent
                    width: 9
                    height: 9
                    radius: 4.5
                    color: root.blue
                    scale: 1 + root.bridge.level * 0.7
                    Behavior on scale { NumberAnimation { duration: 80 } }
                }
            }

            Waveform {
                width: implicitWidth
                height: 26
                level: root.bridge.level
                active: root.listening
                ink: root.ink
            }
        }

        // Working: the spark.
        Spark {
            anchors.centerIn: parent
            width: 40
            height: 40
            running: root.working || opacity > 0
            opacity: root.working ? 1 : 0
            scale: root.working ? 1 : 0.6
            visible: opacity > 0

            Behavior on opacity { NumberAnimation { duration: root.working ? 260 : 120 } }
            Behavior on scale { NumberAnimation { duration: 320; easing.type: Easing.OutBack } }
        }

        // Reply or error.
        Text {
            id: replyText

            anchors.centerIn: parent
            width: measureWrapped.width
            text: root.bridge.text
            color: root.mode === "error" ? root.warning : root.ink
            font.pixelSize: 14
            font.weight: Font.Medium
            wrapMode: Text.Wrap
            maximumLineCount: 8
            elide: Text.ElideRight
            horizontalAlignment: measureLine.implicitWidth > root.maxTextWidth ? Text.AlignLeft : Text.AlignHCenter
            lineHeight: 1.15
            opacity: root.speaking ? 1 : 0
            visible: opacity > 0

            Behavior on opacity { NumberAnimation { duration: root.speaking ? 240 : 90 } }
        }

        HoverHandler {
            id: hover
            enabled: root.speaking
            cursorShape: Qt.PointingHandCursor
        }

        TapHandler {
            enabled: root.speaking
            onTapped: root.bridge.dismiss()
        }
    }

    function updateInputRegion() {
        if (speaking && shown)
            bridge.setInputRegion(glass.x, glass.y, glass.width, glass.height);
        else
            bridge.setInputRegion(0, 0, 0, 0);
    }

    onSpeakingChanged: updateInputRegion()
    onShownChanged: updateInputRegion()
    onVisibleChanged: updateInputRegion()
}

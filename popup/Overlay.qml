import QtQuick
import QtQuick.Effects

// RECA's popup. Listening: a frosted squircle with a live waveform.
// Working (transcribing or thinking): it folds into a circle with RECA's
// twinkling spark. Reply/error: the glass widens into a pill holding the message
// until it is clicked away; long ones stop growing and scroll with the wheel.
// While a tool runs, a small badge on the circle's edge shows which one.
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
    // One wrapped line, and the tallest text box before the reply scrolls:
    // whole lines that fit the window above the bottom margin, the glass
    // padding and some room for the pop-in overshoot.
    readonly property real lineStep: measureWrapped.lineCount > 0
                                     ? measureWrapped.height / measureWrapped.lineCount : 19
    readonly property int maxLines: Math.max(3, Math.floor((height - 8 - 28 - 20) / lineStep))
    readonly property real maxTextHeight: Math.round(lineStep * maxLines)
    readonly property bool overflowing: measureWrapped.height > maxTextHeight + 0.5
    readonly property real textBoxHeight: Math.min(measureWrapped.height, maxTextHeight)

    width: 560
    height: 320
    color: "transparent"
    flags: Qt.FramelessWindowHint | Qt.WindowDoesNotAcceptFocus
    // Unmapped while hidden, so the next show lands on the active monitor.
    visible: shown || glass.opacity > 0.01

    // Reply sizing: one line when it fits, wrapped otherwise, scrolling past
    // maxLines.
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
        lineHeight: replyText.lineHeight
    }

    Glass {
        id: glass

        property real targetWidth: root.speaking ? measureWrapped.width + 40
                                 : root.working ? 64 : 176
        property real targetHeight: root.speaking ? Math.max(48, root.textBoxHeight + 28) : 64

        width: targetWidth
        height: targetHeight
        x: Math.round((root.width - width) / 2)
        y: root.height - height - 8
        // Listening: a squircle (superellipse ends, flatter than a pill).
        // Replies: a true pill with round ends. Tall ones cap the radius so
        // the curve never clips the text (inset 20 by 14) or the scroll thumb.
        radius: root.speaking ? Math.min(targetHeight / 2, root.overflowing ? 32 : 54)
                              : targetHeight / 2
        exponent: root.listening ? 3.2 : 2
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

        // Reply or error. Past maxLines it scrolls, and the edges with more
        // text beyond them fade out.
        Item {
            id: replyView

            // Assigned, never bound: scrollBy() animates through the
            // Behavior, and a new reply jumps back to the top.
            property real scrollTarget: 0
            property real scroll: 0
            readonly property real maxScroll: Math.max(0, replyText.height - height)

            anchors.centerIn: parent
            width: measureWrapped.width
            height: root.textBoxHeight
            clip: true
            opacity: root.speaking ? 1 : 0
            visible: opacity > 0

            Behavior on opacity { NumberAnimation { duration: root.speaking ? 240 : 90 } }
            Behavior on scroll {
                id: scrollMotion
                NumberAnimation { duration: 140; easing.type: Easing.OutCubic }
            }

            function scrollBy(pixels) {
                scrollTarget = Math.max(0, Math.min(maxScroll, scrollTarget + pixels));
                scroll = scrollTarget;
            }

            function scrollToTop() {
                scrollMotion.enabled = false;
                scrollTarget = 0;
                scroll = 0;
                scrollMotion.enabled = true;
            }

            Text {
                id: replyText

                width: parent.width
                y: -replyView.scroll
                text: root.bridge.text
                color: root.mode === "error" ? root.warning : root.ink
                font.pixelSize: 14
                font.weight: Font.Medium
                wrapMode: Text.Wrap
                horizontalAlignment: measureLine.implicitWidth > root.maxTextWidth ? Text.AlignLeft : Text.AlignHCenter
                lineHeight: 1.15

                // A new reply starts at its beginning.
                onTextChanged: replyView.scrollToTop()
            }

            layer.enabled: root.overflowing
            layer.effect: MultiEffect {
                maskEnabled: true
                maskSource: fadeMask
                maskThresholdMin: 0.5
                maskSpreadAtMin: 1.0
            }
        }

        // Alpha mask for the fading edges: opaque in the middle, clear at an
        // edge only while there is more text past it.
        Rectangle {
            id: fadeMask

            readonly property real fade: Math.min(0.25, 18 / Math.max(1, height))
            property real topAlpha: replyView.scroll > 1 ? 0 : 1
            property real bottomAlpha: replyView.scroll < replyView.maxScroll - 1 ? 0 : 1

            width: replyView.width
            height: replyView.height
            visible: false
            layer.enabled: true
            gradient: Gradient {
                GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, fadeMask.topAlpha) }
                GradientStop { position: fadeMask.fade; color: "white" }
                GradientStop { position: 1 - fadeMask.fade; color: "white" }
                GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, fadeMask.bottomAlpha) }
            }

            Behavior on topAlpha { NumberAnimation { duration: 160 } }
            Behavior on bottomAlpha { NumberAnimation { duration: 160 } }
        }

        // A slim thumb shows where in a long reply you are.
        Rectangle {
            readonly property real track: replyView.height - 4

            x: parent.width - 11
            y: replyView.y + 2 + (replyView.maxScroll > 0
                                  ? (track - height) * replyView.scroll / replyView.maxScroll : 0)
            width: 3
            height: Math.max(18, track * replyView.height / Math.max(1, replyText.height))
            radius: 1.5
            color: Qt.rgba(1, 1, 1, hover.hovered ? 0.42 : 0.22)
            opacity: root.speaking && root.overflowing ? 1 : 0
            visible: opacity > 0

            Behavior on opacity { NumberAnimation { duration: 200 } }
            Behavior on color { ColorAnimation { duration: 160 } }
        }

        WheelHandler {
            target: null
            enabled: root.speaking && root.overflowing
            // Qt Wayland reports Hyprland's wheel as a "touchpad" device.
            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
            // Wheel notches move three lines; touchpad swipes (which come
            // with scroll phases) follow the fingers pixel by pixel.
            onWheel: (event) => {
                const swipe = event.phase !== Qt.NoScrollPhase && event.pixelDelta.y !== 0;
                const pixels = swipe ? event.pixelDelta.y : event.angleDelta.y / 120 * root.lineStep * 3;
                replyView.scrollBy(-pixels);
            }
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

    // Which tool the agent is using, on the working circle's lower-right edge.
    Badge {
        kind: root.bridge.activity
        active: root.working
        x: glass.x + glass.width / 2 + glass.width * 0.354 - width / 2
        y: glass.y + glass.height / 2 + glass.height * 0.354 - height / 2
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

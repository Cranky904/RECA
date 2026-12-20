import QtQuick
import QtQuick.Effects
import QtQuick.Shapes

// RECA's popup. Listening: a frosted pill with a live waveform.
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

    // The accent colour (`[popup] accent`) and lighter shades of it.
    readonly property color accent: bridge.accent
    function light(t) { return mix(accent, Qt.rgba(1, 1, 1, 1), t); }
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

    // Voice activity, like a voice chat's speaking ring: a level counts as
    // speech when it clears the room's noise floor by a margin. The floor
    // drops quickly to quiet levels and creeps up slowly, so steady noise
    // (a fan, music) stops counting after a while. The glow fades in fast,
    // holds through short pauses between words, and fades out slowly.
    Item {
        id: voice

        property real floor: 0.35
        property bool active: false
        property real glow: active && root.listening ? 1 : 0

        Behavior on glow { NumberAnimation { duration: voice.active ? 110 : 520; easing.type: Easing.OutCubic } }

        function feed(level) {
            if (!root.listening)
                return;
            floor = level < floor ? floor * 0.6 + level * 0.4 : Math.min(floor + 0.004, level);
            if (level > Math.max(floor + 0.16, 0.32)) {
                active = true;
                hold.restart();
            }
        }

        Timer {
            id: hold
            interval: 380
            onTriggered: voice.active = false
        }

        Connections {
            target: root
            function onListeningChanged() {
                voice.floor = 0.35;
                voice.active = false;
                hold.stop();
            }
        }
        Connections {
            target: root.bridge
            function onLevelChanged() { voice.feed(root.bridge.level) }
        }
    }

    // A soft halo in the accent colour around the glass while you speak.
    Item {
        x: glass.x
        y: glass.y
        width: glass.width
        height: glass.height
        opacity: voice.glow * 0.85 * glass.opacity
        visible: opacity > 0.01

        Shape {
            id: halo

            anchors.fill: parent
            visible: false
            preferredRendererType: Shape.CurveRenderer

            ShapePath {
                fillColor: "transparent"
                strokeColor: root.light(0.2)
                strokeWidth: 3
                PathPolyline { path: glass.outline }
            }
        }

        MultiEffect {
            source: halo
            anchors.fill: halo
            autoPaddingEnabled: true
            blurEnabled: true
            blurMax: 20
            blur: 0.8
        }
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
        // A true pill with round ends (and a circle while working). Tall
        // replies cap the radius so the curve never clips the text (inset 20
        // by 14) or the scroll thumb.
        radius: root.speaking ? Math.min(targetHeight / 2, root.overflowing ? 32 : 54)
                              : targetHeight / 2
        exponent: 2
        style: root.bridge.style
        accent: root.accent
        // Listening: the edge lights up in the accent colour while you
        // actually speak.
        edge: root.listening ? root.mix(root.bridge.handsFree ? root.withAlpha(root.light(0.17), 0.9)
                                                              : restingEdge,
                                        root.light(0.28), voice.glow)
            : hover.hovered && root.speaking ? Qt.rgba(1, 1, 1, 0.32)
            : restingEdge
        edgeWidth: root.listening ? Math.max(root.bridge.handsFree ? 1.5 : 1, 1 + 0.5 * voice.glow) : 1

        opacity: root.shown ? 1 : 0
        scale: root.shown ? 1 : 0.9
        transformOrigin: Item.Bottom

        Behavior on targetWidth { NumberAnimation { duration: 300; easing.type: Easing.OutCubic } }
        Behavior on targetHeight { NumberAnimation { duration: 300; easing.type: Easing.OutCubic } }
        Behavior on radius { NumberAnimation { duration: 300; easing.type: Easing.OutCubic } }
        Behavior on opacity { NumberAnimation { duration: 180; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: 260; easing.type: Easing.OutBack } }
        // The voice glow animates itself; this smooths changes of state.
        Behavior on edge { enabled: !root.listening; ColorAnimation { duration: 160 } }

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
                    color: root.accent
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
            color: root.accent
            glow: root.light(0.2)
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
        color: root.light(0.2)
        kind: root.bridge.activity
        active: root.working
        x: glass.x + glass.width / 2 + glass.width * 0.354 - width / 2
        y: glass.y + glass.height / 2 + glass.height * 0.354 - height / 2
    }

    function withAlpha(c, a) { return Qt.rgba(c.r, c.g, c.b, a); }

    function mix(a, b, t) {
        return Qt.rgba(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t,
                       a.b + (b.b - a.b) * t, a.a + (b.a - a.a) * t);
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

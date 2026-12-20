import QtQuick
import QtQuick.Shapes

// A small glass bubble on the working circle's edge showing which tool the
// agent is using (`kind`, from the agent's tool_icon). It pops in when a
// tool starts, swaps glyphs with a quick cross-fade, and lingers briefly
// after a tool finishes so back-to-back tools don't make it flicker.
Item {
    id: badge

    property string kind: ""
    property bool active: false
    property color color: "#60A5FA"

    // What is drawn; trails `kind` through the swap animation and the linger.
    property string shown: ""
    // The last glyph drawn, kept while the badge fades out.
    property string drawn: ""
    readonly property bool visibleKind: active && shown !== "" && glyphs[shown] !== undefined

    // 24-unit glyphs. Stroked unless listed in `filled`.
    readonly property var glyphs: ({
        "web": "M3 12 A9 9 0 1 0 21 12 A9 9 0 1 0 3 12 M12 3 A4.5 9 0 0 0 12 21 A4.5 9 0 0 0 12 3 M3 12 L21 12",
        "shell": "M5 7 L10 12 L5 17 M13 17 L19 17",
        "file": "M7 3 L14 3 L19 8 L19 21 L7 21 Z M14 3 L14 8 L19 8",
        "edit": "M4 20 L4.6 16 L16 4.6 L19.4 8 L8 19.4 Z M13.6 7 L17 10.4",
        "search": "M10.5 4 A6.5 6.5 0 1 0 10.5 17 A6.5 6.5 0 1 0 10.5 4 M15.5 15.5 L20 20",
        "agent": "M10 6 Q11 13 18 14 Q11 15 10 22 Q9 15 2 14 Q9 13 10 6 Z M18.5 2 Q19 5 22 5.5 Q19 6 18.5 9 Q18 6 15 5.5 Q18 5 18.5 2 Z",
        "screen": "M4 9 L4 5 L8 5 M16 5 L20 5 L20 9 M20 15 L20 19 L16 19 M8 19 L4 19 L4 15 M12 9.5 A2.5 2.5 0 1 0 12 14.5 A2.5 2.5 0 1 0 12 9.5",
        "pointer": "M6 3 L6 19 L10.5 14.8 L13.4 21 L15.8 19.9 L12.9 13.8 L19 13.6 Z",
        "panel": "M3.5 5 L20.5 5 L20.5 19 L3.5 19 Z M3.5 9 L20.5 9",
        "window": "M3 9 L15 9 L15 20 L3 20 Z M8 9 L8 4 L21 4 L21 15 L15 15",
        "music": "M9 18 L9 5.5 L19 3.5 L19 16 M9 18 A2.8 2.8 0 1 1 3.4 18 A2.8 2.8 0 1 1 9 18 M19 16 A2.8 2.8 0 1 1 13.4 16 A2.8 2.8 0 1 1 19 16",
        "sound": "M4 9.5 L8 9.5 L13 5.5 L13 18.5 L8 14.5 L4 14.5 Z M16.5 9.5 Q18 12 16.5 14.5 M19 7 Q22.5 12 19 17",
        "clipboard": "M8.5 5 L6 5 L6 21 L18 21 L18 5 L15.5 5 M9 3 L15 3 L15 7 L9 7 Z",
        "bell": "M6 16 L6 11 A6 6 0 0 1 18 11 L18 16 L20 18 L4 18 Z M10 21 L14 21",
        "clock": "M12 3 A9 9 0 1 0 12 21 A9 9 0 1 0 12 3 M12 7 L12 12 L15.5 14",
        "gauge": "M4.2 17 A8.5 8.5 0 1 1 19.8 17 M12 14.5 L16 9",
        "gear": "M4 7 L20 7 M4 17 L20 17 M9 4.5 L9 9.5 M15 14.5 L15 19.5"
    })
    readonly property var filled: ({ "agent": true })

    width: 24
    height: 24
    opacity: visibleKind ? 1 : 0
    scale: visibleKind ? 1 : 0.4
    visible: opacity > 0.01

    Behavior on opacity { NumberAnimation { duration: badge.visibleKind ? 160 : 140 } }
    Behavior on scale { NumberAnimation { duration: 260; easing.type: Easing.OutBack; easing.overshoot: 2 } }

    onShownChanged: if (shown !== "") drawn = shown

    onKindChanged: {
        if (kind !== "") {
            linger.stop();
            if (shown === "" || !active) {
                swap.stop();
                glyph.opacity = 1;
                shown = kind;
            } else if (kind !== shown) {
                swap.restart();
            }
        } else {
            linger.restart();
        }
    }
    onActiveChanged: {
        if (!active) {
            linger.stop();
            swap.stop();
            shown = "";
        } else if (kind !== "") {
            glyph.opacity = 1;
            shown = kind;
        }
    }

    Timer {
        id: linger
        interval: 450
        onTriggered: badge.shown = ""
    }

    SequentialAnimation {
        id: swap
        NumberAnimation { target: glyph; property: "opacity"; to: 0; duration: 90 }
        ScriptAction { script: badge.shown = badge.kind !== "" ? badge.kind : badge.shown }
        NumberAnimation { target: glyph; property: "opacity"; to: 1; duration: 140 }
    }

    Glass {
        anchors.fill: parent
        radius: width / 2
        exponent: 2
        // Opaque enough that the circle's outline doesn't show through.
        tint: Qt.rgba(0.07, 0.08, 0.11, 0.9)
        edge: Qt.rgba(1, 1, 1, 0.18)
    }

    Shape {
        id: glyph

        readonly property bool solid: badge.filled[badge.drawn] === true

        anchors.centerIn: parent
        width: 24
        height: 24
        scale: 13 / 24
        preferredRendererType: Shape.CurveRenderer

        ShapePath {
            strokeColor: glyph.solid ? "transparent" : badge.color
            strokeWidth: glyph.solid ? -1 : 2.4
            fillColor: glyph.solid ? badge.color : "transparent"
            capStyle: ShapePath.RoundCap
            joinStyle: ShapePath.RoundJoin
            PathSvg { path: badge.glyphs[badge.drawn] ?? "" }
        }
    }
}

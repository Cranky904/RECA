import QtQuick
import QtQuick.Effects
import QtQuick.Shapes

// The animated or textured part of a Glass style, clipped to the glass
// shape. Only the current style's decoration is loaded, and nothing runs
// while the popup is hidden.
Item {
    id: decor

    property string style: ""
    property color accent: "#3B82F6"
    property var outline: []

    readonly property bool active: style !== "" && components[style] !== undefined
    readonly property var components: ({
        "aurora": aurora, "grain": grain, "starlight": starlight, "tide": tide,
        "bubble": bubble, "shimmer": shimmer, "ember": ember, "retro": retro,
        "lava": lava, "prism": prism, "fireflies": fireflies
    })
    // Animations pause while the popup is hidden.
    readonly property bool running: active && Window.window !== null && Window.window.visible

    visible: active
    layer.enabled: active
    layer.effect: MultiEffect {
        maskEnabled: true
        maskSource: maskShape
        maskThresholdMin: 0.5
        maskSpreadAtMin: 1.0
    }

    Shape {
        id: maskShape
        anchors.fill: parent
        visible: false
        layer.enabled: true
        preferredRendererType: Shape.CurveRenderer
        ShapePath {
            strokeWidth: -1
            fillColor: "white"
            PathPolyline { path: decor.outline }
        }
    }

    Loader {
        anchors.fill: parent
        active: decor.active
        sourceComponent: decor.components[decor.style] ?? null
    }

    // Blurs its children (kept inside the glass's bounds).
    component Blurred: Item {
        id: blurred
        default property alias content: inner.data
        property real amount: 1.0
        property int maxBlur: 64

        Item {
            id: inner
            anchors.fill: parent
            visible: false
            layer.enabled: true
        }
        MultiEffect {
            source: inner
            anchors.fill: parent
            autoPaddingEnabled: false
            blurEnabled: true
            blurMax: blurred.maxBlur
            blur: blurred.amount
        }
    }

    // Aurora: slow drifting blue, violet and cyan light.
    Component {
        id: aurora
        Blurred {
            id: sky
            property real t: 0
            NumberAnimation on t { from: 0; to: Math.PI * 2; duration: 14000; loops: Animation.Infinite; running: decor.running }
            opacity: 0.75
            Repeater {
                model: [
                    { c: "#3B82F6", x: 0.18, y: 0.55, s: 0.9, p: 0.0 },
                    { c: "#8B5CF6", x: 0.62, y: 0.35, s: 0.8, p: 2.1 },
                    { c: "#06B6D4", x: 0.88, y: 0.75, s: 0.7, p: 4.2 }
                ]
                Rectangle {
                    required property var modelData
                    readonly property real size: Math.max(decor.height * 1.4, 60) * modelData.s
                    width: size; height: size; radius: size / 2
                    color: modelData.c
                    opacity: 0.55
                    x: decor.width * (modelData.x + 0.10 * Math.sin(sky.t + modelData.p)) - size / 2
                    y: decor.height * (modelData.y + 0.25 * Math.cos(sky.t * 1.3 + modelData.p)) - size / 2
                }
            }
        }
    }

    // Grain: fine film grain.
    Component {
        id: grain
        Item {
            Canvas {
                id: tile
                width: 96
                height: 96
                visible: false
                onPaint: {
                    const ctx = getContext("2d");
                    const img = ctx.createImageData(width, height);
                    for (let i = 0; i < img.data.length; i += 4) {
                        const v = Math.random() * 255;
                        img.data[i] = v; img.data[i + 1] = v; img.data[i + 2] = v;
                        img.data[i + 3] = 255;
                    }
                    ctx.putImageData(img, 0, 0);
                    texture.source = toDataURL();
                }
                Component.onCompleted: requestPaint()
            }
            Image {
                id: texture
                anchors.fill: parent
                fillMode: Image.Tile
                opacity: 0.07
            }
        }
    }

    // Starlight: RECA's sparks twinkling in a night sky, spread evenly
    // (an R2 low-discrepancy sequence), more of them on bigger glass.
    Component {
        id: starlight
        Item {
            Repeater {
                model: Math.max(6, Math.min(48, Math.round(decor.width * decor.height / 700)))
                Shape {
                    required property int index
                    readonly property real fx: (0.5 + index * 0.7548776662) % 1
                    readonly property real fy: (0.5 + index * 0.5698402910) % 1
                    readonly property real size: 3.5 + (index * 7 % 5) * 0.9
                    x: 6 + fx * (decor.width - 12) - size / 2
                    y: 5 + fy * (decor.height - 10) - size / 2
                    width: size
                    height: size
                    opacity: 0.2
                    preferredRendererType: Shape.CurveRenderer
                    ShapePath {
                        strokeWidth: -1
                        fillColor: index % 3 === 0 ? Qt.lighter(decor.accent, 1.9) : Qt.lighter(decor.accent, 1.35)
                        PathSvg {
                            path: "M %1 0 Q %1 %1 %2 %1 Q %1 %1 %1 %2 Q %1 %1 0 %1 Q %1 %1 %1 0 Z"
                                  .arg(size / 2).arg(size)
                        }
                    }
                    SequentialAnimation on opacity {
                        loops: Animation.Infinite
                        running: decor.running
                        PauseAnimation { duration: (index * 397) % 2400 }
                        NumberAnimation { to: 0.95; duration: 500 + (index * 131) % 600; easing.type: Easing.OutQuad }
                        NumberAnimation { to: 0.15; duration: 900 + (index * 173) % 900; easing.type: Easing.InOutSine }
                        PauseAnimation { duration: 600 + (index * 211) % 1800 }
                    }
                }
            }
        }
    }

    // Tide: soft waves of light rolling along the bottom.
    Component {
        id: tide
        Blurred {
            id: sea
            amount: 0.6
            maxBlur: 24
            property real phase: 0
            NumberAnimation on phase { from: 0; to: Math.PI * 2; duration: 6000; loops: Animation.Infinite; running: decor.running }
            function wave(offset, amp, base, k) {
                const w = decor.width, h = decor.height;
                let d = "M 0 " + h;
                for (let x = 0; x <= w; x += 6)
                    d += " L " + x + " " + (h * base + amp * Math.sin(x / w * Math.PI * k + sea.phase + offset));
                return d + " L " + w + " " + h + " Z";
            }
            Shape {
                anchors.fill: parent
                ShapePath {
                    strokeWidth: -1
                    fillColor: Qt.rgba(decor.accent.r, decor.accent.g, decor.accent.b, 0.45)
                    PathSvg { path: sea.wave(0, 5, 0.62, 3) }
                }
                ShapePath {
                    readonly property color light: Qt.lighter(decor.accent, 1.5)
                    strokeWidth: -1
                    fillColor: Qt.rgba(light.r, light.g, light.b, 0.30)
                    PathSvg { path: sea.wave(2.2, 4, 0.74, 4) }
                }
            }
        }
    }

    // Soap bubble: thin-film colours drifting over the surface.
    Component {
        id: bubble
        Shape {
            opacity: 0.22
            preferredRendererType: Shape.CurveRenderer
            ShapePath {
                strokeWidth: -1
                fillGradient: ConicalGradient {
                    centerX: decor.width * 0.3
                    centerY: decor.height * 0.2
                    NumberAnimation on angle { from: 0; to: 360; duration: 20000; loops: Animation.Infinite; running: decor.running }
                    GradientStop { position: 0.0; color: "#F0ABFC" }
                    GradientStop { position: 0.25; color: "#7DD3FC" }
                    GradientStop { position: 0.5; color: "#86EFAC" }
                    GradientStop { position: 0.75; color: "#FDE68A" }
                    GradientStop { position: 1.0; color: "#F0ABFC" }
                }
                PathPolyline { path: decor.outline }
            }
        }
    }

    // Shimmer: a glint of light sweeps across every few seconds.
    Component {
        id: shimmer
        Item {
            id: glint
            property real pos: -0.4
            SequentialAnimation on pos {
                loops: Animation.Infinite
                running: decor.running
                NumberAnimation { from: -0.4; to: 1.4; duration: 1300; easing.type: Easing.InOutQuad }
                PauseAnimation { duration: 2600 }
            }
            Rectangle {
                width: Math.max(40, decor.height * 0.9)
                height: decor.height * 3
                x: glint.pos * decor.width - width / 2
                y: -decor.height
                rotation: 22
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, 0) }
                    GradientStop { position: 0.5; color: Qt.rgba(1, 1, 1, 0.16) }
                    GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, 0) }
                }
            }
        }
    }

    // Ember: warm light breathing up from below.
    Component {
        id: ember
        Blurred {
            maxBlur: 56
            opacity: 0.8
            Repeater {
                model: [
                    { c: "#F97316", x: 0.3, s: 1.0, d: 3200 },
                    { c: "#EF4444", x: 0.7, s: 0.85, d: 4100 },
                    { c: "#F59E0B", x: 0.5, s: 0.6, d: 2700 }
                ]
                Rectangle {
                    required property var modelData
                    readonly property real size: Math.max(decor.height * 1.2, 56) * modelData.s
                    width: size; height: size; radius: size / 2
                    color: modelData.c
                    opacity: 0.5
                    x: decor.width * modelData.x - size / 2
                    y: decor.height * 0.95 - size / 2
                    SequentialAnimation on opacity {
                        loops: Animation.Infinite
                        running: decor.running
                        NumberAnimation { to: 0.75; duration: modelData.d; easing.type: Easing.InOutSine }
                        NumberAnimation { to: 0.35; duration: modelData.d; easing.type: Easing.InOutSine }
                    }
                }
            }
        }
    }

    // Retro: CRT scanlines and a slow rolling refresh bar.
    Component {
        id: retro
        Item {
            id: crt
            property real roll: 0
            readonly property color phosphor: Qt.lighter(decor.accent, 1.3)
            NumberAnimation on roll { from: -0.3; to: 1.3; duration: 3800; loops: Animation.Infinite; running: decor.running }
            Repeater {
                model: Math.ceil(decor.height / 3)
                Rectangle {
                    required property int index
                    y: index * 3
                    width: decor.width
                    height: 1
                    color: Qt.rgba(crt.phosphor.r, crt.phosphor.g, crt.phosphor.b, 0.07)
                }
            }
            Rectangle {
                width: decor.width
                height: Math.max(14, decor.height * 0.35)
                y: crt.roll * decor.height - height / 2
                gradient: Gradient {
                    GradientStop { position: 0.0; color: Qt.rgba(crt.phosphor.r, crt.phosphor.g, crt.phosphor.b, 0) }
                    GradientStop { position: 0.5; color: Qt.rgba(crt.phosphor.r, crt.phosphor.g, crt.phosphor.b, 0.08) }
                    GradientStop { position: 1.0; color: Qt.rgba(crt.phosphor.r, crt.phosphor.g, crt.phosphor.b, 0) }
                }
            }
        }
    }

    // Lava: gooey blobs in the accent colour that rise, fall and merge
    // (blurred, then cut at half opacity, so nearby blobs melt together).
    Component {
        id: lava
        Item {
            id: lamp
            property real t: 0
            NumberAnimation on t { from: 0; to: Math.PI * 2; duration: 16000; loops: Animation.Infinite; running: decor.running }
            Item {
                id: blobs
                anchors.fill: parent
                visible: false
                layer.enabled: true
                Repeater {
                    model: [
                        { x: 0.10, s: 0.95, k: 1, p: 0.0 },
                        { x: 0.26, s: 0.75, k: 2, p: 1.7 },
                        { x: 0.42, s: 0.90, k: 1, p: 3.1 },
                        { x: 0.58, s: 0.70, k: 2, p: 4.4 },
                        { x: 0.74, s: 0.85, k: 1, p: 5.6 },
                        { x: 0.90, s: 0.75, k: 2, p: 2.5 }
                    ]
                    Rectangle {
                        required property var modelData
                        required property int index
                        readonly property real size: Math.max(decor.height, 40) * modelData.s
                        width: size; height: size; radius: size / 2
                        color: index % 2 === 0 ? decor.accent : Qt.lighter(decor.accent, 1.45)
                        x: decor.width * modelData.x - size / 2
                        y: decor.height * (0.75 + 0.45 * Math.sin(lamp.t * modelData.k + modelData.p)) - size / 2
                    }
                }
            }
            Item {
                id: soft
                anchors.fill: parent
                visible: false
                layer.enabled: true
                MultiEffect {
                    source: blobs
                    anchors.fill: parent
                    autoPaddingEnabled: false
                    blurEnabled: true
                    blurMax: 40
                    blur: 1.0
                }
            }
            MultiEffect {
                anchors.fill: parent
                source: soft
                maskEnabled: true
                maskSource: soft
                maskThresholdMin: 0.3
                maskSpreadAtMin: 0.35
                opacity: 0.42
            }
        }
    }

    // Prism: a streak of light split into a spectrum, drifting slowly.
    Component {
        id: prism
        Blurred {
            id: beam
            amount: 0.35
            maxBlur: 16
            property real pos: 0.2
            SequentialAnimation on pos {
                loops: Animation.Infinite
                running: decor.running
                NumberAnimation { from: 0.15; to: 0.85; duration: 7000; easing.type: Easing.InOutSine }
                NumberAnimation { from: 0.85; to: 0.15; duration: 7000; easing.type: Easing.InOutSine }
            }
            Rectangle {
                width: Math.max(46, decor.height * 0.8)
                height: decor.height * 3
                x: beam.pos * decor.width - width / 2
                y: -decor.height
                rotation: -28
                opacity: 0.38
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0.0; color: Qt.rgba(1, 0.2, 0.3, 0) }
                    GradientStop { position: 0.15; color: "#F43F5E" }
                    GradientStop { position: 0.3; color: "#F59E0B" }
                    GradientStop { position: 0.45; color: "#FDE047" }
                    GradientStop { position: 0.6; color: "#4ADE80" }
                    GradientStop { position: 0.75; color: "#38BDF8" }
                    GradientStop { position: 0.9; color: "#8B5CF6" }
                    GradientStop { position: 1.0; color: Qt.rgba(0.55, 0.36, 0.96, 0) }
                }
            }
        }
    }

    // Fireflies: small glowing lights drifting up and swaying.
    Component {
        id: fireflies
        Item {
            Repeater {
                model: Math.max(5, Math.min(18, Math.round(decor.width / 30)))
                Item {
                    id: fly
                    required property int index
                    readonly property real lane: (0.5 + index * 0.7548776662) % 1
                    readonly property int period: 6000 + (index * 1373) % 5000
                    property real phase: 0
                    readonly property real life: (phase + index * 0.381966) % 1
                    readonly property color light: Qt.lighter(decor.accent, 1.6)
                    x: 8 + lane * (decor.width - 16) + 6 * Math.sin(life * Math.PI * 4 + index) - width / 2
                    y: decor.height + 6 - life * (decor.height + 12) - height / 2
                    width: 12
                    height: 12
                    opacity: Math.sin(life * Math.PI) * (0.55 + 0.45 * Math.sin(life * Math.PI * 9 + index))
                    NumberAnimation on phase {
                        from: 0; to: 1; duration: fly.period
                        loops: Animation.Infinite; running: decor.running
                    }

                    Rectangle {
                        anchors.centerIn: parent
                        width: 12; height: 12; radius: 6
                        color: Qt.rgba(fly.light.r, fly.light.g, fly.light.b, 0.18)
                    }
                    Rectangle {
                        anchors.centerIn: parent
                        width: 3.5; height: 3.5; radius: 1.75
                        color: fly.light
                    }
                }
            }
        }
    }
}

import QtQuick
import QtQuick.Effects
import QtQuick.Shapes

// A frosted-glass surface shaped as a rounded rectangle with superellipse
// ("squircle") corners. With `exponent` 2 and a corner radius of half the
// size, it is an exact circle or pill.
//
// `style` picks the surface: its tint, sheen, rim, a soft shadow, and an
// optional animated decoration (Decor.qml). Hyprland blurs what is behind
// it, except for the "clear" style, which the popup maps without blur.
Item {
    id: glass

    property string style: "classic"
    property color accent: "#3B82F6"
    property real radius: 26
    property real exponent: 4.5
    property color tint: look.tint
    property color edge: Qt.rgba(1, 1, 1, look.rimAlpha)
    property real edgeWidth: 1
    /// The idle edge for this style, for callers that change `edge`.
    readonly property color restingEdge: Qt.rgba(1, 1, 1, look.rimAlpha)

    readonly property var outline: shapePoints(width, height, radius, exponent, 0)
    readonly property var rimInner: shapePoints(width, height, radius, exponent, 1.3)
    readonly property var bandInner: shapePoints(width, height, radius, exponent, 7)

    // sheen: [top, middle, bottom] white alphas (negative: black), or none.
    // rim: "plain", "specular" (lit glass edge), "hairline" (top-lit) or "holo".
    readonly property var styles: ({
        "classic":   { tint: [0.07, 0.08, 0.11, 0.58], sheen: [0.13, 0.04, 0.02], rim: "plain", rimAlpha: 0.14 },
        "smoked":    { tint: [0.02, 0.025, 0.035, 0.82], sheen: [0.06, 0, 0], rim: "plain", rimAlpha: 0.10 },
        "midnight":  { tint: "accent", sheen: [0.10, 0.03, 0], rim: "plain", rimAlpha: 0.20 },
        "frost":     { tint: [0.30, 0.32, 0.37, 0.46], sheen: [0.18, 0.06, 0.03], rim: "plain", rimAlpha: 0.24 },
        "solid":     { tint: [0, 0, 0, 0.95], rim: "plain", rimAlpha: 0.07 },
        "graphite":  { tint: [0.05, 0.05, 0.07, 0.78], sheen: [0.22, 0.05, -0.10], rim: "plain", rimAlpha: 0.16 },
        "obsidian":  { tint: [0.015, 0.015, 0.02, 0.88], rim: "hairline", rimAlpha: 0.08, shadow: true },
        "slate":     { tint: [0.11, 0.12, 0.14, 0.74], sheen: [0.05, 0.01, 0], rim: "plain", rimAlpha: 0.12, shadow: true },
        "mist":      { tint: [0.17, 0.18, 0.21, 0.62], sheen: [0.08, 0.02, 0], rim: "plain", rimAlpha: 0.18, shadow: true },
        "liquid":    { tint: [0.06, 0.07, 0.10, 0.42], rim: "specular", rimAlpha: 0.14, band: true },
        "clear":     { tint: [0.04, 0.05, 0.07, 0.30], rim: "specular", rimAlpha: 0.14, band: true },
        "aurora":    { tint: [0.03, 0.035, 0.06, 0.74], sheen: [0.08, 0, -0.12], rim: "plain", rimAlpha: 0.14, decor: true },
        "holo":      { tint: [0.03, 0.035, 0.05, 0.80], rim: "holo", rimAlpha: 0.14 },
        "grain":     { tint: [0.09, 0.095, 0.11, 0.72], sheen: [0.08, 0, -0.12], rim: "plain", rimAlpha: 0.14, decor: true },
        "starlight": { tint: [0.025, 0.035, 0.08, 0.82], sheen: [0.08, 0, -0.12], rim: "plain", rimAlpha: 0.14, decor: true },
        "tide":      { tint: [0.02, 0.04, 0.07, 0.80], sheen: [0.08, 0, -0.12], rim: "plain", rimAlpha: 0.14, decor: true },
        "bubble":    { tint: [0.05, 0.06, 0.08, 0.55], rim: "specular", rimAlpha: 0.14, decor: true },
        "shimmer":   { tint: [0.03, 0.035, 0.045, 0.82], sheen: [0.08, 0, -0.12], rim: "plain", rimAlpha: 0.14, decor: true },
        "ember":     { tint: [0.05, 0.03, 0.03, 0.80], sheen: [0.08, 0, -0.12], rim: "plain", rimAlpha: 0.14, decor: true },
        "retro":     { tint: [0.015, 0.03, 0.06, 0.88], rim: "plain", rimAlpha: 0.14, decor: true },
        "lava":      { tint: [0.03, 0.03, 0.05, 0.82], sheen: [0.08, 0, -0.10], rim: "plain", rimAlpha: 0.14, decor: true },
        "prism":     { tint: [0.03, 0.035, 0.05, 0.78], rim: "specular", rimAlpha: 0.14, decor: true },
        "fireflies": { tint: [0.02, 0.03, 0.035, 0.82], sheen: [0.06, 0, -0.12], rim: "plain", rimAlpha: 0.14, decor: true }
    })

    readonly property var spec: styles[style] ?? styles["classic"]
    readonly property QtObject look: QtObject {
        readonly property color tint: glass.spec.tint === "accent"
            ? Qt.rgba(0.02 + glass.accent.r * 0.14, 0.03 + glass.accent.g * 0.14,
                      0.04 + glass.accent.b * 0.16, 0.70)
            : Qt.rgba(glass.spec.tint[0], glass.spec.tint[1], glass.spec.tint[2], glass.spec.tint[3])
        readonly property real rimAlpha: glass.spec.rimAlpha
        // Midnight's sheen and rim take the accent's colour.
        readonly property color sheenInk: glass.spec.tint === "accent" ? Qt.lighter(glass.accent, 1.5) : "white"
    }

    function shapePoints(w, h, r, n, inset) {
        w -= 2 * inset;
        h -= 2 * inset;
        r = Math.max(0, Math.min(r - inset, w / 2, h / 2));
        const steps = 14;
        const corners = [
            [w - r, r, -Math.PI / 2],
            [w - r, h - r, 0],
            [r, h - r, Math.PI / 2],
            [r, r, Math.PI]
        ];
        const power = 2 / Math.max(n, 0.5);
        const points = [];
        for (const corner of corners) {
            for (let i = 0; i <= steps; ++i) {
                const angle = corner[2] + (Math.PI / 2) * (i / steps);
                const c = Math.cos(angle);
                const s = Math.sin(angle);
                points.push(Qt.point(inset + corner[0] + r * Math.sign(c) * Math.pow(Math.abs(c), power),
                                     inset + corner[1] + r * Math.sign(s) * Math.pow(Math.abs(s), power)));
            }
        }
        points.push(points[0]);
        return points;
    }

    function sheenColor(alpha) {
        const ink = alpha < 0 ? Qt.rgba(0, 0, 0, 1) : look.sheenInk;
        return Qt.rgba(ink.r, ink.g, ink.b, Math.abs(alpha));
    }

    // A soft shadow under the quieter styles gives them some depth.
    Shape {
        id: shadowShape
        anchors.fill: parent
        visible: false
        preferredRendererType: Shape.CurveRenderer
        ShapePath {
            strokeWidth: -1
            fillColor: "black"
            PathPolyline { path: glass.outline }
        }
    }
    MultiEffect {
        visible: glass.spec.shadow === true
        source: shadowShape
        anchors.fill: shadowShape
        autoPaddingEnabled: true
        shadowEnabled: true
        shadowColor: "black"
        shadowOpacity: 0.45
        shadowBlur: 0.6
        shadowVerticalOffset: 2
        opacity: 0.5
    }

    Shape {
        anchors.fill: parent
        preferredRendererType: Shape.CurveRenderer

        // Base tint; Hyprland blurs what is behind it.
        ShapePath {
            strokeWidth: -1
            fillColor: glass.tint
            PathPolyline { path: glass.outline }
        }
    }

    Shape {
        anchors.fill: parent
        visible: glass.spec.sheen !== undefined
        preferredRendererType: Shape.CurveRenderer

        ShapePath {
            strokeWidth: -1
            fillGradient: LinearGradient {
                x1: 0; y1: 0
                x2: 0; y2: glass.height
                GradientStop { position: 0.0; color: glass.sheenColor(glass.spec.sheen ? glass.spec.sheen[0] : 0) }
                GradientStop { position: 0.45; color: glass.sheenColor(glass.spec.sheen ? glass.spec.sheen[1] : 0) }
                GradientStop { position: 1.0; color: glass.sheenColor(glass.spec.sheen ? glass.spec.sheen[2] : 0) }
            }
            PathPolyline { path: glass.outline }
        }
    }

    // Animated or textured surfaces, clipped to the glass.
    Decor {
        anchors.fill: parent
        style: glass.spec.decor === true ? glass.style : ""
        accent: glass.accent
        outline: glass.outline
    }

    // Liquid styles: a bright refraction band just inside the edge.
    Shape {
        id: band
        anchors.fill: parent
        visible: false
        layer.enabled: glass.spec.band === true
        preferredRendererType: Shape.CurveRenderer
        ShapePath {
            strokeWidth: -1
            fillRule: ShapePath.OddEvenFill
            fillGradient: LinearGradient {
                x1: 0; y1: 0
                x2: glass.width; y2: glass.height
                GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, 0.34) }
                GradientStop { position: 0.35; color: Qt.rgba(1, 1, 1, 0.06) }
                GradientStop { position: 0.7; color: Qt.rgba(1, 1, 1, 0.04) }
                GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, 0.22) }
            }
            PathPolyline { path: glass.outline }
            PathPolyline { path: glass.bandInner }
        }
    }
    MultiEffect {
        visible: glass.spec.band === true
        source: band
        anchors.fill: parent
        blurEnabled: true
        blurMax: 12
        blur: 0.7
        autoPaddingEnabled: false
    }

    // Rims.
    Shape {
        anchors.fill: parent
        visible: glass.spec.rim === "specular"
        preferredRendererType: Shape.CurveRenderer
        ShapePath {
            strokeWidth: -1
            fillRule: ShapePath.OddEvenFill
            fillGradient: LinearGradient {
                x1: 0; y1: 0
                x2: glass.width * 0.6; y2: glass.height * 1.4
                GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, 0.95) }
                GradientStop { position: 0.3; color: Qt.rgba(1, 1, 1, 0.18) }
                GradientStop { position: 0.65; color: Qt.rgba(1, 1, 1, 0.08) }
                GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, 0.6) }
            }
            PathPolyline { path: glass.outline }
            PathPolyline { path: glass.rimInner }
        }
    }
    Shape {
        anchors.fill: parent
        visible: glass.spec.rim === "hairline"
        preferredRendererType: Shape.CurveRenderer
        ShapePath {
            strokeWidth: -1
            fillRule: ShapePath.OddEvenFill
            fillGradient: LinearGradient {
                x1: 0; y1: 0
                x2: 0; y2: glass.height
                GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, 0.30) }
                GradientStop { position: 0.5; color: Qt.rgba(1, 1, 1, 0.06) }
                GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, 0.10) }
            }
            PathPolyline { path: glass.outline }
            PathPolyline { path: glass.rimInner }
        }
    }
    Shape {
        anchors.fill: parent
        visible: glass.spec.rim === "holo"
        preferredRendererType: Shape.CurveRenderer
        ShapePath {
            strokeWidth: -1
            fillRule: ShapePath.OddEvenFill
            fillGradient: ConicalGradient {
                centerX: glass.width / 2
                centerY: glass.height / 2
                NumberAnimation on angle {
                    from: 0; to: 360; duration: 9000
                    loops: Animation.Infinite
                    running: glass.spec.rim === "holo" && glass.visible
                }
                GradientStop { position: 0.0; color: "#7DD3FC" }
                GradientStop { position: 0.2; color: "#A78BFA" }
                GradientStop { position: 0.4; color: "#F0ABFC" }
                GradientStop { position: 0.6; color: "#FDE68A" }
                GradientStop { position: 0.8; color: "#5EEAD4" }
                GradientStop { position: 1.0; color: "#7DD3FC" }
            }
            PathPolyline { path: glass.outline }
            PathPolyline { path: glass.rimInner }
        }
    }

    // The edge: the plain rim, or the state colour the popup sets (hover,
    // hands-free, speaking) over any rim.
    Shape {
        anchors.fill: parent
        preferredRendererType: Shape.CurveRenderer
        visible: glass.spec.rim === "plain" || !Qt.colorEqual(glass.edge, glass.restingEdge)

        ShapePath {
            fillColor: "transparent"
            strokeColor: glass.edge
            strokeWidth: glass.edgeWidth
            PathPolyline { path: glass.outline }
        }
    }
}

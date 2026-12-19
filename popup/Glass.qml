import QtQuick
import QtQuick.Shapes

// A frosted-glass surface shaped as a rounded rectangle with superellipse
// ("squircle") corners. With `exponent` 2 and a corner radius of half the
// size, it is an exact circle, so the squircle morphs smoothly into a circle.
Item {
    id: glass

    property real radius: 26
    property real exponent: 4.5
    property color tint: Qt.rgba(0.07, 0.08, 0.11, 0.58)
    property color edge: Qt.rgba(1, 1, 1, 0.14)
    property real edgeWidth: 1

    readonly property var outline: shapePoints(width, height, radius, exponent)

    function shapePoints(w, h, r, n) {
        r = Math.max(0, Math.min(r, w / 2, h / 2));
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
                points.push(Qt.point(corner[0] + r * Math.sign(c) * Math.pow(Math.abs(c), power),
                                     corner[1] + r * Math.sign(s) * Math.pow(Math.abs(s), power)));
            }
        }
        points.push(points[0]);
        return points;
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

        // A soft top sheen sells the glass.
        ShapePath {
            strokeWidth: -1
            fillGradient: LinearGradient {
                x1: 0; y1: 0
                x2: 0; y2: glass.height
                GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, 0.13) }
                GradientStop { position: 0.45; color: Qt.rgba(1, 1, 1, 0.04) }
                GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, 0.02) }
            }
            PathPolyline { path: glass.outline }
        }

        ShapePath {
            fillColor: "transparent"
            strokeColor: glass.edge
            strokeWidth: glass.edgeWidth
            PathPolyline { path: glass.outline }
        }
    }
}

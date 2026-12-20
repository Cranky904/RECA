import QtQuick
import QtQuick.Effects
import QtQuick.Shapes

// RECA's spark (from reca.svg): a large four-point star and a small one.
// While RECA works, the large star breathes and turns slightly and the small
// one twinkles, both glowing in the accent colour (RECA blue by default).
Item {
    id: spark

    property bool running: false
    property color color: "#3B82F6"
    property color glow: "#60A5FA"

    // The stars occupy x 100–416, y 96–412 of the 512-unit artwork.
    readonly property real unit: Math.min(width, height) / 330

    Item {
        id: stars

        anchors.fill: parent
        visible: false

        Item {
            id: artwork

            width: 512
            height: 512
            x: spark.width / 2 - 258 * spark.unit
            y: spark.height / 2 - 254 * spark.unit
            transform: Scale { xScale: spark.unit; yScale: spark.unit }

            Shape {
                id: big

                width: 512
                height: 512
                preferredRendererType: Shape.CurveRenderer
                transform: [
                    Scale { id: bigScale; origin.x: 240; origin.y: 272; xScale: 0.86; yScale: 0.86 },
                    Rotation { id: bigTurn; origin.x: 240; origin.y: 272; angle: 0 }
                ]

                ShapePath {
                    strokeWidth: -1
                    fillColor: spark.color
                    PathSvg { path: "M240 132 Q256 256 380 272 Q256 288 240 412 Q224 288 100 272 Q224 256 240 132Z" }
                }
            }

            Shape {
                id: small

                width: 512
                height: 512
                preferredRendererType: Shape.CurveRenderer
                opacity: 0.35
                transform: Scale { id: smallScale; origin.x: 372; origin.y: 140; xScale: 0.5; yScale: 0.5 }

                ShapePath {
                    strokeWidth: -1
                    fillColor: Qt.lighter(spark.color, 1.25)
                    PathSvg { path: "M372 96 Q378 134 416 140 Q378 146 372 184 Q366 146 328 140 Q366 134 372 96Z" }
                }
            }
        }
    }

    MultiEffect {
        id: effect

        source: stars
        anchors.fill: stars
        shadowEnabled: true
        shadowColor: spark.glow
        shadowBlur: 0.9
        shadowOpacity: 0.55
        shadowHorizontalOffset: 0
        shadowVerticalOffset: 0
        autoPaddingEnabled: true
    }

    // The large star breathes and turns a little.
    SequentialAnimation {
        running: spark.running
        loops: Animation.Infinite
        alwaysRunToEnd: false

        ParallelAnimation {
            NumberAnimation { target: bigScale; properties: "xScale,yScale"; to: 1.04; duration: 520; easing.type: Easing.OutBack; easing.overshoot: 2.2 }
            NumberAnimation { target: bigTurn; property: "angle"; to: 9; duration: 520; easing.type: Easing.OutCubic }
            NumberAnimation { target: effect; property: "shadowOpacity"; to: 1.0; duration: 420; easing.type: Easing.OutQuad }
        }
        PauseAnimation { duration: 120 }
        ParallelAnimation {
            NumberAnimation { target: bigScale; properties: "xScale,yScale"; to: 0.82; duration: 760; easing.type: Easing.InOutSine }
            NumberAnimation { target: bigTurn; property: "angle"; to: 0; duration: 760; easing.type: Easing.InOutSine }
            NumberAnimation { target: effect; property: "shadowOpacity"; to: 0.45; duration: 760; easing.type: Easing.InOutSine }
        }
    }

    // The small star twinkles, a beat after the large one.
    SequentialAnimation {
        running: spark.running
        loops: Animation.Infinite

        PauseAnimation { duration: 380 }
        ParallelAnimation {
            NumberAnimation { target: smallScale; properties: "xScale,yScale"; to: 1.2; duration: 200; easing.type: Easing.OutQuad }
            NumberAnimation { target: small; property: "opacity"; to: 1.0; duration: 160 }
        }
        NumberAnimation { target: smallScale; properties: "xScale,yScale"; to: 0.95; duration: 180; easing.type: Easing.InOutQuad }
        PauseAnimation { duration: 260 }
        ParallelAnimation {
            NumberAnimation { target: smallScale; properties: "xScale,yScale"; to: 0.45; duration: 380; easing.type: Easing.InQuad }
            NumberAnimation { target: small; property: "opacity"; to: 0.3; duration: 380 }
        }
        PauseAnimation { duration: 20 }
    }
}

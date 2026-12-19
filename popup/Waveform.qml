import QtQuick

// A rolling loudness history: new levels enter on the right.
Item {
    id: waveform

    property real level: 0
    property bool active: false
    property color ink: "#E8EEF8"
    property int bars: 19
    property var history: []

    implicitWidth: bars * 5 - 2
    implicitHeight: 26

    function reset() {
        const values = [];
        for (let i = 0; i < bars; ++i)
            values.push(0);
        history = values;
    }

    Component.onCompleted: reset()
    onActiveChanged: if (active) reset()

    onLevelChanged: {
        if (!active)
            return;
        const values = history.slice(1);
        values.push(level);
        history = values;
    }

    Row {
        anchors.centerIn: parent
        spacing: 2

        Repeater {
            model: waveform.bars

            Rectangle {
                required property int index
                readonly property real value: waveform.history[index] ?? 0

                anchors.verticalCenter: parent.verticalCenter
                width: 3
                radius: 1.5
                height: 3 + value * (waveform.height - 3)
                color: waveform.ink
                // Older bars fade toward the left.
                opacity: 0.35 + 0.65 * (index / (waveform.bars - 1))

                Behavior on height { NumberAnimation { duration: 70; easing.type: Easing.OutQuad } }
            }
        }
    }
}

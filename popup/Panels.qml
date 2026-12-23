import QtQuick
import QtWebEngine

// Keeps one PanelWindow per panel id and routes the daemon's requests.
QtObject {
    id: root

    required property PanelHost host
    property var windows: ({})

    // A checklist or a note is still there the next time it's opened. Qt
    // would forget it with the last panel.
    property WebEngineProfile profile: WebEngineProfile {
        storageName: "reca-panels"
        offTheRecord: false
        persistentStoragePath: root.host.storagePath
        httpCacheType: WebEngineProfile.MemoryHttpCache
        persistentCookiesPolicy: WebEngineProfile.NoPersistentCookies
    }

    property Component panelComponent: Component {
        PanelWindow {
            profile: root.profile
        }
    }

    function forget(id, window) {
        if (root.windows[id] === window)
            delete root.windows[id];
        Qt.callLater(() => window.destroy());
    }

    property Connections requests: Connections {
        target: root.host

        function onShowRequested(id, title, hasHtml, html, width, height) {
            let window = root.windows[id];
            if (!window) {
                // The title identifies the window to the daemon until it is
                // placed; then it gets its real one.
                window = root.panelComponent.createObject(null, {
                    panelId: id,
                    host: root.host,
                    title: title,
                    width: width,
                    height: height
                });
                root.windows[id] = window;
                window.userClosed.connect(() => root.forget(id, window));
                window.visible = true;
            } else {
                window.width = width;
                window.height = height;
            }
            if (hasHtml)
                window.load(html);
        }

        function onTitleRequested(id, title) {
            const window = root.windows[id];
            if (window)
                window.title = title;
        }

        function onCloseRequested(id) {
            const window = root.windows[id];
            if (window) {
                window.closedByHost = true;
                window.visible = false;
                root.forget(id, window);
            }
        }
    }
}

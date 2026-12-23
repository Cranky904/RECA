import QtQuick
import QtWebEngine

// One floating panel: a transparent window filled by the agent's HTML.
// The page talks back through console messages that start with "\u0001reca "
// (see the bridge script the daemon adds to every page).
Window {
    id: panel

    property string panelId
    property PanelHost host
    property WebEngineProfile profile
    property bool closedByHost: false

    signal userClosed()

    color: "transparent"
    minimumWidth: 120
    minimumHeight: 60

    function load(html) {
        view.loadHtml(html, panel.host.homeUrl);
    }

    function report(event) {
        panel.host.emitEvent(panel.panelId, event);
    }

    WebEngineView {
        id: view

        anchors.fill: parent
        profile: panel.profile
        backgroundColor: "transparent"
        settings.localContentCanAccessFileUrls: true
        settings.localContentCanAccessRemoteUrls: true
        settings.focusOnNavigationEnabled: false
        settings.javascriptCanAccessClipboard: false

        onJavaScriptConsoleMessage: function(level, message, lineNumber, sourceID) {
            const prefix = "\u0001reca ";
            if (!message.startsWith(prefix))
                return;
            let event;
            try {
                event = JSON.parse(message.slice(prefix.length));
            } catch (error) {
                return;
            }
            if (event && typeof event === "object")
                panel.report(event);
        }

        // Links leave the panel for the browser instead of replacing it.
        onNavigationRequested: function(request) {
            const url = request.url.toString();
            if (request.navigationType === WebEngineNavigationRequest.LinkClickedNavigation
                    && /^https?:/.test(url)) {
                request.reject();
                panel.report({ event: "open", url: url });
            }
        }

        onNewWindowRequested: function(request) {
            panel.report({ event: "open", url: request.requestedUrl.toString() });
        }

        // No browser context menu in a panel.
        onContextMenuRequested: function(request) {
            request.accepted = true;
        }
    }

    onClosing: function(close) {
        if (!panel.closedByHost) {
            panel.report({ event: "closed" });
            panel.userClosed();
        }
    }
}

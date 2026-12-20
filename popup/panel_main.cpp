#include "panelhost.hpp"

#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQuickWindow>
#include <QtWebEngineQuick/qtwebenginequickglobal.h>

#include <cstdio>

int main(int argc, char* argv[])
{
    qputenv("QT_QPA_PLATFORM", "wayland");
    // Panels are small, so Chromium renders them in software and leaves the
    // GPU alone. On NVIDIA, QtWebEngine otherwise falls back to Vulkan.
    if (!qEnvironmentVariableIsSet("QTWEBENGINE_CHROMIUM_FLAGS"))
        qputenv("QTWEBENGINE_CHROMIUM_FLAGS", "--disable-gpu --disable-gpu-compositing");
    // Must happen before the application object exists.
    QtWebEngineQuick::initialize();
    QQuickWindow::setDefaultAlphaBuffer(true);

    QGuiApplication app(argc, argv);
    app.setApplicationName(QStringLiteral("reca-panel"));
    // The Wayland app id, which Hyprland's window rule matches.
    app.setDesktopFileName(QStringLiteral("reca-panel"));
    app.setQuitOnLastWindowClosed(false);

    PanelHost host;
    QQmlApplicationEngine engine;
    engine.setInitialProperties({ { QStringLiteral("host"), QVariant::fromValue(&host) } });
    QObject::connect(&engine, &QQmlApplicationEngine::objectCreationFailed, &app, [] {
        std::fputs("reca-panel: could not load the interface\n", stderr);
        QCoreApplication::exit(1);
    });
    engine.loadFromModule(QStringLiteral("RecaPanel"), QStringLiteral("Panels"));
    if (engine.rootObjects().isEmpty())
        return 1;
    return app.exec();
}

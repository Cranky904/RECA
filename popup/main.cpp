#include "bridge.hpp"

#include <LayerShellQt/Window>

#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQuickWindow>

#include <cstdio>

int main(int argc, char* argv[])
{
    // Layer-shell surfaces only exist on Wayland.
    qputenv("QT_QPA_PLATFORM", "wayland");
    QQuickWindow::setDefaultAlphaBuffer(true);

    QGuiApplication app(argc, argv);
    app.setApplicationName(QStringLiteral("reca-popup"));
    app.setQuitOnLastWindowClosed(false);

    Bridge bridge;
    QQmlApplicationEngine engine;
    engine.setInitialProperties({ { QStringLiteral("bridge"), QVariant::fromValue(&bridge) } });
    QObject::connect(&engine, &QQmlApplicationEngine::objectCreationFailed, &app, [] {
        std::fputs("reca-popup: could not load the interface\n", stderr);
        QCoreApplication::exit(1);
    });
    engine.loadFromModule(QStringLiteral("Reca"), QStringLiteral("Overlay"));
    if (engine.rootObjects().isEmpty())
        return 1;

    auto* window = qobject_cast<QQuickWindow*>(engine.rootObjects().constFirst());
    if (!window)
        return 1;
    bridge.setWindow(window);

    if (auto* layer = LayerShellQt::Window::get(window)) {
        layer->setLayer(LayerShellQt::Window::LayerOverlay);
        layer->setAnchors(LayerShellQt::Window::AnchorBottom);
        layer->setMargins({ 0, 0, 0, 24 });
        layer->setExclusiveZone(-1);
        layer->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityNone);
        layer->setActivateOnShow(false);
        layer->setWantsToBeOnActiveScreen(true);
        layer->setScope(QStringLiteral("reca"));
    }
    bridge.setInputRegion(0, 0, 0, 0);

    return app.exec();
}

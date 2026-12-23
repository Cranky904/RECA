#include "panelhost.hpp"

#include <QCoreApplication>
#include <QDir>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStandardPaths>
#include <QUrl>

#include <cerrno>
#include <cstdio>
#include <unistd.h>

PanelHost::PanelHost(QObject* parent)
    : QObject(parent)
    , notifier_(STDIN_FILENO, QSocketNotifier::Read)
    , homeUrl_(QUrl::fromLocalFile(QDir::homePath() + QLatin1Char('/')).toString())
    , storagePath_(QStandardPaths::writableLocation(QStandardPaths::GenericDataLocation)
                   + QStringLiteral("/reca/panels"))
{
    connect(&notifier_, &QSocketNotifier::activated, this, &PanelHost::readInput);
}

void PanelHost::readInput()
{
    char chunk[65536];
    const ssize_t count = ::read(STDIN_FILENO, chunk, sizeof chunk);
    if (count == 0 || (count < 0 && errno != EAGAIN && errno != EINTR)) {
        // The daemon went away; so do we.
        notifier_.setEnabled(false);
        QCoreApplication::quit();
        return;
    }
    if (count < 0)
        return;
    buffer_.append(chunk, count);
    qsizetype newline;
    while ((newline = buffer_.indexOf('\n')) >= 0) {
        const QByteArray line = buffer_.left(newline);
        buffer_.remove(0, newline + 1);
        if (!line.trimmed().isEmpty())
            handleLine(line);
    }
}

void PanelHost::handleLine(const QByteArray& line)
{
    const QJsonObject message = QJsonDocument::fromJson(line).object();
    const QString op = message.value(QStringLiteral("op")).toString();
    const QString id = message.value(QStringLiteral("id")).toString();
    if (id.isEmpty())
        return;
    if (op == QLatin1String("show")) {
        const QJsonValue html = message.value(QStringLiteral("html"));
        emit showRequested(id, message.value(QStringLiteral("title")).toString(), html.isString(),
                           html.toString(), message.value(QStringLiteral("width")).toInt(420),
                           message.value(QStringLiteral("height")).toInt(300));
    } else if (op == QLatin1String("title")) {
        emit titleRequested(id, message.value(QStringLiteral("title")).toString());
    } else if (op == QLatin1String("close")) {
        emit closeRequested(id);
    }
}

void PanelHost::emitEvent(const QString& id, const QVariantMap& event)
{
    QJsonObject object = QJsonObject::fromVariantMap(event);
    object.insert(QStringLiteral("id"), id);
    QByteArray line = QJsonDocument(object).toJson(QJsonDocument::Compact);
    line.append('\n');
    std::fwrite(line.constData(), 1, line.size(), stdout);
    std::fflush(stdout);
}

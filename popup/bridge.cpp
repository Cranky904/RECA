#include "bridge.hpp"

#include <QCoreApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegion>

#include <cerrno>
#include <cstdio>
#include <unistd.h>

Bridge::Bridge(QObject* parent)
    : QObject(parent)
    , notifier_(STDIN_FILENO, QSocketNotifier::Read)
{
    connect(&notifier_, &QSocketNotifier::activated, this, &Bridge::readInput);
}

void Bridge::readInput()
{
    char chunk[4096];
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

void Bridge::handleLine(const QByteArray& line)
{
    const QJsonObject message = QJsonDocument::fromJson(line).object();
    if (message.contains(QStringLiteral("level"))) {
        level_ = qBound(0.0, message.value(QStringLiteral("level")).toDouble(), 1.0);
        emit levelChanged();
        return;
    }
    if (message.contains(QStringLiteral("activity"))) {
        const QString activity = message.value(QStringLiteral("activity")).toString();
        if (activity != activity_) {
            activity_ = activity;
            emit activityChanged();
        }
        return;
    }
    if (message.contains(QStringLiteral("state"))) {
        state_ = message.value(QStringLiteral("state")).toString();
        text_ = message.value(QStringLiteral("text")).toString();
        handsFree_ = message.value(QStringLiteral("handsFree")).toBool();
        emit stateChanged();
    }
}

void Bridge::setInputRegion(qreal x, qreal y, qreal width, qreal height)
{
    if (!window_)
        return;
    if (width <= 0 || height <= 0) {
        // An empty QRegion would mean "no mask" (all input); a region outside
        // the surface means no input at all.
        window_->setMask(QRegion(-10, -10, 1, 1));
        return;
    }
    window_->setMask(QRegion(qRound(x), qRound(y), qRound(width), qRound(height)));
}

void Bridge::dismiss()
{
    std::fputs("{\"event\":\"dismiss\"}\n", stdout);
    std::fflush(stdout);
}

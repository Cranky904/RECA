#pragma once

// reca-panel shows the agent's floating panels. The RECA daemon writes one
// JSON object per line to stdin:
//   {"op":"show","id":…,"title":…,"html":…|null,"width":…,"height":…}
//   {"op":"title","id":…,"title":…}
//   {"op":"close","id":…}
// and reads events from stdout: {"id":…,"event":"action"|"reply"|"close"|"closed"|"open",…}.

#include <QObject>
#include <QSocketNotifier>
#include <QString>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

class PanelHost : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("Provided by reca-panel")
    Q_PROPERTY(QString homeUrl READ homeUrl CONSTANT)
    Q_PROPERTY(QString storagePath READ storagePath CONSTANT)

public:
    explicit PanelHost(QObject* parent = nullptr);

    QString homeUrl() const { return homeUrl_; }

    // Where what panels remember (localStorage) is kept.
    QString storagePath() const { return storagePath_; }

    // Reports something that happened in a panel to the daemon.
    Q_INVOKABLE void emitEvent(const QString& id, const QVariantMap& event);

signals:
    void showRequested(const QString& id, const QString& title, bool hasHtml, const QString& html,
                       int width, int height);
    void titleRequested(const QString& id, const QString& title);
    void closeRequested(const QString& id);

private:
    void readInput();
    void handleLine(const QByteArray& line);

    QSocketNotifier notifier_;
    QByteArray buffer_;
    QString homeUrl_;
    QString storagePath_;
};

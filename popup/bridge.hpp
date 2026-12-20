#pragma once

// The popup is a pure view. The RECA daemon writes one JSON object per line
// to stdin ({"state": …, "text": …, "handsFree": …}, {"level": 0.4} or
// {"activity": "web"}) and
// reads {"event": "dismiss"} lines from stdout.

#include <QObject>
#include <QtQml/qqmlregistration.h>
#include <QSocketNotifier>
#include <QColor>
#include <QString>
#include <QWindow>

class Bridge : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("Provided by the daemon bridge")
    Q_PROPERTY(QString state READ state NOTIFY stateChanged)
    Q_PROPERTY(QString text READ text NOTIFY stateChanged)
    Q_PROPERTY(bool handsFree READ handsFree NOTIFY stateChanged)
    Q_PROPERTY(qreal level READ level NOTIFY levelChanged)
    Q_PROPERTY(QString activity READ activity NOTIFY activityChanged)
    // Appearance, fixed for the process (`--surface`, `--accent`); RECA
    // restarts the popup when they change.
    Q_PROPERTY(QString style READ style CONSTANT)
    Q_PROPERTY(QColor accent READ accent CONSTANT)

public:
    explicit Bridge(QObject* parent = nullptr);

    QString state() const { return state_; }
    QString text() const { return text_; }
    bool handsFree() const { return handsFree_; }
    qreal level() const { return level_; }
    QString activity() const { return activity_; }
    QString style() const { return style_; }
    QColor accent() const { return accent_; }
    void setAppearance(const QString& style, const QColor& accent)
    {
        style_ = style;
        accent_ = accent;
    }

    void setWindow(QWindow* window) { window_ = window; }

    // Clicks are accepted only inside this rectangle (window coordinates).
    // An empty rectangle makes the whole popup click-through.
    Q_INVOKABLE void setInputRegion(qreal x, qreal y, qreal width, qreal height);
    Q_INVOKABLE void dismiss();

signals:
    void stateChanged();
    void levelChanged();
    void activityChanged();

private:
    void readInput();
    void handleLine(const QByteArray& line);

    QSocketNotifier notifier_;
    QByteArray buffer_;
    QWindow* window_ = nullptr;
    QString state_ = QStringLiteral("hidden");
    QString text_;
    bool handsFree_ = false;
    qreal level_ = 0;
    QString activity_;
    QString style_ = QStringLiteral("classic");
    QColor accent_ = QColor(0x3B, 0x82, 0xF6);
};

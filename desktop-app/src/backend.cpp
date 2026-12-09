#include "backend.h"

#include <QDir>
#include <QEventLoopLocker>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QProcess>
#include <QVariantMap>

Backend::Backend(const QString &stateDir,
                 const QString &koherentBin,
                 const QString &actorOverride,
                 QObject *parent)
    : QObject(parent),
      m_stateDir(stateDir.isEmpty() ? QDir::homePath() + "/.local/share/koherent" : stateDir),
      m_koherentBin(koherentBin.isEmpty() ? QDir::homePath() + "/.local/bin/koherent" : koherentBin) {
    if (!actorOverride.isEmpty()) {
        m_actorId = actorOverride;
    } else {
        const QString envActor = qEnvironmentVariable("KOHERENT_ACTOR").trimmed();
        const QString envUser = qEnvironmentVariable("USER").trimmed();
        m_actorId = !envActor.isEmpty() ? envActor : (envUser == "solveig" ? "solveig" : "pierre-emil");
    }

    // Event-driven reload on state file changes; single-shot debounce coalesces atomic writes.
    m_debounce.setSingleShot(true);
    m_debounce.setInterval(60);
    connect(&m_watcher, &QFileSystemWatcher::fileChanged, this, [this] { m_debounce.start(); });
    connect(&m_watcher, &QFileSystemWatcher::directoryChanged, this, [this] { m_debounce.start(); });
    connect(&m_debounce, &QTimer::timeout, this, &Backend::refresh);

    refresh();
}

void Backend::armWatcher() {
    const QStringList watched = m_watcher.files() + m_watcher.directories();
    if (!watched.isEmpty())
        m_watcher.removePaths(watched);

    QString dir = m_stateDir;
    while (!QFileInfo::exists(dir) && dir != "/")
        dir = QFileInfo(dir).absolutePath();
    m_watcher.addPath(dir);

    const QString summaryPath = m_stateDir + "/bar-" + m_actorId + ".json";
    if (QFileInfo::exists(summaryPath))
        m_watcher.addPath(summaryPath);
}

void Backend::refresh() {
    armWatcher();
    loadSummaryFile();
    fetchCasesAsync();
}

void Backend::loadSummaryFile() {
    const QString summaryPath = m_stateDir + "/bar-" + m_actorId + ".json";
    QFile file(summaryPath);
    if (!file.open(QIODevice::ReadOnly))
        return;

    const QJsonObject obj = QJsonDocument::fromJson(file.readAll()).object();
    if (obj.isEmpty())
        return;

    const QJsonObject nowObj = obj.value("now_case").toObject();
    m_nowId = nowObj.value("id").toString();
    m_nowTitle = nowObj.value("title").toString();
    m_openCount = obj.value("open_cases_count").toInt();

    QVariantList tasks;
    for (const QJsonValue &val : obj.value("now_case_tasks").toArray()) {
        const QJsonObject t = val.toObject();
        QVariantMap item;
        item.insert("id", t.value("id").toString());
        item.insert("title", t.value("title").toString());
        item.insert("done", t.value("done").toBool());
        tasks.append(item);
    }
    m_nowTasks = tasks;

    const QJsonArray gates = obj.value("human_gates").toArray();
    m_gateCount = gates.size();
    if (!gates.isEmpty()) {
        const QJsonObject g = gates.first().toObject();
        m_firstGateId = g.value("id").toString();
        const QString prompt = g.value("gate_prompt").toString();
        m_firstGatePrompt = g.value("title").toString()
                            + (prompt.isEmpty() ? QString() : QString(" — ") + prompt);
    } else {
        m_firstGateId.clear();
        m_firstGatePrompt.clear();
    }

    const QJsonObject docs = obj.value("doc_health").toObject();
    m_freshDocs = docs.value("fresh").toInt();
    m_staleDocs = docs.value("stale").toInt() + docs.value("missing").toInt();

    emit stateChanged();
}

void Backend::fetchCasesAsync() {
    if (!QFileInfo(m_koherentBin).isExecutable())
        return;

    auto *proc = new QProcess(this);
    const QString dbPath = m_stateDir + "/koherent.db";
    QStringList args{"--db", dbPath, "--actor", m_actorId, "--json", "cases"};

    connect(proc, &QProcess::finished, this, [this, proc](int code, QProcess::ExitStatus status) {
        if (status == QProcess::NormalExit && code == 0) {
            const QJsonArray arr = QJsonDocument::fromJson(proc->readAllStandardOutput()).array();
            QVariantList parsed;
            for (const QJsonValue &v : arr) {
                const QJsonObject c = v.toObject();
                if (c.value("status").toString() == "parked")
                    continue;
                QVariantMap row;
                row.insert("id", c.value("id").toString());
                row.insert("title", c.value("title").toString());
                row.insert("status", c.value("status").toString());
                row.insert("priority", c.value("priority").toString());
                row.insert("assignee", c.value("assignee_id").toString());
                row.insert("isNow", c.value("is_now").toBool());
                row.insert("body", c.value("body_md").toString().trimmed());
                parsed.append(row);
            }
            m_cases = parsed;
            if (m_selectedIndex >= m_cases.size())
                m_selectedIndex = qMax(0, static_cast<int>(m_cases.size()) - 1);
            emit casesChanged();
            emit selectionChanged();
        }
        proc->deleteLater();
    });

    proc->start(m_koherentBin, args);
}

void Backend::runCommandAsync(const QStringList &subArgs) {
    if (!QFileInfo(m_koherentBin).isExecutable()) {
        m_errorText = m_koherentBin;
        emit errorChanged();
        return;
    }

    auto *locker = new QEventLoopLocker();
    auto *proc = new QProcess(this);
    const QString dbPath = m_stateDir + "/koherent.db";
    QStringList fullArgs{"--db", dbPath, "--actor", m_actorId, "--json"};
    fullArgs.append(subArgs);

    connect(proc, &QProcess::finished, this, [this, proc, locker](int code, QProcess::ExitStatus) {
        if (code != 0) {
            m_errorText = QString::fromUtf8(proc->readAllStandardError()).trimmed();
            emit errorChanged();
        } else if (!m_errorText.isEmpty()) {
            m_errorText.clear();
            emit errorChanged();
        }
        refresh();
        delete locker;
        proc->deleteLater();
    });

    proc->start(m_koherentBin, fullArgs);
}

void Backend::setSelectedIndex(int index) {
    const int clamped = m_cases.isEmpty() ? 0 : qBound(0, index, static_cast<int>(m_cases.size()) - 1);
    if (clamped == m_selectedIndex)
        return;
    m_selectedIndex = clamped;
    emit selectionChanged();
}

static QVariantMap mapAt(const QVariantList &list, int idx) {
    if (idx < 0 || idx >= list.size())
        return {};
    return list.at(idx).toMap();
}

QString Backend::selectedId() const { return mapAt(m_cases, m_selectedIndex).value("id").toString(); }
QString Backend::selectedTitle() const { return mapAt(m_cases, m_selectedIndex).value("title").toString(); }
QString Backend::selectedStatus() const { return mapAt(m_cases, m_selectedIndex).value("status").toString(); }
QString Backend::selectedPriority() const { return mapAt(m_cases, m_selectedIndex).value("priority").toString(); }
QString Backend::selectedAssignee() const { return mapAt(m_cases, m_selectedIndex).value("assignee").toString(); }
QString Backend::selectedBody() const { return mapAt(m_cases, m_selectedIndex).value("body").toString(); }

void Backend::focusSelectedNow() {
    const QString id = selectedId();
    if (!id.isEmpty())
        runCommandAsync({"now", id});
}

void Backend::createCase(const QString &title) {
    const QString clean = title.trimmed();
    if (!clean.isEmpty())
        runCommandAsync({"add", clean, "--priority", "high"});
}

void Backend::handSelectedToHermes() {
    const QString id = selectedId();
    if (!id.isEmpty())
        runCommandAsync({"resolve-gate", id, "--decision", "Handed to Hermes from Omarchy App", "--next-assignee", "hermes"});
}

void Backend::completeSelectedCase() {
    const QString id = selectedId();
    if (!id.isEmpty())
        runCommandAsync({"close", id, "--outcome", "Completed in Omarchy App"});
}

void Backend::toggleTask(const QString &taskId) {
    if (!taskId.isEmpty())
        runCommandAsync({"task", "toggle", taskId});
}

void Backend::approveFirstGate() {
    if (!m_firstGateId.isEmpty())
        runCommandAsync({"resolve-gate", m_firstGateId, "--decision", "Approved in Omarchy App", "--next-assignee", "hermes"});
}

void Backend::runOodaScan() {
    runCommandAsync({"ooda", "scan"});
}

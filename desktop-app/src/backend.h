#pragma once

#include <QFileSystemWatcher>
#include <QObject>
#include <QTimer>
#include <QVariantList>

class Backend : public QObject {
    Q_OBJECT
    Q_PROPERTY(QString actorId READ actorId NOTIFY stateChanged)
    Q_PROPERTY(QString nowId READ nowId NOTIFY stateChanged)
    Q_PROPERTY(QString nowTitle READ nowTitle NOTIFY stateChanged)
    Q_PROPERTY(int openCount READ openCount NOTIFY stateChanged)
    Q_PROPERTY(int gateCount READ gateCount NOTIFY stateChanged)
    Q_PROPERTY(QString firstGateId READ firstGateId NOTIFY stateChanged)
    Q_PROPERTY(QString firstGatePrompt READ firstGatePrompt NOTIFY stateChanged)
    Q_PROPERTY(int freshDocs READ freshDocs NOTIFY stateChanged)
    Q_PROPERTY(int staleDocs READ staleDocs NOTIFY stateChanged)
    Q_PROPERTY(QVariantList nowTasks READ nowTasks NOTIFY stateChanged)
    Q_PROPERTY(QVariantList cases READ cases NOTIFY casesChanged)
    Q_PROPERTY(int selectedIndex READ selectedIndex WRITE setSelectedIndex NOTIFY selectionChanged)
    Q_PROPERTY(QString selectedId READ selectedId NOTIFY selectionChanged)
    Q_PROPERTY(QString selectedTitle READ selectedTitle NOTIFY selectionChanged)
    Q_PROPERTY(QString selectedStatus READ selectedStatus NOTIFY selectionChanged)
    Q_PROPERTY(QString selectedPriority READ selectedPriority NOTIFY selectionChanged)
    Q_PROPERTY(QString selectedAssignee READ selectedAssignee NOTIFY selectionChanged)
    Q_PROPERTY(QString selectedBody READ selectedBody NOTIFY selectionChanged)
    Q_PROPERTY(QString errorText READ errorText NOTIFY errorChanged)

public:
    explicit Backend(const QString &stateDir = QString(),
                     const QString &koherentBin = QString(),
                     const QString &actorOverride = QString(),
                     QObject *parent = nullptr);

    QString actorId() const { return m_actorId; }
    QString nowId() const { return m_nowId; }
    QString nowTitle() const { return m_nowTitle; }
    int openCount() const { return m_openCount; }
    int gateCount() const { return m_gateCount; }
    QString firstGateId() const { return m_firstGateId; }
    QString firstGatePrompt() const { return m_firstGatePrompt; }
    int freshDocs() const { return m_freshDocs; }
    int staleDocs() const { return m_staleDocs; }
    QVariantList nowTasks() const { return m_nowTasks; }
    QVariantList cases() const { return m_cases; }
    int selectedIndex() const { return m_selectedIndex; }
    void setSelectedIndex(int index);

    QString selectedId() const;
    QString selectedTitle() const;
    QString selectedStatus() const;
    QString selectedPriority() const;
    QString selectedAssignee() const;
    QString selectedBody() const;
    QString errorText() const { return m_errorText; }

    Q_INVOKABLE void refresh();
    Q_INVOKABLE void focusSelectedNow();
    Q_INVOKABLE void createCase(const QString &title);
    Q_INVOKABLE void handSelectedToHermes();
    Q_INVOKABLE void completeSelectedCase();
    Q_INVOKABLE void toggleTask(const QString &taskId);
    Q_INVOKABLE void approveFirstGate();
    Q_INVOKABLE void runOodaScan();

signals:
    void stateChanged();
    void casesChanged();
    void selectionChanged();
    void errorChanged();

private:
    void armWatcher();
    void loadSummaryFile();
    void fetchCasesAsync();
    void runCommandAsync(const QStringList &args);

    QString m_stateDir;
    QString m_koherentBin;
    QString m_actorId;
    QFileSystemWatcher m_watcher;
    QTimer m_debounce;

    QString m_nowId;
    QString m_nowTitle;
    int m_openCount = 0;
    int m_gateCount = 0;
    QString m_firstGateId;
    QString m_firstGatePrompt;
    int m_freshDocs = 0;
    int m_staleDocs = 0;
    QVariantList m_nowTasks;
    QVariantList m_cases;
    int m_selectedIndex = 0;
    QString m_errorText;
};

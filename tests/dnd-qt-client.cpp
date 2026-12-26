// Two separate Qt Wayland processes exercise the standard data-device
// protocol. No injected Qt event, custom compositor/client hook or real file.
#include <QtWidgets/QApplication>
#include <QtWidgets/QWidget>
#include <QtGui/QDrag>
#include <QtGui/QMouseEvent>
#include <QtGui/QDragEnterEvent>
#include <QtGui/QDropEvent>
#include <QtCore/QMimeData>
#include <QtCore/QUrl>
#include <QtCore/QFile>
#include <QtCore/QFileInfo>
#include <QtCore/QElapsedTimer>
#include <QtCore/QThread>
#include <sys/stat.h>
#include <unistd.h>
#include <cstdio>
#include <utility>

class Client final : public QWidget {
    bool source;
    QString path, destination, staleGate;
    QPoint pressed;
    bool dragging=false;
    Qt::DropAction action;
    static void say(const char* text,int value=0) {
        std::printf("%s %d\n",text,value);std::fflush(stdout);
    }
    bool waitStaleGate() {
        if(staleGate.isEmpty())return true;
        // The fixture owns this unique private directory. Block the Qt
        // event loop deliberately just before native exec, so the driver
        // can retire the physical compositor button before handing back
        // this exact pending client request. No sleep decides ordering.
        const QFileInfo info(staleGate);
        struct stat st{};
        if(!info.isDir()||info.isSymLink()||info.canonicalFilePath()!=staleGate||
           !staleGate.startsWith(QFileInfo(path).absolutePath()+"/")||
           ::lstat(QFile::encodeName(staleGate).constData(),&st)!=0||st.st_uid!=::getuid()||
           (st.st_mode&0777)!=0700)return false;
        QFile ready(staleGate+"/ready");
        const QByteArray signal("start-queued\n");
        if(!ready.open(QIODevice::WriteOnly|QIODevice::NewOnly)||ready.write(signal)!=signal.size()||!ready.flush())return false;
        ready.close();say("GATE");
        const auto released=staleGate+"/released";
        QElapsedTimer elapsed;elapsed.start();
        while(!QFileInfo::exists(released)&&elapsed.elapsed()<8000)QThread::msleep(5);
        const QFileInfo confirmation(released);
        QFile grant(released);
        return confirmation.isFile()&&!confirmation.isSymLink()&&grant.open(QIODevice::ReadOnly)&&
            grant.read(64)=="button-released\n"&&grant.atEnd();
    }
protected:
    void mousePressEvent(QMouseEvent* e) override {
        if(source && e->button()==Qt::LeftButton) {
            pressed=e->position().toPoint();say("PRESS");e->accept();
        }
    }
    void mouseMoveEvent(QMouseEvent* e) override {
        if(!source || dragging || !(e->buttons()&Qt::LeftButton)
           || (e->position().toPoint()-pressed).manhattanLength()<QApplication::startDragDistance()) return;
        dragging=true;
        auto* mime=new QMimeData;
        mime->setUrls({QUrl::fromLocalFile(path)});
        auto* drag=new QDrag(this);drag->setMimeData(mime);
        QPixmap icon(24,24);icon.fill(Qt::blue);drag->setPixmap(icon);
        if(!waitStaleGate()){say("GATE_FAILED");QCoreApplication::exit(3);return;}
        say("START");
        const auto result=drag->exec(Qt::CopyAction|Qt::MoveAction, action);
        say("RESULT",int(result));dragging=false;
    }
    void dragEnterEvent(QDragEnterEvent* e) override {
        if(!source && e->mimeData()->hasUrls()) {
            e->setDropAction(action);e->accept();say("ENTER",int(action));
        }
    }
    void dragMoveEvent(QDragMoveEvent* e) override {
        if(!source && e->mimeData()->hasUrls()) {
            e->setDropAction(action);e->accept();
        }
    }
    void dropEvent(QDropEvent* e) override {
        if(source || e->mimeData()->urls()!=QList<QUrl>{QUrl::fromLocalFile(path)}) {
            e->ignore();say("BAD_DROP");return;
        }
        // Read the actual received URI. Existing ordinary cases verify
        // their original literal bytes. Workspace cases use a separate
        // disposable output and compare their unique bytes in Python.
        QFile file(e->mimeData()->urls().front().toLocalFile());
        if(!file.open(QIODevice::ReadOnly)) {e->ignore();say("BAD_DROP");return;}
        const auto bytes=file.read(4097);
        if(!file.atEnd()||bytes.size()>4096||
           (destination.isEmpty()&&bytes!="private dnd fixture\n")) {
            e->ignore();say("BAD_DROP");return;
        }
        if(!destination.isEmpty()){
            QFile out(destination);
            if(!out.open(QIODevice::WriteOnly|QIODevice::NewOnly)||out.write(bytes)!=bytes.size()||!out.flush()){
                e->ignore();say("BAD_DROP");return;
            }
        }
        e->setDropAction(action);e->accept();say("DROP",int(action));
    }
public:
    Client(bool s, QString p,Qt::DropAction a,QString out={},QString gate={}):
        source(s),path(std::move(p)),destination(std::move(out)),staleGate(std::move(gate)),action(a) {
        setAcceptDrops(!source);
        setWindowTitle(source?"Synthetic drag source":"Synthetic drop target");
        resize(320,220);
    }
};
int main(int argc,char** argv) {
    QApplication app(argc,argv);
    if((argc!=4&&argc!=5) || app.platformName()!="wayland") return 2;
    const auto source=QString::fromLocal8Bit(argv[1])=="source";
    const bool stale=qEnvironmentVariable("MYWM_DND_TEST_STALE_START_ONLY")=="1";
    if(argc==5&&((source&&!stale)||(!source&&qEnvironmentVariable("MYWM_DND_TEST_WORKSPACE_ONLY")!="1")))return 2;
    if(stale&&source&&argc!=5)return 2;
    Client widget(source,QString::fromLocal8Bit(argv[2]),
                  QString::fromLocal8Bit(argv[3])=="move"?Qt::MoveAction:Qt::CopyAction,
                  argc==5&&!source?QString::fromLocal8Bit(argv[4]):QString(),
                  argc==5&&source?QString::fromLocal8Bit(argv[4]):QString());
    widget.show();
    std::printf("READY 0\n");std::fflush(stdout);
    return app.exec();
}

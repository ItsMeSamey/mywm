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
#include <cstdio>
#include <utility>

class Client final : public QWidget {
    bool source;
    QString path;
    QPoint pressed;
    bool dragging=false;
    Qt::DropAction action;
    static void say(const char* text,int value=0) {
        std::printf("%s %d\n",text,value);std::fflush(stdout);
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
        QFile file(path);
        if(!file.open(QIODevice::ReadOnly) || file.readAll()!="private dnd fixture\n") {
            e->ignore();say("BAD_DROP");return;
        }
        e->setDropAction(action);e->accept();say("DROP",int(action));
    }
public:
    Client(bool s, QString p,Qt::DropAction a):source(s),path(std::move(p)),action(a) {
        setAcceptDrops(!source);
        setWindowTitle(source?"Synthetic drag source":"Synthetic drop target");
        resize(320,220);
    }
};
int main(int argc,char** argv) {
    QApplication app(argc,argv);
    if(argc!=4 || app.platformName()!="wayland") return 2;
    Client widget(QString::fromLocal8Bit(argv[1])=="source",QString::fromLocal8Bit(argv[2]),
                  QString::fromLocal8Bit(argv[3])=="move"?Qt::MoveAction:Qt::CopyAction);
    widget.show();
    std::printf("READY 0\n");std::fflush(stdout);
    return app.exec();
}

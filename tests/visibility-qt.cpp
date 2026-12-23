// Actual Qt Wayland shell adapter, no private ABI. Report exposure separately
// from focus/visibility so a compositor hint cannot be mistaken for focus.
#include <QApplication>
#include <QWidget>
#include <QWindow>
#include <QBackingStore>
#include <QTimer>
#include <QPaintEvent>
#include <QPainter>
#include <cstdio>
struct Probe : QWidget {
    int paints=0, exposes=0;
    bool trimmed=false;
    void trimProbe() {
        if(!qEnvironmentVariableIsSet("MYWM_TEST_QT_TRIM"))return;
        auto *wh=windowHandle();auto *store=backingStore();
        if(!wh||!store)return;
        if(!wh->isExposed()&&!trimmed){
            // Synthetic test only. Public resize; do not paint, attach a
            // replacement, unmap or call private platform APIs while hidden.
            store->resize(QSize(0,0));trimmed=true;report("TRIM");
        }else if(wh->isExposed()&&trimmed){
            store->resize(size());trimmed=false;update();report("REBUILD");
        }
    }
    void paintEvent(QPaintEvent*) override {
        ++paints;QPainter p(this);p.fillRect(rect(),QColor("#3355dd"));
    }
    bool eventFilter(QObject*o,QEvent*e) override {
        if(e->type()==QEvent::Expose){
            ++exposes;report("EXPOSE");
        }
        return QWidget::eventFilter(o,e);
    }
    void report(const char*tag) {
        auto*w=windowHandle();if(!w)return;
        std::printf("%s %d %d %d %d %d\n",tag,w->isExposed(),w->isActive(),isVisible(),paints,exposes);
        std::fflush(stdout);
    }
};
int main(int argc,char**argv) {
    QApplication app(argc,argv);Probe w;w.setWindowTitle("visibility-qt");
    w.resize(300,200);w.show();w.windowHandle()->installEventFilter(&w);
    QTimer timer;timer.setInterval(120);QObject::connect(&timer,&QTimer::timeout,&w,[&]{
        w.trimProbe();w.report("QT");
        // An update is deliberately requested while hidden. Observe whether
        // Qt delivers paint/exposure, rather than treating active as exposed.
        w.update();
    });timer.start();
    QTimer::singleShot(20000,&app,&QCoreApplication::quit);return app.exec();
}

// Two independent official Qt Wayland clients, real context menu ownership.
#include <QApplication>
#include <QWidget>
#include <QMenu>
#include <QContextMenuEvent>
#include <QEvent>
#include <QKeyEvent>
#include <cstdio>
class Window final:public QWidget{
    QMenu menu{this};
    static void say(const char* text){std::puts(text);std::fflush(stdout);}
public:
    Window(){
        menu.addAction("Private synthetic action");
        connect(&menu,&QMenu::aboutToShow,this,[]{say("MENU_SHOW");});
        connect(&menu,&QMenu::aboutToHide,this,[]{say("MENU_HIDE");});
        setWindowTitle("Independent Qt context fixture");resize(320,220);setFocusPolicy(Qt::StrongFocus);
    }
protected:
    void contextMenuEvent(QContextMenuEvent* event) override{
        menu.popup(event->globalPos());event->accept();
    }
    bool event(QEvent* event) override{
        if(event->type()==QEvent::WindowActivate)say("ACTIVATE");
        if(event->type()==QEvent::WindowDeactivate)say("DEACTIVATE");
        return QWidget::event(event);
    }
};
int main(int argc,char**argv){
    QApplication app(argc,argv);
    if(app.platformName()!="wayland")return 2;
    Window window;window.show();std::puts("READY");std::fflush(stdout);
    return app.exec();
}

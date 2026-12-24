// Real Qt tray client; no custom D-Bus implementation. Isolated fixture only.
#include <QApplication>
#include <QSystemTrayIcon>
#include <QTimer>
#include <QPixmap>
int main(int argc,char**argv){
    QApplication app(argc,argv);
    app.setApplicationName("MyWM synthetic background");
    app.setApplicationDisplayName("MyWM synthetic background");
    QPixmap square(16,16);square.fill(Qt::blue);
    QSystemTrayIcon tray{QIcon(square)};
    tray.setToolTip("Synthetic tray fixture");
    tray.show();
    QTimer::singleShot(5000,&app,&QApplication::quit);
    return app.exec();
}

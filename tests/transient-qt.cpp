#include <QApplication>
#include <QDialog>
#include <QFileDialog>
#include <QLabel>
#include <QMainWindow>
#include <QPushButton>
#include <QVBoxLayout>
#include <QTimer>
#include <cstdio>
int main(int argc,char**argv){
    QApplication app(argc,argv);
    QMainWindow parent;
    parent.setWindowTitle("MyWM Qt parent fixture");
    parent.resize(500,340);
    parent.show();
    QDialog dialog(&parent);
    dialog.setWindowTitle("MyWM Qt natural dialog fixture");
    dialog.setWindowModality(Qt::WindowModal);
    auto *layout=new QVBoxLayout(&dialog);
    layout->addWidget(new QLabel("Choose a file", &dialog));
    layout->addWidget(new QPushButton("Open", &dialog));
    dialog.resize(336,192);
    QTimer::singleShot(300,&dialog,[&]{dialog.show();});
    QTimer::singleShot(900,&dialog,[&]{fprintf(stdout,"QT_READY %d %d\n",dialog.width(),dialog.height());fflush(stdout);});
    QFileDialog chooser(&parent, QStringLiteral("MyWM Qt file chooser fixture"));
    chooser.setOption(QFileDialog::DontUseNativeDialog,true);
    chooser.setWindowModality(Qt::WindowModal);
    chooser.resize(620,420);
    QTimer::singleShot(1500,&dialog,[&]{dialog.hide();chooser.show();});
    QTimer::singleShot(2400,&chooser,[&]{fprintf(stdout,"QT_FILE_READY %d %d\n",chooser.width(),chooser.height());fflush(stdout);});
    QTimer::singleShot(10000,&app,&QCoreApplication::quit);
    return app.exec();
}

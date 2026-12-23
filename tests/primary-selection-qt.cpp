#include <QApplication>
#include <QClipboard>
#include <QWidget>
#include <QLineEdit>
#include <QMouseEvent>
#include <QTimer>
#include <cstdio>
class Sender:public QWidget {
 public:Sender(){setWindowTitle("Primary fixture sender");resize(300,180);}
 void mousePressEvent(QMouseEvent*)override{
   QTimer::singleShot(20,this,[]{
     auto*c=QApplication::clipboard();
     if(!c->supportsSelection())QCoreApplication::exit(8);
     c->setText("qt-standard",QClipboard::Clipboard);
     c->setText("qt-primary",QClipboard::Selection);
     puts("QT_SEEDED");fflush(stdout);
   });
 }
};
class Receiver:public QLineEdit {
 public:Receiver(){setWindowTitle("Primary fixture receiver");resize(300,180);}
 void mouseReleaseEvent(QMouseEvent*e)override{
   QLineEdit::mouseReleaseEvent(e);
   if(e->button()==Qt::MiddleButton)
     QTimer::singleShot(100,this,[this]{
       auto*c=QApplication::clipboard();
       printf("QT_PASTED %d %s %s\n",int(c->supportsSelection()),qPrintable(text()),qPrintable(c->text(QClipboard::Clipboard)));fflush(stdout);
     });
 }
};
int main(int argc,char**argv){
 QApplication app(argc,argv);
 if(argc!=2||!QApplication::clipboard()->supportsSelection())return 8;
 if(QByteArray(argv[1])=="sender"){Sender s;s.show();return app.exec();}
 if(QByteArray(argv[1])=="receiver"){Receiver r;r.show();return app.exec();}
 return 2;
}

#include <QApplication>
#include <QLineEdit>
#include <QKeyEvent>
#include <cstdio>
class Edit : public QLineEdit {
protected:
    void keyPressEvent(QKeyEvent *event) override {
        if(event->key()==Qt::Key_A) {
            std::printf("A_DOWN %d\n", event->isAutoRepeat());
            std::fflush(stdout);
        }
        QLineEdit::keyPressEvent(event);
    }
    void keyReleaseEvent(QKeyEvent *event) override {
        if(event->key()==Qt::Key_A) {
            std::printf("A_UP %d\n",event->isAutoRepeat());
            std::fflush(stdout);
        }
        QLineEdit::keyReleaseEvent(event);
    }
};
int main(int argc,char **argv){
    QApplication app(argc,argv);
    Edit edit;
    edit.setWindowTitle("Private key-repeat test");
    edit.resize(350,80);edit.show();edit.setFocus();
    return app.exec();
}

#include <QApplication>
#include <QLineEdit>
#include <QKeyEvent>
#include <cstdio>
#include <QFocusEvent>
#include <ctime>
#include <cstdint>
#ifdef MYWM_KEYBOARD_TIMESTAMPS
static uint64_t now_us(){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return uint64_t(t.tv_sec)*1000000+t.tv_nsec/1000;}
#endif
class Edit : public QLineEdit {
protected:
#ifdef MYWM_KEYBOARD_TIMESTAMPS
    void focusOutEvent(QFocusEvent *event) override {
        std::printf("FOCUS_OUT %llu\n",(unsigned long long)now_us());std::fflush(stdout);
        QLineEdit::focusOutEvent(event);
    }
#endif
    void keyPressEvent(QKeyEvent *event) override {
        if(event->key()==Qt::Key_A) {
#ifdef MYWM_KEYBOARD_TIMESTAMPS
            std::printf("A_DOWN %d %llu\n",event->isAutoRepeat(),(unsigned long long)now_us());
#else
            std::printf("A_DOWN %d\n", event->isAutoRepeat());
#endif
            std::fflush(stdout);
        }
        QLineEdit::keyPressEvent(event);
    }
    void keyReleaseEvent(QKeyEvent *event) override {
        if(event->key()==Qt::Key_A) {
#ifdef MYWM_KEYBOARD_TIMESTAMPS
            std::printf("A_UP %d %llu\n",event->isAutoRepeat(),(unsigned long long)now_us());
#else
            std::printf("A_UP %d\n",event->isAutoRepeat());
#endif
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

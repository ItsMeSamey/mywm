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
#ifdef MYWM_KEYBOARD_OBSERVER
#include <QtGui/qguiapplication_platform.h>
#include <QTimer>
#include <wayland-client.h>
#include <unistd.h>

// A second binding on Qt's connection. This timestamps dispatch on the
// client event loop, which may trail compositor flush and socket arrival.
static void observe(const char *event, uint32_t serial) {
    std::fprintf(stderr,"OBSERVER %s %u %llu\n",event,serial,(unsigned long long)now_us());
    std::fflush(stderr);
}
static const wl_keyboard_listener listener = {
    [](void*,wl_keyboard*,uint32_t,int fd,uint32_t){close(fd);},
    [](void*,wl_keyboard*,uint32_t serial,wl_surface*,wl_array*){observe("enter",serial);},
    [](void*,wl_keyboard*,uint32_t serial,wl_surface*){observe("leave",serial);},
    [](void*,wl_keyboard*,uint32_t serial,uint32_t,uint32_t key,uint32_t state){
        if(key==30)observe(state==WL_KEYBOARD_KEY_STATE_PRESSED?"down":"up",serial);
    },
    [](void*,wl_keyboard*,uint32_t,uint32_t,uint32_t,uint32_t,uint32_t){},
    [](void*,wl_keyboard*,int32_t,int32_t){}
};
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
#ifdef MYWM_KEYBOARD_OBSERVER
        if(event->key()==Qt::Key_A && !event->isAutoRepeat() &&
           qEnvironmentVariableIsSet("MYWM_QT_DELIVERY_GATE")) {
            // Pause this synthetic client only, after dispatching the press.
            QTimer::singleShot(0,this,[]{
                std::puts("WAITING");std::fflush(stdout);
                if(std::getchar()!='x')QCoreApplication::exit(10);
            });
        }
#endif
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
#ifdef MYWM_KEYBOARD_OBSERVER
    auto *native=app.nativeInterface<QNativeInterface::QWaylandApplication>();
    if(!native || !native->seat())return 8;
    auto *observer=wl_seat_get_keyboard(native->seat());
    if(!observer || wl_keyboard_add_listener(observer,&listener,nullptr))return 9;
#endif
    Edit edit;
    edit.setWindowTitle("Private key-repeat test");
    edit.resize(350,80);edit.show();edit.setFocus();
    return app.exec();
}

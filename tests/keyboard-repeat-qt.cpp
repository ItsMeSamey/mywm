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
#include <atomic>
#include <chrono>
#include <thread>

// A second binding on Qt's connection. This timestamps dispatch on the
// client event loop, which may trail compositor flush and socket arrival.
static void observe(void *queue, const char *event, uint32_t serial) {
    std::fprintf(stderr,"%s %s %u %llu\n",queue?"INDEPENDENT":"OBSERVER",event,serial,(unsigned long long)now_us());
    std::fflush(stderr);
}
// Trace only the synthetic editor. Qt's own keyboard can dispatch at a
// different time than either observer. Use the public native interface,
// leaving the actual listener and its queue untouched.
class TimerTrace final : public QObject {
    bool eventFilter(QObject *object, QEvent *event) override {
        if (event->type()==QEvent::Timer) {
            if (auto *timer=qobject_cast<QTimer *>(object))
                std::fprintf(stderr,"CLIENT_TIMER %d %llu\n",timer->interval(),(unsigned long long)now_us());
        }
        return false;
    }
};
static void recordNativeKey(const char *edge, QKeyEvent *event, uint64_t stamp) {
    static const bool trace=qEnvironmentVariableIntValue("MYWM_TEST_KEYBOARD_NATIVE")==1;
    if(!trace) return;
    auto *app=qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
    auto *proxy=reinterpret_cast<wl_proxy*>(app->keyboard());
    std::fprintf(stderr,"NATIVE %s %llu %u %d %d %lu\n",edge,
        (unsigned long long)stamp,proxy?wl_proxy_get_id(proxy):0,
        event && event->isAutoRepeat(),!!QApplication::focusWidget(),
        event?event->timestamp():0ul);
}
static const wl_keyboard_listener listener = {
    [](void*,wl_keyboard*,uint32_t,int fd,uint32_t){close(fd);},
    [](void *queue,wl_keyboard*,uint32_t serial,wl_surface*,wl_array*){observe(queue,"enter",serial);},
    [](void *queue,wl_keyboard*,uint32_t serial,wl_surface*){observe(queue,"leave",serial);},
    [](void *queue,wl_keyboard*,uint32_t serial,uint32_t,uint32_t key,uint32_t state){
        if(key==30)observe(queue,state==WL_KEYBOARD_KEY_STATE_PRESSED?"down":"up",serial);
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
            const auto stamp=now_us();
#ifdef MYWM_KEYBOARD_OBSERVER
            recordNativeKey("down",event,stamp);
#endif
            std::printf("A_DOWN %d %llu\n",event->isAutoRepeat(),(unsigned long long)stamp);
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
            const auto stamp=now_us();
#ifdef MYWM_KEYBOARD_OBSERVER
            recordNativeKey("up",event,stamp);
#endif
            std::printf("A_UP %d %llu\n",event->isAutoRepeat(),(unsigned long long)stamp);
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
    TimerTrace timerTrace;
    if(qEnvironmentVariableIntValue("MYWM_TEST_KEYBOARD_NATIVE")==1)
        app.installEventFilter(&timerTrace);
    auto *native=app.nativeInterface<QNativeInterface::QWaylandApplication>();
    if(!native || !native->seat())return 8;
    auto *observer=wl_seat_get_keyboard(native->seat());
    if(!observer || wl_keyboard_add_listener(observer,&listener,nullptr))return 9;

    // Optional private measurement. Bind through a wrapper to keep Qt's
    // seat and all of its proxies on their original queues. The independent
    // observer only drains events already read by Qt. It never takes over
    // socket reads or polls the connection on behalf of the application.
    auto *display=native->display();
    wl_event_queue *queue=nullptr;
    wl_keyboard *independent=nullptr;
    std::atomic_bool stop{false};
    std::thread reader;
    if(qEnvironmentVariableIntValue("MYWM_TEST_KEYBOARD_QUEUE")==1) {
        queue=wl_display_create_queue(display);
        auto *seat=static_cast<wl_seat*>(wl_proxy_create_wrapper(native->seat()));
        if(!queue || !seat)return 10;
        wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(seat),queue);
        independent=wl_seat_get_keyboard(seat);
        wl_proxy_wrapper_destroy(seat);
        if(!independent || wl_keyboard_add_listener(independent,&listener,queue))return 11;
        reader=std::thread([&]{
            while(!stop.load()) {
                if(wl_display_dispatch_queue_pending(display,queue)<0)break;
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }
        });
    }
#endif
    Edit edit;
    edit.setWindowTitle("Private key-repeat test");
    edit.resize(350,80);edit.show();edit.setFocus();
    const int code=app.exec();
#ifdef MYWM_KEYBOARD_OBSERVER
    if(reader.joinable()) {
        stop.store(true);
        reader.join();
        wl_keyboard_destroy(independent);
        wl_event_queue_destroy(queue);
    }
    wl_keyboard_destroy(observer);
#endif
    return code;
}

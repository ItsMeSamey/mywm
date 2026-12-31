// Cached drawer composition. Each backend runs in a separate process.
// PNG decoding, startup and snapshots are outside the timed loops.
#include <QDir>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QFile>
#include <QPainter>
#include <QTimer>
#include <array>
#include <ctime>
#ifdef QUICK
#include <QGuiApplication>
#include <QQuickItem>
#include <QQuickWindow>
#include <QSGImageNode>
#include <QSGRectangleNode>
#include <QSGTexture>
using App = QGuiApplication;
constexpr auto backend = "quick";
#else
#include <QApplication>
#include <QPaintEvent>
#include <QWidget>
using App = QApplication;
constexpr auto backend = "widgets";
#endif

constexpr int W = 1124, H = 800; // Drawer::new: five columns with 140 px pitch
using Tiles = std::array<QImage, 22>;
static QPoint origin(int i) {
    if (!i) return {W - 400 - 652, H - 76};
    if (i == 21) return {W - 400, 0};
    return {14 + (i - 1) % 5 * 140, 76 + (i - 1) / 5 * 110};
}
static QColor background(bool phase) { return QColor(32 + phase, 35, 38); }

#ifdef QUICK
// Retain textures and nodes. The same app appears selected in tile 1 and
// unselected in tile 11. Moving those two tiles changes the selection.
struct Tile final : QQuickItem {
    QImage image;
    QColor color;
    Tile(QQuickItem *parent, QImage img = {}) : QQuickItem(parent), image(img) {
        setFlag(ItemHasContents);
        setSize(img.isNull() ? QSize(W, H) : img.size());
    }
    QSGNode *updatePaintNode(QSGNode *old, UpdatePaintNodeData *) override {
        if (image.isNull()) {
            auto node = old ? static_cast<QSGRectangleNode *>(old) : window()->createRectangleNode();
            node->setRect(boundingRect());
            node->setColor(color);
            return node;
        }
        if (old) return old;
        auto node = window()->createImageNode();
        node->setOwnsTexture(true);
        node->setTexture(window()->createTextureFromImage(image));
        node->setRect(boundingRect());
        return node;
    }
};
struct Drawer final : QQuickWindow {
    Tile *bg, *first = nullptr, *second = nullptr;
    QEventLoop loop;
    Drawer(const Tiles &tiles) {
        resize(W, H);
        bg = new Tile(contentItem());
        bg->color = background(false);
        for (int i = 0; i < 22; ++i) {
            auto item = new Tile(contentItem(), tiles[i]);
            item->setPosition(origin(i));
            if (i == 1) first = item;
            if (i == 11) second = item;
        }
        connect(this, &QQuickWindow::frameSwapped, &loop, &QEventLoop::quit);
    }
    void change(bool full, bool phase) {
        if (full) { bg->color = background(phase); bg->update(); }
        else { first->setPosition(origin(phase ? 11 : 1)); second->setPosition(origin(phase ? 1 : 11)); }
    }
    QImage snapshot() { return grabWindow(); }
};
#else
struct Drawer final : QWidget {
    Tiles tiles;
    QColor bg = background(false);
    QEventLoop loop;
    Drawer(const Tiles &images) : tiles(images) {
        resize(W, H);
        setAttribute(Qt::WA_OpaquePaintEvent);
    }
    void paintEvent(QPaintEvent *event) override {
        QPainter p(this);
        p.fillRect(event->rect(), bg);
        for (int i = 0; i < 22; ++i)
            if (event->region().intersects(QRect(origin(i), tiles[i].size())))
                p.drawImage(origin(i), tiles[i]);
        loop.quit();
    }
    void change(bool full, bool phase) {
        if (full) { bg = background(phase); update(); }
        else {
            tiles[1].swap(tiles[11]);
            for (int i : {1, 11}) update(QRect(origin(i), tiles[i].size()));
        }
    }
    QImage snapshot() { return grab().toImage(); }
};
#endif

static double cpuUs() {
    timespec t{};
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &t);
    return t.tv_sec * 1e6 + t.tv_nsec / 1e3;
}
static void memory(const char *stage) {
    QFile f("/proc/self/status");
    if (!f.open(QIODevice::ReadOnly)) qFatal("cannot read process memory");
    int gpu = 0;
    for (const auto &fd : QDir("/proc/self/fd").entryInfoList(QDir::AllEntries | QDir::System)) {
        auto path = fd.symLinkTarget();
        gpu += path.startsWith("/dev/dri/") || path.startsWith("/dev/nvidia") || path == "/dev/kfd";
    }
    for (auto line : f.readAll().split('\n'))
        if (line.startsWith("VmRSS:"))
            printf("%s %s rss_kib=%s gpu_fds=%d\n", backend, stage, line.simplified().split(' ')[1].constData(), gpu);
}
static void run(const QString &dir, int n, const QString &out) {
    Tiles tiles;
    for (int i = 0; i < 22; ++i) {
        tiles[i] = QImage(dir + "/1-" + QString::number(i) + ".png").convertToFormat(QImage::Format_ARGB32_Premultiplied);
        QSize expected = i == 0 ? QSize(640, 64) : i == 21 ? QSize(400, 390) : QSize(136, 110);
        if (tiles[i].size() != expected) qFatal("missing or invalid tile %d", i);
    }
    Drawer drawer(tiles);
    drawer.show();
    drawer.loop.exec();
    memory("open");
    for (bool full : {true, false}) {
        auto frame = [&](int i) {
            drawer.change(full, !(i % 2));
            drawer.loop.exec();
        };
        for (int i = 0; i < 10; ++i) frame(i);
        QElapsedTimer wall;
        wall.start();
        double start = cpuUs();
        for (int i = 0; i < n; ++i) frame(i);
        double cpu = cpuUs() - start;
        printf("%s %s frames=%d cpu_us/frame=%.2f wall_us/frame=%.2f\n", backend,
               full ? "full" : "selection", n, cpu/n, wall.nsecsElapsed()/1e3/n);
        if (!full) frame(0);
        auto img = drawer.snapshot().convertToFormat(QImage::Format_RGB32);
        if (img.size() != QSize(W,H)) qFatal("invalid capture");
        QFile raw(out + (full ? "/full" : "/selection"));
        if (!raw.open(QIODevice::WriteOnly) || raw.write((const char *)img.constBits(), img.sizeInBytes()) != img.sizeInBytes())
            qFatal("snapshot write failed");
    }
    drawer.close();
}
int main(int argc, char **argv) {
    App app(argc, argv);
    app.setQuitOnLastWindowClosed(false);
    if (argc != 4) return 2;
    int n = QString(argv[2]).toInt();
    if (n < 2 || n % 2) qFatal("use an even frame count >= 2");
    memory("baseline");
    run(argv[1], n, argv[3]);
    App::processEvents();
    QTimer::singleShot(500, &app, &App::quit);
    double start = cpuUs();
    app.exec();
    printf("%s closed_idle_500ms cpu_us=%.2f\n", backend, cpuUs() - start);
    memory("closed");
}

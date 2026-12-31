#include <QPainter>
#include <QPainterPath>

constexpr auto format = QImage::Format_RGBA8888_Premultiplied;
struct Image {
    uchar *data;
    int width, height;
    QImage view() const { return QImage(data, width, height, qsizetype(width) * 4, format); }
};
struct Point { float x, y; };

static QColor rgba(const uchar *c) { return QColor(c[0], c[1], c[2], c[3]); }
static QTransform matrix(const float *m) { return {m[0], m[1], m[2], m[3], m[4], m[5]}; }

extern "C" void menu_rect(Image dst, const float *r, float scale, const uchar *color) noexcept {
    auto image = dst.view();
    QPainter p(&image);
    p.scale(scale, scale);
    QRectF box(r[0], r[1], r[2], r[3]);
    if (r[4] == 0) {
        p.fillRect(box, rgba(color));
        return;
    }
    p.setRenderHint(QPainter::Antialiasing);
    p.setPen(Qt::NoPen);
    p.setBrush(rgba(color));
    p.drawRoundedRect(box, r[4], r[4]);
}

extern "C" void menu_path(Image dst, const uchar *verbs, size_t len, const Point *v,
                          const float *m, float width, const uchar *color) noexcept {
    QPainterPath path;
    for (size_t i = 0; i < len; ++i) {
        switch (verbs[i]) {
        case 0: path.moveTo(v->x, v->y); ++v; break;
        case 1: path.lineTo(v->x, v->y); ++v; break;
        case 2: path.quadTo(v[0].x, v[0].y, v[1].x, v[1].y); v += 2; break;
        case 3: path.cubicTo(v[0].x, v[0].y, v[1].x, v[1].y, v[2].x, v[2].y); v += 3; break;
        case 4: path.closeSubpath(); break;
        }
    }
    auto image = dst.view();
    QPainter p(&image);
    p.setTransform(matrix(m));
    p.setRenderHint(QPainter::Antialiasing);
    p.strokePath(path, QPen(rgba(color), width, Qt::SolidLine, Qt::RoundCap, Qt::RoundJoin));
}

extern "C" void menu_image(Image dst, const uchar *data, int w, int h, const float *m) noexcept {
    const QImage src(data, w, h, qsizetype(w) * 4, format);
    auto image = dst.view();
    QPainter p(&image);
    p.setTransform(matrix(m));
    p.setRenderHint(QPainter::SmoothPixmapTransform);
    p.drawImage(QPointF(), src);
}

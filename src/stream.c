// PipeWire's SPA negotiation helpers are C macros. Rust owns the session,
// consent, capture cadence and all frame data outside the loop lock.
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <spa/buffer/meta.h>
#include <stdlib.h>
#include <string.h>

struct cast {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    uint32_t width, height, seq;
    bool running;
};

static void format_changed(void *data, uint32_t id, const struct spa_pod *param) {
    struct cast *c = data;
    if (id != SPA_PARAM_Format || !param) return;
    uint8_t buf[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof(buf));
    const struct spa_pod *params[] = {
        spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
            SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(3, 2, 8),
            SPA_PARAM_BUFFERS_blocks, SPA_POD_Int(1),
            SPA_PARAM_BUFFERS_size, SPA_POD_Int(c->width * c->height * 4),
            SPA_PARAM_BUFFERS_stride, SPA_POD_Int(c->width * 4),
            SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int(1 << SPA_DATA_MemFd)),
        spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
            SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Header),
            SPA_PARAM_META_size, SPA_POD_Int(sizeof(struct spa_meta_header)))
    };
    pw_stream_update_params(c->stream, params, 2);
}
static const struct pw_stream_events events = {
    PW_VERSION_STREAM_EVENTS, .param_changed = format_changed,
};

void cast_destroy(struct cast *c) {
    if (!c) return;
    if (c->running) pw_thread_loop_stop(c->loop);
    if (c->stream) pw_stream_destroy(c->stream);
    if (c->loop) pw_thread_loop_destroy(c->loop);
    free(c);
}

struct cast *cast_create(uint32_t width, uint32_t height) {
    pw_init(NULL,NULL);
    struct cast *c=calloc(1,sizeof(*c));
    if (!c) return NULL;
    c->width=width;
    c->height=height;
    c->loop=pw_thread_loop_new("mywm-cast",NULL);
    if (!c->loop) goto fail;
    c->stream=pw_stream_new_simple(pw_thread_loop_get_loop(c->loop),"mywm display",
        pw_properties_new(PW_KEY_MEDIA_TYPE,"Video", PW_KEY_MEDIA_CATEGORY,"Capture",
            PW_KEY_MEDIA_ROLE,"Screen", PW_KEY_MEDIA_CLASS,"Video/Source",
            PW_KEY_NODE_NAME,"mywm.screencast", PW_KEY_NODE_DESCRIPTION,"Shared display",
            PW_KEY_NODE_VIRTUAL,"true",NULL),&events,c);
    if (!c->stream) goto fail;
    uint8_t buf[512];
    struct spa_pod_builder b=SPA_POD_BUILDER_INIT(buf,sizeof(buf));
    struct spa_video_info_raw info={
        .format=SPA_VIDEO_FORMAT_RGBx, .size={width,height},
        .framerate={0,1}, .max_framerate={30,1},
    };
    const struct spa_pod *format=spa_format_video_raw_build(&b,SPA_PARAM_EnumFormat,&info);
    if (pw_stream_connect(c->stream,PW_DIRECTION_OUTPUT,PW_ID_ANY,
            PW_STREAM_FLAG_DRIVER|PW_STREAM_FLAG_MAP_BUFFERS|PW_STREAM_FLAG_ASYNC,
            &format,1)<0) goto fail;
    if (pw_thread_loop_start(c->loop)<0) goto fail;
    c->running=true;
    return c;
fail:
    cast_destroy(c);
    return NULL;
}

int cast_status(struct cast *c, uint32_t *node) {
    pw_thread_loop_lock(c->loop);
    const char *err=NULL;
    enum pw_stream_state state=pw_stream_get_state(c->stream,&err);
    *node=pw_stream_get_node_id(c->stream);
    if (err) fprintf(stderr,"PipeWire: %s\n",err);
    pw_thread_loop_unlock(c->loop);
    if (state==PW_STREAM_STATE_ERROR || state==PW_STREAM_STATE_UNCONNECTED) return -1;
    return state==PW_STREAM_STATE_STREAMING;
}

void cast_push(struct cast *c, const uint8_t *pixels, size_t len) {
    pw_thread_loop_lock(c->loop);
    struct pw_buffer *pw=pw_stream_dequeue_buffer(c->stream);
    if (pw) {
        struct spa_buffer *buf=pw->buffer;
        struct spa_data *out=&buf->datas[0];
        if (out->data && out->maxsize>=len && len==(size_t)c->width*c->height*4) {
            if (pixels) memcpy(out->data,pixels,len);
            else memset(out->data,0,len);
            out->chunk->offset=0;
            out->chunk->stride=c->width*4;
            out->chunk->size=len;
            struct spa_meta_header *h=spa_buffer_find_meta_data(buf,SPA_META_Header,sizeof(*h));
            if (h) {
                struct timespec ts;
                clock_gettime(CLOCK_MONOTONIC,&ts);
                *h=(struct spa_meta_header){.pts=ts.tv_sec*1000000000LL+ts.tv_nsec,.seq=c->seq++};
            }
            pw->size=1;
            pw_stream_queue_buffer(c->stream,pw);
        } else pw_stream_return_buffer(c->stream,pw);
    }
    pw_stream_trigger_process(c->stream);
    pw_thread_loop_unlock(c->loop);
}

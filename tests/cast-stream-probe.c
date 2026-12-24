/* Actual production PipeWire stream.c producer, synthetic RGBx consumer only.
 * No compositor, KMS, screen access or portal. The real Rust bank guards are
 * independently tested; this checks producer node identity and frames. */
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

struct cast;
struct cast *cast_create(uint32_t width,uint32_t height);
int cast_status(struct cast *,uint32_t *node);
void cast_push(struct cast *,const uint8_t *pixels,size_t len);
void cast_destroy(struct cast *);
#define W 16u
#define H 16u
#define BYTES (W*H*4u)
static const uint8_t colors[3][4]={{0xe1,0x17,0x39,0xff},{0x26,0x6a,0xed,0xff},{0x32,0xd1,0x45,0xff}};
struct receiver {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    bool running;
    unsigned count[3],bad;
};
static void receive_frame(void *data){
    struct receiver *r=data;
    struct pw_buffer *pb=pw_stream_dequeue_buffer(r->stream);
    if(!pb)return;
    struct spa_buffer *b=pb->buffer;
    if(!b||b->n_datas!=1){r->bad++;goto done;}
    struct spa_data *d=&b->datas[0];
    if(!d->chunk||!d->chunk->size)goto done; /* No valid frame yet. */
    size_t off=d->chunk->offset,size=d->chunk->size;
    size_t stride=d->chunk->stride>0?(size_t)d->chunk->stride:W*4u;
    if(!d->data||off>d->maxsize||size>d->maxsize-off||stride<W*4u||
       stride>(size_t)d->maxsize/H||size<stride*(H-1)+W*4u){r->bad++;goto done;}
    const uint8_t *p=(const uint8_t*)d->data+off;
    int kind=-1;
    for(int i=0;i<3;i++)if(!memcmp(p,colors[i],3)){kind=i;break;}
    if(kind<0){r->bad++;goto done;}
    /* RGBx's unused byte is not part of the color. Validate every pixel. */
    for(size_t y=0;y<H;y++)for(size_t x=0;x<W;x++)
        if(memcmp(p+y*stride+x*4,colors[kind],3)){r->bad++;goto done;}
    r->count[kind]++;
done:
    pw_stream_queue_buffer(r->stream,pb);
}
static const struct pw_stream_events receive_events={PW_VERSION_STREAM_EVENTS,.process=receive_frame};
static bool receiver_start(struct receiver *r,const char *name){
    r->loop=pw_thread_loop_new(name,NULL);if(!r->loop)return false;
    r->stream=pw_stream_new_simple(pw_thread_loop_get_loop(r->loop),name,
        pw_properties_new(PW_KEY_MEDIA_TYPE,"Video",PW_KEY_MEDIA_CATEGORY,"Capture",
            PW_KEY_MEDIA_CLASS,"Stream/Input/Video",PW_KEY_NODE_NAME,name,NULL),&receive_events,r);
    if(!r->stream)return false;
    uint8_t buf[512];struct spa_pod_builder b=SPA_POD_BUILDER_INIT(buf,sizeof(buf));
    struct spa_video_info_raw info={.format=SPA_VIDEO_FORMAT_RGBx,.size={W,H},.framerate={0,1},.max_framerate={30,1}};
    const struct spa_pod *format=spa_format_video_raw_build(&b,SPA_PARAM_EnumFormat,&info);
    if(pw_stream_connect(r->stream,PW_DIRECTION_INPUT,PW_ID_ANY,
        PW_STREAM_FLAG_MAP_BUFFERS|PW_STREAM_FLAG_NO_CONVERT,&format,1)<0)return false;
    if(pw_thread_loop_start(r->loop)<0)return false;r->running=true;return true;
}
static void receiver_stop(struct receiver *r){
    if(r->running)pw_thread_loop_stop(r->loop);
    if(r->stream)pw_stream_destroy(r->stream);
    if(r->loop)pw_thread_loop_destroy(r->loop);
}
static uint32_t receiver_node(struct receiver *r){
    pw_thread_loop_lock(r->loop);uint32_t n=pw_stream_get_node_id(r->stream);pw_thread_loop_unlock(r->loop);return n;
}
struct counts {unsigned count[3],bad;};
static struct counts received(struct receiver *r){
    struct counts out;pw_thread_loop_lock(r->loop);memcpy(out.count,r->count,sizeof(out.count));out.bad=r->bad;pw_thread_loop_unlock(r->loop);return out;
}
static void paint(struct cast *c,unsigned kind){
    uint8_t pixels[BYTES];for(size_t i=0;i<BYTES;i+=4)memcpy(pixels+i,colors[kind],4);
    cast_push(c,pixels,sizeof(pixels));
}
static bool same_nodes(struct cast *a,struct cast*b,uint32_t an,uint32_t bn){
    uint32_t x=UINT32_MAX,y=UINT32_MAX;
    return cast_status(a,&x)>=0&&cast_status(b,&y)>=0&&x==an&&y==bn&&x!=y;
}
static bool separated(struct counts a,struct counts b){return !a.bad&&!b.bad&&!a.count[1]&&!b.count[0]&&!b.count[2];}
/* Receiver-only mode used by the real Rust Share routing acceptance test. */
static int receivers_only(void){
    struct receiver x={0},y={0};int rc=1;
    if(!receiver_start(&x,"mywm-test-normal-consumer")||!receiver_start(&y,"mywm-test-special-consumer"))goto done;
    uint32_t xn=UINT32_MAX,yn=UINT32_MAX;
    for(unsigned i=0;i<200;i++){
        xn=receiver_node(&x);yn=receiver_node(&y);
        if(xn!=UINT32_MAX&&yn!=UINT32_MAX)break;
        usleep(20000);
    }
    if(xn==UINT32_MAX||yn==UINT32_MAX||xn==yn)goto done;
    printf("RECEIVERS %u %u\n",xn,yn);fflush(stdout);
    char line[32];
    while(fgets(line,sizeof(line),stdin)){
        if(!strcmp(line,"quit\n")){rc=0;break;}
        if(strcmp(line,"counts\n"))goto done;
        struct counts a=received(&x),b=received(&y);
        printf("COUNTS %u %u %u %u %u %u %u %u\n",a.count[0],a.count[1],a.count[2],a.bad,b.count[0],b.count[1],b.count[2],b.bad);fflush(stdout);
    }
done:receiver_stop(&x);receiver_stop(&y);return rc;
}
int main(int argc,char **argv){
    if(argc==2&&!strcmp(argv[1],"receivers")){pw_init(NULL,NULL);return receivers_only();}
    if(argc!=1)return 2;
    int rc=1;struct cast*a=cast_create(W,H),*b=cast_create(W,H);struct receiver x={0},y={0};
    if(!a||!b||!receiver_start(&x,"mywm-test-normal-consumer")||!receiver_start(&y,"mywm-test-special-consumer")){fprintf(stderr,"producer/receiver create failed\n");goto done;}
    uint32_t an=UINT32_MAX,bn=UINT32_MAX,xn=UINT32_MAX,yn=UINT32_MAX;
    for(unsigned i=0;i<200;i++){
        cast_status(a,&an);cast_status(b,&bn);xn=receiver_node(&x);yn=receiver_node(&y);
        if(an!=UINT32_MAX&&bn!=UINT32_MAX&&xn!=UINT32_MAX&&yn!=UINT32_MAX)break;
        usleep(20000);
    }
    if(an==UINT32_MAX||bn==UINT32_MAX||xn==UINT32_MAX||yn==UINT32_MAX||an==bn||xn==yn){fprintf(stderr,"distinct node negotiation failed\n");goto done;}
    printf("NODES %u %u %u %u\n",an,bn,xn,yn);fflush(stdout);
    /* Parent binds each exact output port to its own exact receiver port. */
    char go[16];if(!fgets(go,sizeof(go),stdin)||strcmp(go,"go\n")){fprintf(stderr,"no private links\n");goto done;}
    for(unsigned i=0;i<200;i++){
        uint32_t p,q;if(cast_status(a,&p)==1&&cast_status(b,&q)==1)break;
        usleep(20000);
        if(i==199){fprintf(stderr,"links never streamed\n");goto done;}
    }
    for(unsigned i=0;i<120;i++){
        paint(a,0);paint(b,1);usleep(20000);
        struct counts aa=received(&x),bb=received(&y);
        if(!separated(aa,bb)||aa.count[2]){fprintf(stderr,"wrong or corrupt initial frame\n");goto done;}
        if(aa.count[0]>=2&&bb.count[1]>=2)break;
        if(i==119){fprintf(stderr,"no actual receiver frames\n");goto done;}
    }
    struct counts parked_before=received(&x),special_before=received(&y);
    /* Park Normal: never push to a. Only the Special producer makes writes.
     * A consumer is allowed to retain its last Normal frame, never Special. */
    for(unsigned i=0;i<25;i++){paint(b,1);usleep(20000);}
    struct counts parked=received(&x),special=received(&y);
    if(!separated(parked,special)||parked.count[2]||special.count[1]<=special_before.count[1]||!same_nodes(a,b,an,bn)){
        fprintf(stderr,"parked stream isolation/continued Special playback failed\n");goto done;
    }
    /* Resume Normal using its original producer node and a new color. */
    for(unsigned i=0;i<120;i++){
        paint(a,2);paint(b,1);usleep(20000);
        struct counts aa=received(&x),bb=received(&y);
        if(!separated(aa,bb)){fprintf(stderr,"wrong-bank frame on resume\n");goto done;}
        if(aa.count[2]>=2)break;
        if(i==119){fprintf(stderr,"Normal node did not resume\n");goto done;}
    }
    if(!same_nodes(a,b,an,bn)){fprintf(stderr,"producer IDs changed after park/resume\n");goto done;}
    printf("PIPEWIRE_SYNTHETIC_STREAMS_PASS normal=%u special=%u parked_normal_frames=%u->%u\n",an,bn,parked_before.count[0],parked.count[0]);rc=0;
done:
    receiver_stop(&x);receiver_stop(&y);cast_destroy(a);cast_destroy(b);return rc;
}

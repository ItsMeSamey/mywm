/* One private raw Wayland origin or target. No portal, Qt, fake input or
 * application state. Source only starts from a received physical press. */
#define _GNU_SOURCE
#include <wayland-client.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include "xdg-shell.h"

#define CHECK(x) do { if (!(x)) { fprintf(stderr,"raw fixture: %s (%d)\n",#x,__LINE__); exit(7); } } while(0)
static struct wl_display *display;
static struct wl_compositor *comp;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct wl_seat *seat;
static struct wl_pointer *pointer;
static struct wl_data_device_manager *manager;
static struct wl_data_device *device;
static struct wl_surface *surface,*icon;
static struct xdg_surface *xdg;
static struct xdg_toplevel *top;
static struct wl_buffer *buffer,*icon_buffer;
static struct wl_callback *frame,*icon_frame;
static struct wl_data_source *source;
static const char *mime="text/uri-list";
static const char *path,*destination;
static char uri[256];
static int sender,armed,under,activated,suspended,drag_frame_fixture;
static unsigned configs,attaches,frames,icon_frames,started,press_serial,sent,finished,cancelled,source_action;
static unsigned enters,leaves,drops,received,last_enter,last_leave,last_drop,last_finish;
static unsigned generation,live_generation,live_action;
static int read_fd=-1;
static char incoming[sizeof(uri)];
static size_t read_count;
struct offer { struct wl_data_offer *wl; unsigned gen; int mime,entered,dropped; unsigned action; };
static struct offer offers[16],*live,*reading;
static int empty_sender_enter;

static void rounds(void) { CHECK(wl_display_roundtrip(display)>=0); CHECK(wl_display_roundtrip(display)>=0); }
static struct wl_buffer *paint(int w,int h,uint32_t pixel) {
    const size_t n=(size_t)w*h*4;
    int fd=memfd_create("mywm-private-workspace",MFD_CLOEXEC); CHECK(fd>=0&&ftruncate(fd,n)==0);
    void *p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0); CHECK(p!=MAP_FAILED);
    if(!drag_frame_fixture){for(size_t i=0;i<n/4;i++)((uint32_t*)p)[i]=pixel;}else {
    for(int y=0;y<h;y++)for(int x=0;x<w;x++){
        uint32_t color=pixel;
        if(w==320&&h==220){
            if(x>=16&&x<40&&y>=16&&y<40)color=0xffd04020u;
            if(x>=280&&x<304&&y>=16&&y<40)color=0xff20a0d0u;
            if(x>=16&&x<40&&y>=180&&y<204)color=0xff50c030u;
            if(x>=280&&x<304&&y>=180&&y<204)color=0xffb070e0u;
        } else if(w==64&&h==64){
            color=0; /* Transparent margin and fourth block. */
            if(x>=30&&x<42&&y>=30&&y<42)color=0xffe02040u;
            if(x>=44&&x<56&&y>=30&&y<42)color=0x80008000u; /* premultiplied green, alpha128 */
            if(x>=30&&x<42&&y>=44&&y<56)color=0xff2060e0u;
        }
        ((uint32_t*)p)[y*w+x]=color;
    }
    }
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,n);
    struct wl_buffer *b=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool); CHECK(close(fd)==0); CHECK(munmap(p,n)==0); return b;
}
static void frame_done(void *data,struct wl_callback *c,uint32_t time) {
    (void)data;(void)time;
    if(c==frame){ frames++;frame=NULL; }
    else { CHECK(c==icon_frame);icon_frames++;icon_frame=NULL; }
    wl_callback_destroy(c);
}
static const struct wl_callback_listener frame_listener={.done=frame_done};
static void request_frame(void) {
    CHECK(!frame&&surface&&buffer);frame=wl_surface_frame(surface);
    wl_callback_add_listener(frame,&frame_listener,NULL);wl_surface_commit(surface);
}
static void ping(void*p,struct xdg_wm_base*w,uint32_t serial){xdg_wm_base_pong(w,serial);}
static const struct xdg_wm_base_listener wm_listener={.ping=ping};
static void top_config(void*p,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*a){
    suspended=activated=0;uint32_t *s;wl_array_for_each(s,a){
        if(*s==XDG_TOPLEVEL_STATE_SUSPENDED)suspended=1;
        if(*s==XDG_TOPLEVEL_STATE_ACTIVATED)activated=1;
    }
}
static void top_close(void*p,struct xdg_toplevel*t){}
static void top_bounds(void*p,struct xdg_toplevel*t,int32_t w,int32_t h){}
static void top_caps(void*p,struct xdg_toplevel*t,struct wl_array*a){}
static const struct xdg_toplevel_listener top_listener={.configure=top_config,.close=top_close,.configure_bounds=top_bounds,.wm_capabilities=top_caps};
static void configure(void*p,struct xdg_surface*s,uint32_t serial){
    configs++;xdg_surface_ack_configure(s,serial);
    if(!buffer){buffer=paint(320,220,0xff446688u);wl_surface_attach(surface,buffer,0,0);wl_surface_damage(surface,0,0,320,220);attaches++;request_frame();}
    else wl_surface_commit(surface);
}
static const struct xdg_surface_listener surface_listener={.configure=configure};
static void make_window(void){
    CHECK(!surface);surface=wl_compositor_create_surface(comp);xdg=xdg_wm_base_get_xdg_surface(wm,surface);
    xdg_surface_add_listener(xdg,&surface_listener,NULL);top=xdg_surface_get_toplevel(xdg);xdg_toplevel_add_listener(top,&top_listener,NULL);
    xdg_toplevel_set_title(top,sender?"raw-uri-source":"raw-uri-target");
    xdg_toplevel_set_min_size(top,320,220);xdg_toplevel_set_max_size(top,320,220);wl_surface_commit(surface);rounds();CHECK(configs&&buffer);
}
static void source_target(void*p,struct wl_data_source*s,const char*type){}
static void source_send(void*p,struct wl_data_source*s,const char*type,int32_t fd){
    CHECK(s==source&&type&&!strcmp(type,mime)&&started==1&&!cancelled&&!finished);
    const size_t n=strlen(uri);CHECK(n>0&&n<256);CHECK(write(fd,uri,n)==(ssize_t)n);CHECK(close(fd)==0);sent++;
}
static void destroy_source_icon(void){
    if(icon_frame){wl_callback_destroy(icon_frame);icon_frame=NULL;}
    if(icon){wl_surface_destroy(icon);icon=NULL;}if(icon_buffer){wl_buffer_destroy(icon_buffer);icon_buffer=NULL;}
}
static void source_cancel(void*p,struct wl_data_source*s){CHECK(s==source&&!finished&&!cancelled);cancelled++;wl_data_source_destroy(s);source=NULL;destroy_source_icon();}
static void source_drop(void*p,struct wl_data_source*s){CHECK(s==source&&!cancelled);}
static void source_finished(void*p,struct wl_data_source*s){CHECK(s==source&&!cancelled&&!finished);finished++;wl_data_source_destroy(s);source=NULL;destroy_source_icon();}
static void source_action_cb(void*p,struct wl_data_source*s,uint32_t action){CHECK(s==source);source_action=action;}
static const struct wl_data_source_listener source_listener={.target=source_target,.send=source_send,.cancelled=source_cancel,.dnd_drop_performed=source_drop,.dnd_finished=source_finished,.action=source_action_cb};
static void pointer_enter(void*p,struct wl_pointer*w,uint32_t serial,struct wl_surface*s,wl_fixed_t x,wl_fixed_t y){under=s==surface;}
static void pointer_leave(void*p,struct wl_pointer*w,uint32_t serial,struct wl_surface*s){if(s==surface)under=0;}
static void pointer_motion(void*p,struct wl_pointer*w,uint32_t t,wl_fixed_t x,wl_fixed_t y){}
static void pointer_axis(void*p,struct wl_pointer*w,uint32_t t,uint32_t axis,wl_fixed_t value){}
static void pointer_button(void*p,struct wl_pointer*w,uint32_t serial,uint32_t time,uint32_t button,uint32_t state){
    if(!sender||!armed||button!=272||state!=WL_POINTER_BUTTON_STATE_PRESSED)return;
    CHECK(under&&surface&&device&&!started&&!source&&serial);armed=0;press_serial=serial;
    source=wl_data_device_manager_create_data_source(manager);wl_data_source_add_listener(source,&source_listener,NULL);
    wl_data_source_offer(source,mime);wl_data_source_set_actions(source,WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY);
    icon=wl_compositor_create_surface(comp);icon_buffer=drag_frame_fixture?paint(64,64,0):paint(24,24,0xff0055ffu);
    wl_data_device_start_drag(device,source,surface,icon,serial);started++;
    wl_surface_attach(icon,icon_buffer,0,0);wl_surface_damage(icon,0,0,drag_frame_fixture?64:24,drag_frame_fixture?64:24);
    if(drag_frame_fixture)wl_surface_offset(icon,0,0);
    icon_frame=wl_surface_frame(icon);wl_callback_add_listener(icon_frame,&frame_listener,NULL);wl_surface_commit(icon);
}
static const struct wl_pointer_listener pointer_listener={.enter=pointer_enter,.leave=pointer_leave,.motion=pointer_motion,.button=pointer_button,.axis=pointer_axis};
static void seat_caps(void*p,struct wl_seat*s,uint32_t caps){
    if((caps&WL_SEAT_CAPABILITY_POINTER)&&!pointer){pointer=wl_seat_get_pointer(s);wl_pointer_add_listener(pointer,&pointer_listener,NULL);}
}
static const struct wl_seat_listener seat_listener={.capabilities=seat_caps};
static void global(void*p,struct wl_registry*r,uint32_t id,const char *iface,uint32_t version){
    if(!strcmp(iface,"wl_compositor")){CHECK(version>=(drag_frame_fixture?5:4));comp=wl_registry_bind(r,id,&wl_compositor_interface,drag_frame_fixture?5:4);}
    else if(!strcmp(iface,"wl_shm"))shm=wl_registry_bind(r,id,&wl_shm_interface,1);
    else if(!strcmp(iface,"xdg_wm_base")){CHECK(version>=6);wm=wl_registry_bind(r,id,&xdg_wm_base_interface,6);xdg_wm_base_add_listener(wm,&wm_listener,NULL);}
    /* v1 seat produces no pointer.frame or seat.name events. v3 data-device
       provides action negotiation and explicit offer finish. */
    else if(!strcmp(iface,"wl_seat")){CHECK(!seat);seat=wl_registry_bind(r,id,&wl_seat_interface,1);wl_seat_add_listener(seat,&seat_listener,NULL);}
    else if(!strcmp(iface,"wl_data_device_manager")){CHECK(version>=3);manager=wl_registry_bind(r,id,&wl_data_device_manager_interface,3);}
}
static void removed(void*p,struct wl_registry*r,uint32_t id){}
static const struct wl_registry_listener reg_listener={.global=global,.global_remove=removed};
static struct offer *find_offer(struct wl_data_offer *wl){for(size_t i=0;i<16;i++)if(offers[i].wl==wl)return &offers[i];return NULL;}
static void destroy_offer(struct offer *o){CHECK(o&&o->wl&&o!=reading);wl_data_offer_destroy(o->wl);*o=(struct offer){0};}
static void offer_mime(void*p,struct wl_data_offer*w,const char*type){struct offer*o=p;CHECK(o->wl==w);if(!strcmp(type,mime))o->mime=1;}
static void offer_actions(void*p,struct wl_data_offer*w,uint32_t actions){struct offer*o=p;CHECK(o->wl==w);}
static void offer_action(void*p,struct wl_data_offer*w,uint32_t action){struct offer*o=p;CHECK(o->wl==w);o->action=action;if(o==live)live_action=action;}
static const struct wl_data_offer_listener offer_listener={.offer=offer_mime,.source_actions=offer_actions,.action=offer_action};
static void new_offer(void*p,struct wl_data_device*d,struct wl_data_offer*wl){
    for(size_t i=0;i<16;i++)if(!offers[i].wl){offers[i]=(struct offer){.wl=wl,.gen=++generation};wl_data_offer_add_listener(wl,&offer_listener,&offers[i]);return;}
    CHECK(0);
}
static void enter(void*p,struct wl_data_device*d,uint32_t serial,struct wl_surface*s,wl_fixed_t x,wl_fixed_t y,struct wl_data_offer*wl){
    CHECK(!live&&!empty_sender_enter&&s==surface&&serial);
    /* Same-client internal enter may omit an offer. A real receiving
       target must always have the separately admitted URI offer. */
    if(!wl){CHECK(sender);empty_sender_enter=1;return;}
    struct offer*o=find_offer(wl);CHECK(o&&!o->entered&&o->mime);o->entered=1;live=o;
    enters++;last_enter=live_generation=o->gen;live_action=o->action;
    if(!sender){wl_data_offer_accept(wl,serial,mime);wl_data_offer_set_actions(wl,WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY,WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY);}
    else wl_data_offer_accept(wl,serial,NULL);
}
static void leave(void*p,struct wl_data_device*d){
    if(empty_sender_enter){empty_sender_enter=0;return;}
    CHECK(live);struct offer*o=live;leaves++;last_leave=o->gen;live=NULL;live_generation=live_action=0;
    if(o!=reading)destroy_offer(o);
}
static void motion(void*p,struct wl_data_device*d,uint32_t time,wl_fixed_t x,wl_fixed_t y){}
static void drop(void*p,struct wl_data_device*d){
    CHECK(!sender&&live&&live->action==WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY&&!reading&&read_fd<0&&!live->dropped);
    live->dropped=1;reading=live;drops++;last_drop=live->gen;read_count=0;
    int fds[2];CHECK(pipe2(fds,O_CLOEXEC|O_NONBLOCK)==0);read_fd=fds[0];
    wl_data_offer_receive(live->wl,mime,fds[1]);CHECK(close(fds[1])==0);
}
static void selection(void*p,struct wl_data_device*d,struct wl_data_offer*wl){if(wl){struct offer*o=find_offer(wl);CHECK(o&&o!=live&&o!=reading);destroy_offer(o);}}
static const struct wl_data_device_listener device_listener={.data_offer=new_offer,.enter=enter,.leave=leave,.motion=motion,.drop=drop,.selection=selection};
static int private_path(const char *p){ const char *pre="/work/run/"; return !strncmp(p,pre,strlen(pre))&&p[strlen(pre)]&&!strchr(p+strlen(pre),'/')&&!strchr(p,'\r')&&!strchr(p,'\n')&&!strstr(p,".."); }
static void consume(void){
    CHECK(read_fd>=0&&reading&&reading->dropped);
    /* One bounded URI, source writes < PIPE_BUF. Poll instead of blocking
       Wayland dispatch while compositor forwards receive to source. */
    char b[256];ssize_t n=read(read_fd,b,sizeof(b));
    if(n<0){CHECK(errno==EAGAIN||errno==EINTR);return;}
    if(n>0){CHECK(read_count+(size_t)n<sizeof(incoming));memcpy(incoming+read_count,b,n);read_count+=(size_t)n;return;}
    CHECK(close(read_fd)==0);read_fd=-1;incoming[read_count]='\0';CHECK(read_count==strlen(uri)&&!memcmp(incoming,uri,read_count));
    CHECK(private_path(path)&&private_path(destination));
    int fd=open(path,O_RDONLY|O_CLOEXEC|O_NOFOLLOW);struct stat st;CHECK(fd>=0&&fstat(fd,&st)==0&&S_ISREG(st.st_mode)&&st.st_uid==getuid()&&st.st_nlink==1&&st.st_size>0&&st.st_size<4096);
    char bytes[4096];ssize_t len=read(fd,bytes,sizeof(bytes));CHECK(len==st.st_size&&read(fd,b,1)==0&&close(fd)==0);
    int out=open(destination,O_WRONLY|O_CREAT|O_EXCL|O_CLOEXEC|O_NOFOLLOW,0600);CHECK(out>=0&&write(out,bytes,len)==len&&close(out)==0);
    struct offer*o=reading;received++;last_finish=o->gen;wl_data_offer_finish(o->wl);reading=NULL;
    /* Server may send leave after drop, which still refers to the same
       logical offer. Keep its proxy until leave; otherwise retire now. */
    if(live!=o)destroy_offer(o);
}
static void report(const char *cmd){
    printf("DONE %s %d %d %u %u %u %d %d %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u\n",cmd,activated,suspended,configs,attaches,frames,frame!=NULL,under,started,press_serial,sent,finished,cancelled,source_action,enters,leaves,drops,received,last_enter,last_leave,last_drop,last_finish,live_generation,live_action,icon_frames);fflush(stdout);
}
int main(int argc,char **argv){
    CHECK(argc==4);drag_frame_fixture=getenv("MYWM_PRIVATE_DRAG_FRAME")&& !strcmp(getenv("MYWM_PRIVATE_DRAG_FRAME"),"1");sender=!strcmp(argv[1],"source");CHECK(sender||!strcmp(argv[1],"target"));path=argv[2];destination=argv[3];
    CHECK(private_path(path)&&private_path(destination));int len=snprintf(uri,sizeof(uri),"file://%s\r\n",path);CHECK(len>0&&(size_t)len<sizeof(uri));
    display=wl_display_connect(NULL);CHECK(display);struct wl_registry*r=wl_display_get_registry(display);wl_registry_add_listener(r,&reg_listener,NULL);rounds();
    CHECK(comp&&shm&&wm&&seat&&pointer&&manager);device=wl_data_device_manager_get_data_device(manager,seat);wl_data_device_add_listener(device,&device_listener,NULL);rounds();puts("READY");fflush(stdout);
    char cmd[64];
    for(;;){
        CHECK(wl_display_dispatch_pending(display)>=0&&wl_display_flush(display)>=0);
        struct pollfd p[3]={{wl_display_get_fd(display),POLLIN,0},{STDIN_FILENO,POLLIN,0},{read_fd,POLLIN,0}};
        if(poll(p,3,-1)<0){CHECK(errno==EINTR);continue;}
        if(p[0].revents&(POLLERR|POLLHUP))return 4;
        if(p[0].revents&POLLIN)CHECK(wl_display_dispatch(display)>=0);
        if(p[2].fd>=0&&p[2].fd==read_fd&&(p[2].revents&(POLLIN|POLLHUP|POLLERR)))consume();
        if(p[1].revents&(POLLIN|POLLHUP)){
            if(!fgets(cmd,sizeof(cmd),stdin))break;cmd[strcspn(cmd,"\r\n")]=0;if(!strcmp(cmd,"quit"))break;
            if(!strcmp(cmd,"make"))make_window();else if(!strcmp(cmd,"frame"))request_frame();
            else if(!strcmp(cmd,"arm")){CHECK(sender&&!started&&!armed);armed=1;}
            else if(!strcmp(cmd,"offset")){
                CHECK(drag_frame_fixture&&sender&&started==1&&source&&icon&&icon_buffer&&!icon_frame);
                wl_surface_attach(icon,icon_buffer,0,0);wl_surface_offset(icon,-4,-4);wl_surface_damage(icon,0,0,64,64);
                icon_frame=wl_surface_frame(icon);wl_callback_add_listener(icon_frame,&frame_listener,NULL);wl_surface_commit(icon);
            }else CHECK(!strcmp(cmd,"status"));rounds();report(cmd);
        }
    }
    CHECK(read_fd<0);wl_display_disconnect(display);return 0;
}

// Synthetic wl_shm pool churn; keep real client mappings until explicitly
// destroyed to distinguish shared ownership from compositor retention.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <sys/mman.h>
#include <unistd.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xdg-shell.h"
static struct wl_display *d;
static struct wl_compositor *comp;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct wl_surface *surface;
static struct xdg_surface *xdg;
static struct xdg_toplevel *top;
struct buffer { struct wl_buffer *wl; void* map; size_t len; int done; };
static struct buffer buffers[64];
#ifdef MYWM_REPEAT_RENDER_LOAD
static int width=1600,height=900;
#else
static int width=640,height=360;
#endif
static int count, current=-1, configs, frames, suspended;
static struct wl_callback *frame;
static void released(void*p,struct wl_buffer*w){((struct buffer*)p)->done=1;}
static const struct wl_buffer_listener buffer_l={.release=released};
static void drop(int i){
    struct buffer*b=&buffers[i];if(!b->wl)return;
    wl_buffer_destroy(b->wl);munmap(b->map,b->len);*b=(struct buffer){};
}
static void frame_done(void*p,struct wl_callback*c,uint32_t time){frames++;wl_callback_destroy(c);frame=NULL;}
static const struct wl_callback_listener frame_l={.done=frame_done};
static void attach(void){
    int i=0;while(i<64&&buffers[i].wl)i++;
    if(i==64)abort();
    struct buffer *b=&buffers[i];
    size_t n=(size_t)width*height*4;
    int fd=memfd_create("mywm-synthetic-shm",MFD_CLOEXEC);
    if(fd<0||ftruncate(fd,n))abort();
    void*p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(p==MAP_FAILED)abort();
    uint32_t *pixels=p;
    for(size_t k=0;k<n/4;k++)pixels[k]=0xff446688u+(uint32_t)(count&31);
    struct wl_shm_pool*pool=wl_shm_create_pool(shm,fd,n);
    b->wl=wl_shm_pool_create_buffer(pool,0,width,height,width*4,WL_SHM_FORMAT_ARGB8888);
    b->map=p;b->len=n;b->done=0;
    wl_buffer_add_listener(b->wl,&buffer_l,b);
    wl_shm_pool_destroy(pool);close(fd);
    wl_surface_attach(surface,b->wl,0,0);wl_surface_damage(surface,0,0,width,height);
    if(!frame){frame=wl_surface_frame(surface);wl_callback_add_listener(frame,&frame_l,NULL);}
    wl_surface_commit(surface);
    current=i;count++;
}
static void ping(void*p,struct xdg_wm_base*x,uint32_t s){xdg_wm_base_pong(x,s);}
static const struct xdg_wm_base_listener wm_l={.ping=ping};
static void global(void*p,struct wl_registry*r,uint32_t name,const char*iface,uint32_t version){
    if(!strcmp(iface,"wl_compositor"))comp=wl_registry_bind(r,name,&wl_compositor_interface,4);
    else if(!strcmp(iface,"wl_shm"))shm=wl_registry_bind(r,name,&wl_shm_interface,1);
    else if(!strcmp(iface,"xdg_wm_base")){wm=wl_registry_bind(r,name,&xdg_wm_base_interface,version<6?version:6);xdg_wm_base_add_listener(wm,&wm_l,NULL);}
}
static void global_remove(void*p,struct wl_registry*r,uint32_t name){}
static const struct wl_registry_listener reg_l={.global=global,.global_remove=global_remove};
static void top_cfg(void*p,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*a){
    // This fixture intentionally chooses a fixed natural buffer size, while
    // the compositor can position it as a floating window via IPC.
    suspended=0;uint32_t*v;wl_array_for_each(v,a)if(*v==XDG_TOPLEVEL_STATE_SUSPENDED)suspended=1;
}
static void top_close(void*p,struct xdg_toplevel*t){}
static void top_bounds(void*p,struct xdg_toplevel*t,int32_t w,int32_t h){}
static void top_caps(void*p,struct xdg_toplevel*t,struct wl_array*a){}
static const struct xdg_toplevel_listener top_l={.configure=top_cfg,.close=top_close,.configure_bounds=top_bounds,.wm_capabilities=top_caps};
static void configure(void*p,struct xdg_surface*s,uint32_t serial){
    configs++;xdg_surface_ack_configure(s,serial);
    if(current<0)attach();
    else wl_surface_commit(surface);
}
static const struct xdg_surface_listener surf_l={.configure=configure};
static void rounds(void){if(wl_display_roundtrip(d)<0||wl_display_roundtrip(d)<0)exit(4);}
static void create(void){
    surface=wl_compositor_create_surface(comp);
    xdg=xdg_wm_base_get_xdg_surface(wm,surface);xdg_surface_add_listener(xdg,&surf_l,NULL);
    top=xdg_surface_get_toplevel(xdg);xdg_toplevel_add_listener(top,&top_l,NULL);
    xdg_toplevel_set_title(top,"synthetic-shm-churn");xdg_toplevel_set_min_size(top,width,height);xdg_toplevel_set_max_size(top,width,height);
    wl_surface_commit(surface);rounds();
}
static void destroy(void){
    if(frame){wl_callback_destroy(frame);frame=NULL;}
    xdg_toplevel_destroy(top);xdg_surface_destroy(xdg);wl_surface_destroy(surface);
    for(int i=0;i<64;i++)drop(i);
    current=-1;rounds();
}
static void report(char*cmd){
    int live=0,retired=0;
    for(int i=0;i<64;i++)if(buffers[i].wl){live++;retired+=buffers[i].done;}
    printf("DONE %s %d %d %d %d %d %d\n",cmd,count,live,retired,frames,configs,suspended);fflush(stdout);
}
int main(void){
    d=wl_display_connect(NULL);if(!d)return 1;
    struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&reg_l,NULL);rounds();
    if(!comp||!shm||!wm)return 2;
    puts("READY");fflush(stdout);
    char cmd[100];
    while(1){
        if(wl_display_dispatch_pending(d)<0||wl_display_flush(d)<0)return 4;
        struct pollfd p[2]={{wl_display_get_fd(d),POLLIN,0},{STDIN_FILENO,POLLIN,0}};
        if(poll(p,2,-1)<0)continue;
        if(p[0].revents&POLLIN)if(wl_display_dispatch(d)<0)return 4;
        if(p[1].revents&(POLLIN|POLLHUP)){
            if(!fgets(cmd,sizeof(cmd),stdin))break;cmd[strcspn(cmd,"\r\n")]=0;
            if(!strcmp(cmd,"quit"))break;
            if(!strcmp(cmd,"make"))create();
            else if(!strcmp(cmd,"retain"))attach();
            else if(!strcmp(cmd,"replace")){
                int old=current;attach();rounds();if(old>=0)drop(old);
            }else if(!strcmp(cmd,"resize")){
                int old=current;
                width=width==640?800:640;height=width==640?360:450;
                xdg_toplevel_set_min_size(top,width,height);xdg_toplevel_set_max_size(top,width,height);
                attach();rounds();if(old>=0)drop(old);
            }else if(!strcmp(cmd,"discard")){
                for(int i=0;i<64;i++)if(i!=current)drop(i);
            }else if(!strcmp(cmd,"destroy"))destroy();
            else if(strcmp(cmd,"status"))return 5;
            rounds();report(cmd);
        }
    }
    wl_display_disconnect(d);return 0;
}

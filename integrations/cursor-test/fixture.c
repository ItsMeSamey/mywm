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
#include "cursor-shape-v1.h"

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct wl_pointer *pointer;
static struct xdg_wm_base *wm;
static struct wp_cursor_shape_manager_v1 *manager;
static struct wp_cursor_shape_device_v1 *device;
static struct wl_surface *window;
static uint32_t enter_serial;
static int configured, frame_done;

static struct wl_buffer *buffer(int w,int h,uint32_t color){
    int fd=memfd_create("cursor-fixture",MFD_CLOEXEC);size_t n=(size_t)w*h*4;
    if(fd<0||ftruncate(fd,n))exit(2);
    uint32_t *p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);if(p==MAP_FAILED)exit(2);
    for(size_t i=0;i<n/4;i++)p[i]=color;
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,n);
    struct wl_buffer *b=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);munmap(p,n);close(fd);return b;
}
static void ping(void *d,struct xdg_wm_base *w,uint32_t s){xdg_wm_base_pong(w,s);}
static const struct xdg_wm_base_listener wm_l={.ping=ping};
static void configure(void *d,struct xdg_surface *s,uint32_t serial){
    xdg_surface_ack_configure(s,serial);
    if(!configured){configured=1;struct wl_buffer *b=buffer(400,300,0xff222222);wl_surface_attach(window,b,0,0);wl_surface_damage(window,0,0,400,300);wl_surface_commit(window);puts("WINDOW_READY");fflush(stdout);}
}
static const struct xdg_surface_listener surf_l={.configure=configure};
static void top_config(void*d,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*a){}
static void top_close(void*d,struct xdg_toplevel*t){exit(3);}
static const struct xdg_toplevel_listener top_l={.configure=top_config,.close=top_close};
static void enter(void *d,struct wl_pointer *p,uint32_t serial,struct wl_surface*s,wl_fixed_t x,wl_fixed_t y){if(s==window)enter_serial=serial;}
static void leave(void*d,struct wl_pointer*p,uint32_t serial,struct wl_surface*s){enter_serial=0;}
static void motion(void*d,struct wl_pointer*p,uint32_t time,wl_fixed_t x,wl_fixed_t y){}
static void button(void*d,struct wl_pointer*p,uint32_t serial,uint32_t time,uint32_t b,uint32_t s){}
static void axis(void*d,struct wl_pointer*p,uint32_t t,uint32_t a,wl_fixed_t v){}
static const struct wl_pointer_listener ptr_l={.enter=enter,.leave=leave,.motion=motion,.button=button,.axis=axis};
static void caps(void*d,struct wl_seat*s,uint32_t caps){if((caps&WL_SEAT_CAPABILITY_POINTER)&&!pointer){pointer=wl_seat_get_pointer(s);wl_pointer_add_listener(pointer,&ptr_l,NULL);}}
static const struct wl_seat_listener seat_l={.capabilities=caps};
static void global(void*d,struct wl_registry*r,uint32_t name,const char*iface,uint32_t version){
    if(!strcmp(iface,"wl_compositor"))compositor=wl_registry_bind(r,name,&wl_compositor_interface,4);
    else if(!strcmp(iface,"wl_shm"))shm=wl_registry_bind(r,name,&wl_shm_interface,1);
    else if(!strcmp(iface,"wl_seat")){seat=wl_registry_bind(r,name,&wl_seat_interface,1);wl_seat_add_listener(seat,&seat_l,NULL);}
    else if(!strcmp(iface,"xdg_wm_base")){wm=wl_registry_bind(r,name,&xdg_wm_base_interface,1);xdg_wm_base_add_listener(wm,&wm_l,NULL);}
    else if(!strcmp(iface,"wp_cursor_shape_manager_v1"))manager=wl_registry_bind(r,name,&wp_cursor_shape_manager_v1_interface,1);
}
static void remove_global(void*d,struct wl_registry*r,uint32_t n){}
static const struct wl_registry_listener reg_l={.global=global,.global_remove=remove_global};
static void done(void*d,struct wl_callback*c,uint32_t t){frame_done=1;wl_callback_destroy(c);}
static const struct wl_callback_listener done_l={.done=done};
static void pump(){
    if(wl_display_dispatch_pending(display)<0||wl_display_flush(display)<0)exit(4);
    struct pollfd p={wl_display_get_fd(display),POLLIN,0};
    if(poll(&p,1,20)>0&&wl_display_dispatch(display)<0)exit(4);
}
int main(){
    display=wl_display_connect(NULL);if(!display)return 1;struct wl_registry*r=wl_display_get_registry(display);wl_registry_add_listener(r,&reg_l,NULL);
    wl_display_roundtrip(display);wl_display_roundtrip(display);
    if(!compositor||!shm||!wm||!manager||!pointer){fprintf(stderr,"Missing required cursor protocol global\n");return 5;}
    puts("CURSOR_SHAPE_GLOBAL_PASS");fflush(stdout);
    window=wl_compositor_create_surface(compositor);struct xdg_surface*s=xdg_wm_base_get_xdg_surface(wm,window);xdg_surface_add_listener(s,&surf_l,NULL);
    struct xdg_toplevel*t=xdg_surface_get_toplevel(s);xdg_toplevel_add_listener(t,&top_l,NULL);xdg_toplevel_set_title(t,"MyWM cursor fixture");wl_surface_commit(window);
    for(int i=0;i<250&&!enter_serial;i++)pump();if(!enter_serial)return 6;
    device=wp_cursor_shape_manager_v1_get_pointer(manager,pointer);
    wp_cursor_shape_device_v1_set_shape(device,enter_serial,WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT);
    if(wl_display_roundtrip(display)<0)return 7;
    puts("NAMED_CURSOR_REQUEST_PASS");fflush(stdout);
    struct wl_surface*cursor=wl_compositor_create_surface(compositor);struct wl_buffer*b=buffer(16,16,0xffff0000);
    wl_pointer_set_cursor(pointer,enter_serial,cursor,4,6);
    wl_surface_attach(cursor,b,0,0);wl_surface_damage(cursor,0,0,16,16);
    struct wl_callback*cb=wl_surface_frame(cursor);wl_callback_add_listener(cb,&done_l,NULL);wl_surface_commit(cursor);
    for(int i=0;i<100&&!frame_done;i++)pump();if(!frame_done){fprintf(stderr,"Cursor surface frame not presented\n");return 8;}
    puts("CLIENT_CURSOR_FRAME_PASS");fflush(stdout);
    wl_pointer_set_cursor(pointer,enter_serial,NULL,0,0);if(wl_display_roundtrip(display)<0)return 9;
    puts("HIDDEN_CURSOR_REQUEST_PASS");fflush(stdout);return 0;
}

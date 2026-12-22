#define _GNU_SOURCE
#include <wayland-client.h>
#include "xdg-shell.h"
#include <sys/mman.h>
#include <unistd.h>
#include <stdlib.h>
#include <stdint.h>
static struct wl_compositor *comp;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct wl_surface *surf;
static int width=640,height=480;
static void ping(void *d,struct xdg_wm_base *w,uint32_t s){xdg_wm_base_pong(w,s);}
static const struct xdg_wm_base_listener wl={ping};
static void global(void*d,struct wl_registry*r,uint32_t n,const char*i,uint32_t v){
 if(!__builtin_strcmp(i,"wl_compositor"))comp=wl_registry_bind(r,n,&wl_compositor_interface,1);
 if(!__builtin_strcmp(i,"wl_shm"))shm=wl_registry_bind(r,n,&wl_shm_interface,1);
 if(!__builtin_strcmp(i,"xdg_wm_base")){wm=wl_registry_bind(r,n,&xdg_wm_base_interface,1);xdg_wm_base_add_listener(wm,&wl,0);}
}
static void remove_global(void*d,struct wl_registry*r,uint32_t n){}
static const struct wl_registry_listener rl={global,remove_global};
static void configure(void*d,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*a){if(w>0)width=w;if(h>0)height=h;}
static void close_top(void*d,struct xdg_toplevel*t){exit(0);}
static const struct xdg_toplevel_listener tl={.configure=configure,.close=close_top};
static void configured(void*d,struct xdg_surface*x,uint32_t serial){
 xdg_surface_ack_configure(x,serial);
 int size=width*height*4,fd=memfd_create("fixture",0);ftruncate(fd,size);
 struct wl_shm_pool*p=wl_shm_create_pool(shm,fd,size);
 struct wl_buffer*b=wl_shm_pool_create_buffer(p,0,width,height,width*4,WL_SHM_FORMAT_XRGB8888);
 wl_surface_attach(surf,b,0,0);wl_surface_damage(surf,0,0,width,height);wl_surface_commit(surf);
 wl_shm_pool_destroy(p);close(fd);
}
static const struct xdg_surface_listener sl={configured};
int main(){struct wl_display*d=wl_display_connect(0);if(!d)return 1;
 struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&rl,0);wl_display_roundtrip(d);
 surf=wl_compositor_create_surface(comp);struct xdg_surface*x=xdg_wm_base_get_xdg_surface(wm,surf);xdg_surface_add_listener(x,&sl,0);
 struct xdg_toplevel*t=xdg_surface_get_toplevel(x);xdg_toplevel_add_listener(t,&tl,0);wl_surface_commit(surf);
 while(wl_display_dispatch(d)>=0){}return 0;}

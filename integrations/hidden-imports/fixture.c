// A client which acknowledges configure events but attaches pixels exactly once.
#define _GNU_SOURCE
#include <wayland-client.h>
#include "xdg-shell.h"
#include <sys/mman.h>
#include <unistd.h>
#include <stdlib.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
static struct wl_compositor *comp;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct wl_surface *surf;
static int width=640,height=480,attached=0,destroy_buffer=0;
static void ping(void *d,struct xdg_wm_base *w,uint32_t s){xdg_wm_base_pong(w,s);}
static const struct xdg_wm_base_listener wl={ping};
static void global(void*d,struct wl_registry*r,uint32_t n,const char*i,uint32_t v){
 if(!strcmp(i,"wl_compositor"))comp=wl_registry_bind(r,n,&wl_compositor_interface,1);
 if(!strcmp(i,"wl_shm"))shm=wl_registry_bind(r,n,&wl_shm_interface,1);
 if(!strcmp(i,"xdg_wm_base")){wm=wl_registry_bind(r,n,&xdg_wm_base_interface,1);xdg_wm_base_add_listener(wm,&wl,0);}
}
static void remove_global(void*d,struct wl_registry*r,uint32_t n){}
static const struct wl_registry_listener rl={global,remove_global};
static void configure(void*d,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*a){
 if(w>0)width=w;if(h>0)height=h;
}
static void close_top(void*d,struct xdg_toplevel*t){exit(0);}
static const struct xdg_toplevel_listener tl={.configure=configure,.close=close_top};
static void released(void*d,struct wl_buffer*b){ puts("RELEASE"); fflush(stdout); }
static const struct wl_buffer_listener bl={released};
static void configured(void*d,struct xdg_surface*x,uint32_t serial){
 xdg_surface_ack_configure(x,serial);
 if(attached)return;
 attached=1;
 int size=width*height*4,fd=memfd_create("hidden-fixture",0);
 if(fd<0||ftruncate(fd,size)<0)exit(2);
 uint32_t *pixels=mmap(NULL,size,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
 if(pixels==MAP_FAILED)exit(2);
 for(int j=0;j<height;j++) for(int i=0;i<width;i++) pixels[j*width+i]=0xff2a78bb;
 struct wl_shm_pool*p=wl_shm_create_pool(shm,fd,size);
 struct wl_buffer*b=wl_shm_pool_create_buffer(p,0,width,height,width*4,WL_SHM_FORMAT_XRGB8888);
 wl_buffer_add_listener(b,&bl,0);
 wl_surface_attach(surf,b,0,0);wl_surface_damage(surf,0,0,width,height);wl_surface_commit(surf);
 if(destroy_buffer)wl_buffer_destroy(b);
 wl_shm_pool_destroy(p);munmap(pixels,size);close(fd);
 printf("ATTACH %dx%d\n",width,height);fflush(stdout);
}
static const struct xdg_surface_listener sl={configured};
int main(int argc,char **argv){
 destroy_buffer=argc>1&&!strcmp(argv[1],"destroy");
 struct wl_display*d=wl_display_connect(0);if(!d)return 1;
 struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&rl,0);
 wl_display_roundtrip(d);
 surf=wl_compositor_create_surface(comp);struct xdg_surface*x=xdg_wm_base_get_xdg_surface(wm,surf);xdg_surface_add_listener(x,&sl,0);
 struct xdg_toplevel*t=xdg_surface_get_toplevel(x);xdg_toplevel_set_title(t,"Hidden import fixture");xdg_toplevel_add_listener(t,&tl,0);
 wl_surface_commit(surf);
 while(wl_display_dispatch(d)>=0){}return 0;
}

// Real DMA-BUF shared by two xdg-toplevels; attach once per surface, never redraw.
// An isolated compositor owns the only Wayland connection. Open render node only.
#define _GNU_SOURCE
#include <wayland-client.h>
#include "xdg-shell.h"
#include "linux-dmabuf.h"
#include <gbm.h>
#include <drm_fourcc.h>
#include <linux/dma-buf.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#define WIDTH 640
#define HEIGHT 480
#define PIXEL UINT32_C(0xff2a78bb)
static struct wl_compositor *compositor;
static struct xdg_wm_base *wm;
static struct zwp_linux_dmabuf_v1 *dmabuf;
static struct wl_buffer *shared;
static unsigned has_linear,has_implicit,failed;
struct win { struct wl_surface *surface; struct xdg_surface *xdg; struct xdg_toplevel *top; unsigned attached; const char *name; };
static struct win windows[2]={{.name="A"},{.name="B"}};

static void skip(const char *why){fprintf(stderr,"SKIP DMA-BUF: %s\n",why);exit(77);}
static void ping(void *d,struct xdg_wm_base *w,uint32_t serial){xdg_wm_base_pong(w,serial);}
static const struct xdg_wm_base_listener wm_listener={.ping=ping};
static void format(void*d,struct zwp_linux_dmabuf_v1*o,uint32_t f){if(f==DRM_FORMAT_XRGB8888)has_implicit=1;}
static void modifier(void*d,struct zwp_linux_dmabuf_v1*o,uint32_t f,uint32_t hi,uint32_t lo){
 uint64_t m=(uint64_t)hi<<32|lo;
 if(f==DRM_FORMAT_XRGB8888){has_linear|=m==DRM_FORMAT_MOD_LINEAR;has_implicit|=m==DRM_FORMAT_MOD_INVALID;}
}
static const struct zwp_linux_dmabuf_v1_listener dma_listener={.format=format,.modifier=modifier};
static void global(void*d,struct wl_registry*r,uint32_t n,const char*i,uint32_t v){
 if(!strcmp(i,"wl_compositor"))compositor=wl_registry_bind(r,n,&wl_compositor_interface,1);
 if(!strcmp(i,"xdg_wm_base")){wm=wl_registry_bind(r,n,&xdg_wm_base_interface,1);xdg_wm_base_add_listener(wm,&wm_listener,NULL);}
 if(!strcmp(i,"zwp_linux_dmabuf_v1")){
   dmabuf=wl_registry_bind(r,n,&zwp_linux_dmabuf_v1_interface,v<3?v:3);
   zwp_linux_dmabuf_v1_add_listener(dmabuf,&dma_listener,NULL);
 }
}
static void remove_global(void*d,struct wl_registry*r,uint32_t n){}
static const struct wl_registry_listener registry_listener={.global=global,.global_remove=remove_global};
static void released(void*d,struct wl_buffer*b){puts("RELEASE (not asserted for shared wl_buffer)");fflush(stdout);}
static const struct wl_buffer_listener buffer_listener={.release=released};
static void created(void*d,struct zwp_linux_buffer_params_v1*p,struct wl_buffer*b){
 shared=b;wl_buffer_add_listener(b,&buffer_listener,NULL);zwp_linux_buffer_params_v1_destroy(p);
}
static void rejected(void*d,struct zwp_linux_buffer_params_v1*p){failed=1;zwp_linux_buffer_params_v1_destroy(p);}
static const struct zwp_linux_buffer_params_v1_listener param_listener={.created=created,.failed=rejected};
static void configure_top(void*d,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*a){}
static void close_top(void*d,struct xdg_toplevel*t){exit(0);}
static const struct xdg_toplevel_listener top_listener={.configure=configure_top,.close=close_top};
static void configure(void*d,struct xdg_surface*x,uint32_t serial){
 struct win*w=d;
 xdg_surface_ack_configure(x,serial);
 if(w->attached)return;
 w->attached=1;
 wl_surface_attach(w->surface,shared,0,0);
 wl_surface_damage(w->surface,0,0,WIDTH,HEIGHT);
 wl_surface_commit(w->surface);
 printf("ATTACH %s %dx%d\n",w->name,WIDTH,HEIGHT);fflush(stdout);
}
static const struct xdg_surface_listener xdg_listener={.configure=configure};
static void fill(void*data,uint32_t stride){
 for(unsigned y=0;y<HEIGHT;y++){
   uint32_t*row=(uint32_t*)((char*)data+y*stride);
   for(unsigned x=0;x<WIDTH;x++)row[x]=PIXEL;
 }
}
static int populate(struct gbm_bo*bo,int fd,uint32_t stride,uint32_t offset){
 uint32_t mapped_stride=0;void*map_token=NULL;
 void*map=gbm_bo_map(bo,0,0,WIDTH,HEIGHT,GBM_BO_TRANSFER_WRITE,&mapped_stride,&map_token);
 if(map&&map!=MAP_FAILED){
   if(mapped_stride<WIDTH*4){gbm_bo_unmap(bo,map_token);return -1;}
   fill(map,mapped_stride);gbm_bo_unmap(bo,map_token);return 0;
 }
 // Some external-only linear layouts support ordinary DMA-BUF mmap instead.
 size_t bytes=(size_t)offset+(size_t)stride*HEIGHT;
 off_t actual=lseek(fd,0,SEEK_END);
 if(actual<0||(uint64_t)actual<bytes)return -1;
 map=mmap(NULL,bytes,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
 if(map==MAP_FAILED)return -1;
 struct dma_buf_sync sync={.flags=DMA_BUF_SYNC_START|DMA_BUF_SYNC_WRITE};
 int ret=ioctl(fd,DMA_BUF_IOCTL_SYNC,&sync);
 if(ret==0){
   fill((char*)map+offset,stride);
   sync.flags=DMA_BUF_SYNC_END|DMA_BUF_SYNC_WRITE;
   ret=ioctl(fd,DMA_BUF_IOCTL_SYNC,&sync);
 }
 munmap(map,bytes);return ret;
}
int main(int argc,char**argv){
 if(argc!=2||strncmp(argv[1],"/dev/dri/renderD",16))skip("pass an explicit DRM render node (never a card)");
 struct wl_display*d=wl_display_connect(NULL);
 if(!d)return 1;
 struct wl_registry*r=wl_display_get_registry(d);
 wl_registry_add_listener(r,&registry_listener,NULL);
 if(wl_display_roundtrip(d)<0||wl_display_roundtrip(d)<0)return 1;
 if(!compositor||!wm||!dmabuf)skip("compositor does not advertise Linux DMA-BUF");
 if(!has_linear&&!has_implicit)skip("no advertised linear/implicit XRGB8888");
 int render_fd=open(argv[1],O_RDWR|O_CLOEXEC);
 if(render_fd<0)skip("render node unavailable");
 struct gbm_device*dev=gbm_create_device(render_fd);
 if(!dev)skip("GBM device unavailable");
 uint64_t linear=DRM_FORMAT_MOD_LINEAR;
 struct gbm_bo*bo=gbm_bo_create_with_modifiers2(dev,WIDTH,HEIGHT,GBM_FORMAT_XRGB8888,&linear,1,GBM_BO_USE_RENDERING);
 if(!bo)bo=gbm_bo_create(dev,WIDTH,HEIGHT,GBM_FORMAT_XRGB8888,GBM_BO_USE_LINEAR|GBM_BO_USE_RENDERING);
 if(!bo)bo=gbm_bo_create(dev,WIDTH,HEIGHT,GBM_FORMAT_XRGB8888,GBM_BO_USE_LINEAR);
 if(!bo||gbm_bo_get_plane_count(bo)!=1)skip("single-plane linear GBM allocation unavailable");
 uint64_t actual_mod=gbm_bo_get_modifier(bo);
 if(actual_mod!=DRM_FORMAT_MOD_LINEAR&&actual_mod!=DRM_FORMAT_MOD_INVALID)skip("allocator did not provide linear BO");
 uint64_t wire_mod=(actual_mod==DRM_FORMAT_MOD_LINEAR&&has_linear)?DRM_FORMAT_MOD_LINEAR:DRM_FORMAT_MOD_INVALID;
 if(wire_mod==DRM_FORMAT_MOD_INVALID&&!has_implicit)skip("implicit modifier not advertised");
 int fd=gbm_bo_get_fd_for_plane(bo,0);
 uint32_t stride=gbm_bo_get_stride_for_plane(bo,0),offset=gbm_bo_get_offset(bo,0);
 if(fd<0||stride<WIDTH*4||populate(bo,fd,stride,offset)<0)skip("CPU-writeable real DMA-BUF unavailable");
 struct zwp_linux_buffer_params_v1*p=zwp_linux_dmabuf_v1_create_params(dmabuf);
 zwp_linux_buffer_params_v1_add_listener(p,&param_listener,NULL);
 zwp_linux_buffer_params_v1_add(p,fd,0,offset,stride,(uint32_t)(wire_mod>>32),(uint32_t)wire_mod);
 close(fd);zwp_linux_buffer_params_v1_create(p,WIDTH,HEIGHT,DRM_FORMAT_XRGB8888,0);
 while(!shared&&!failed){if(wl_display_dispatch(d)<0)return 1;}
 if(failed)skip("compositor rejected this DMA-BUF import");
 printf("DMABUF_CREATED modifier=%#llx stride=%u node=%s\n",(unsigned long long)wire_mod,stride,argv[1]);fflush(stdout);
 for(int i=0;i<2;i++){
   struct win*w=&windows[i];w->surface=wl_compositor_create_surface(compositor);
   w->xdg=xdg_wm_base_get_xdg_surface(wm,w->surface);xdg_surface_add_listener(w->xdg,&xdg_listener,w);
   w->top=xdg_surface_get_toplevel(w->xdg);xdg_toplevel_add_listener(w->top,&top_listener,w);
   xdg_toplevel_set_title(w->top,i?"Shared DMA-BUF B":"Shared DMA-BUF A");
   xdg_toplevel_set_app_id(w->top,i?"test.dmabuf.b":"test.dmabuf.a");
   wl_surface_commit(w->surface);
 }
 while(wl_display_dispatch(d)>=0){}
 return 0;
}

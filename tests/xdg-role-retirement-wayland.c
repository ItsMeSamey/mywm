// Focused private synthetic Wayland role retirement fixture.
// Requires an isolated compositor socket, parent runner, and bounded timeout.
// No native input, capture, protocol shortcuts, GPU or real user data.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <sys/mman.h>
#include <unistd.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xdg-shell.h"
static struct wl_display *d;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static void check(int ok,const char *what){if(!ok){fprintf(stderr,"FAIL %s\n",what);exit(1);}}
static void sync_display(void){check(wl_display_roundtrip(d)>=0,"Wayland roundtrip");}
static void ping(void *x,struct xdg_wm_base *w,uint32_t serial){(void)x;xdg_wm_base_pong(w,serial);}
static const struct xdg_wm_base_listener wm_l={.ping=ping};
static void global(void*x,struct wl_registry*r,uint32_t n,const char*i,uint32_t v){
 (void)x;
 if(!strcmp(i,"wl_compositor"))compositor=wl_registry_bind(r,n,&wl_compositor_interface,v<4?v:4);
 else if(!strcmp(i,"wl_shm"))shm=wl_registry_bind(r,n,&wl_shm_interface,1);
 else if(!strcmp(i,"xdg_wm_base")){wm=wl_registry_bind(r,n,&xdg_wm_base_interface,v<6?v:6);xdg_wm_base_add_listener(wm,&wm_l,0);}
}
static void gone(void*x,struct wl_registry*r,uint32_t n){(void)x;(void)r;(void)n;}
static const struct wl_registry_listener reg_l={.global=global,.global_remove=gone};
struct win{struct wl_surface*s;struct xdg_surface*x;struct xdg_toplevel*t;struct xdg_popup*p;struct wl_buffer*b;unsigned config,frames,releases;int width,height;};
static void configure(void *data,struct xdg_surface*x,uint32_t serial){struct win*w=data;xdg_surface_ack_configure(x,serial);w->config++;}
static const struct xdg_surface_listener xdg_l={.configure=configure};
static void top_config(void*x,struct xdg_toplevel*t,int32_t a,int32_t b,struct wl_array*s){(void)x;(void)t;(void)a;(void)b;(void)s;}
static void top_close(void*x,struct xdg_toplevel*t){(void)x;(void)t;}
static void top_bounds(void*x,struct xdg_toplevel*t,int32_t a,int32_t b){(void)x;(void)t;(void)a;(void)b;}
static void top_caps(void*x,struct xdg_toplevel*t,struct wl_array*a){(void)x;(void)t;(void)a;}
static const struct xdg_toplevel_listener top_l={.configure=top_config,.close=top_close,.configure_bounds=top_bounds,.wm_capabilities=top_caps};
static void pop_config(void*x,struct xdg_popup*p,int32_t a,int32_t b,int32_t c,int32_t e){(void)x;(void)p;(void)a;(void)b;(void)c;(void)e;}
static void popup_done(void*x,struct xdg_popup*p){(void)x;(void)p;check(0,"unexpected popup_done");}
static void repositioned(void*x,struct xdg_popup*p,uint32_t t){(void)x;(void)p;(void)t;}
static const struct xdg_popup_listener pop_l={.configure=pop_config,.popup_done=popup_done,.repositioned=repositioned};
static void released(void*x,struct wl_buffer*b){(void)b;((struct win*)x)->releases++;}
static const struct wl_buffer_listener buf_l={.release=released};
static void frame_done(void*x,struct wl_callback*c,uint32_t ms){(void)ms;((struct win*)x)->frames++;wl_callback_destroy(c);}
static const struct wl_callback_listener frame_l={.done=frame_done};
static void wait_increment(unsigned*value,unsigned before,const char*what){for(int i=0;i<150&&*value==before;i++){sync_display();usleep(10000);}check(*value==before+1,what);}
static void wait_configure(unsigned*value,unsigned before,const char*what){for(int i=0;i<150&&*value==before;i++){sync_display();usleep(10000);}check(*value>before,what);}
static void create_buffer(struct win*w){
 int width=w->width,height=w->height;size_t n=(size_t)width*height*4;int fd=memfd_create("mywm-role-retirement",MFD_CLOEXEC);
 check(fd>=0&&!ftruncate(fd,n),"synthetic buffer allocation");
 uint32_t *pixels=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);check(pixels!=MAP_FAILED,"mapping");
 for(size_t i=0;i<n/4;i++)pixels[i]=0xff245e7a;
 struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,n);
 w->b=wl_shm_pool_create_buffer(pool,0,width,height,width*4,WL_SHM_FORMAT_ARGB8888);
 wl_buffer_add_listener(w->b,&buf_l,w);wl_shm_pool_destroy(pool);munmap(pixels,n);close(fd);
}
static void create_surface(struct win*w,int width,int height){
 w->width=width;w->height=height;w->s=wl_compositor_create_surface(compositor);
 w->x=xdg_wm_base_get_xdg_surface(wm,w->s);xdg_surface_add_listener(w->x,&xdg_l,w);
 create_buffer(w);
}
static void map(struct win*w){
 unsigned before=w->frames;
 wl_surface_attach(w->s,w->b,0,0);wl_surface_damage(w->s,0,0,w->width,w->height);
 struct wl_callback*c=wl_surface_frame(w->s);wl_callback_add_listener(c,&frame_l,w);
 xdg_surface_set_window_geometry(w->x,0,0,w->width,w->height);wl_surface_commit(w->s);
 wait_increment(&w->frames,before,"actual frame callback");
}
static void configure_top(struct win*w){
 unsigned before=w->config;
 w->t=xdg_surface_get_toplevel(w->x);xdg_toplevel_add_listener(w->t,&top_l,w);
 xdg_toplevel_set_title(w->t,"Role retirement fixture");
 // Initial role commit has no buffer request, even when the old role used
 // a buffer on this same retained wl_surface.
 wl_surface_commit(w->s);wait_configure(&w->config,before,"new role configure");
}
static void new_top(struct win*w){configure_top(w);map(w);}
static void configure_popup(struct win*w,struct win*parent){
 unsigned before=w->config;
 struct xdg_positioner*pos=xdg_wm_base_create_positioner(wm);
 xdg_positioner_set_size(pos,w->width,w->height);xdg_positioner_set_anchor_rect(pos,20,20,20,20);
 xdg_positioner_set_anchor(pos,XDG_POSITIONER_ANCHOR_BOTTOM_RIGHT);xdg_positioner_set_gravity(pos,XDG_POSITIONER_GRAVITY_BOTTOM_RIGHT);
 w->p=xdg_surface_get_popup(w->x,parent->x,pos);xdg_popup_add_listener(w->p,&pop_l,w);xdg_positioner_destroy(pos);
 wl_surface_commit(w->s);wait_configure(&w->config,before,"popup configure");
}
static void new_popup(struct win*w,struct win*parent){configure_popup(w,parent);map(w);}

static void witness_frame(struct win*w){
 unsigned before=w->frames;
 struct wl_callback*c=wl_surface_frame(w->s);wl_callback_add_listener(c,&frame_l,w);wl_surface_damage(w->s,0,0,1,1);wl_surface_commit(w->s);
 wait_increment(&w->frames,before,"witness frame after exact role destroy");
}
static void settle(void){for(int i=0;i<40;i++){sync_display();usleep(25000);}}
static void report(const char*label,const char*phase,struct win*w){printf("OBS %s %s releases=%u frames=%u configs=%u\n",label,phase,w->releases,w->frames,w->config);}
static void destroy_role(struct win*w,int popup){if(popup){xdg_popup_destroy(w->p);w->p=0;}else{xdg_toplevel_destroy(w->t);w->t=0;}}
int main(int argc,char**argv){
 check(argc==2&&(!strcmp(argv[1],"top")||!strcmp(argv[1],"popup")),"case");setvbuf(stdout,0,_IONBF,0);
 int popup=!strcmp(argv[1],"popup");const char*label=argv[1];
 d=wl_display_connect(NULL);check(d!=0,"private display");
 struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&reg_l,0);sync_display();check(compositor&&shm&&wm,"required globals");
 struct win witness={0};create_surface(&witness,320,240);new_top(&witness);
 struct win target={0};create_surface(&target,popup?100:180,popup?80:120);
 if(popup)new_popup(&target,&witness);else new_top(&target);
 settle();report(label,"before", &target);check(target.releases==0,"held SHM before role destruction");
 struct wl_buffer*old=target.b;
 destroy_role(&target,popup);witness_frame(&witness);settle();report(label,"after_destroy_witness_frame",&target);
 check(target.releases==1,"role buffer released after witness frame and bounded settle");printf("RELEASE_OBSERVED %s\n",label);
 // Attempt the legal empty initial commit of a new same role. Never re-use
 // a buffer that is still held; allocate a distinct buffer for remapping.
 printf("REUSE_BEGIN %s\n",label);
 if(popup)configure_popup(&target,&witness);else configure_top(&target);
 settle();report(label,"after_empty_new_role",&target);
 struct win replacement={.width=target.width,.height=target.height};create_buffer(&replacement);
 target.b=replacement.b;map(&target);settle();report(label,"after_fresh_buffer",&target);
 printf("REUSE_FRAME %s old_releases=%u fresh_releases=%u\n",label,target.releases,replacement.releases);
 destroy_role(&target,popup);witness_frame(&witness);settle();
 check(replacement.releases==1,"fresh role buffer retires too");
 wl_buffer_destroy(old);wl_buffer_destroy(replacement.b);xdg_surface_destroy(target.x);wl_surface_destroy(target.s);
 xdg_toplevel_destroy(witness.t);wl_buffer_destroy(witness.b);xdg_surface_destroy(witness.x);wl_surface_destroy(witness.s);
 sync_display();wl_display_disconnect(d);printf("ROLE_RETIREMENT_COMPLETE %s\n",label);return 0;
}

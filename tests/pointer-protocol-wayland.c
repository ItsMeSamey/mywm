// Private nested Wayland relative-pointer and constraint lifetime probe.
#define _GNU_SOURCE
#include <wayland-client.h>
#include "xdg-shell.h"
#include "relative-pointer.h"
#include "pointer-constraints.h"
#include "pointer-gestures.h"
#include <sys/mman.h>
#include <unistd.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static struct wl_display *d;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct wl_keyboard *keyboard;
static struct wl_pointer *pointer;
static struct xdg_wm_base *wm;
struct window {struct wl_surface *surface;struct xdg_surface *xdg;struct xdg_toplevel *top;struct wl_buffer *buffer;int w,h,cw,ch,configured,dismissed;};
static struct window w[1];
static int kfocus=-1,pfocus=-1,buttons,keys,absolute,relative,locks,unlocks,confines,unconfines,gestures;
static unsigned left_press,left_release,right_press,right_release;
static uint64_t relative_time;
static wl_fixed_t px,py,dx,dy,rawx,rawy;
static struct zwp_relative_pointer_manager_v1 *relmgr;
static struct zwp_pointer_constraints_v1 *constraints;
static struct zwp_pointer_gestures_v1 *gesture_mgr;
static struct zwp_locked_pointer_v1 *locked;
static struct zwp_confined_pointer_v1 *confined;
static uint32_t pressed_serial;
static int id(struct wl_surface *s){for(int i=0;i<1;i++)if(w[i].surface==s)return i;return -1;}
static void ping(void *p,struct xdg_wm_base *b,uint32_t serial){xdg_wm_base_pong(b,serial);}
static const struct xdg_wm_base_listener wm_l={.ping=ping};
static void keymap(void*p,struct wl_keyboard*k,uint32_t format,int fd,uint32_t size){close(fd);}
static void enter(void*p,struct wl_keyboard*k,uint32_t serial,struct wl_surface*s,struct wl_array*a){kfocus=id(s);}
static void leave(void*p,struct wl_keyboard*k,uint32_t serial,struct wl_surface*s){if(kfocus==id(s))kfocus=-1;}
static void key(void*p,struct wl_keyboard*k,uint32_t serial,uint32_t t,uint32_t code,uint32_t state){if(state==WL_KEYBOARD_KEY_STATE_PRESSED)keys++;}
static void modifiers(void*p,struct wl_keyboard*k,uint32_t serial,uint32_t a,uint32_t b,uint32_t c,uint32_t g){}
static void repeat(void*p,struct wl_keyboard*k,int32_t rate,int32_t delay){}
static const struct wl_keyboard_listener k_l={.keymap=keymap,.enter=enter,.leave=leave,.key=key,.modifiers=modifiers,.repeat_info=repeat};
static void penter(void*p,struct wl_pointer*x,uint32_t serial,struct wl_surface*s,wl_fixed_t a,wl_fixed_t b){pfocus=id(s);px=a;py=b;}
static void pleave(void*p,struct wl_pointer*x,uint32_t serial,struct wl_surface*s){if(pfocus==id(s))pfocus=-1;}
static void motion(void*p,struct wl_pointer*x,uint32_t t,wl_fixed_t a,wl_fixed_t b){absolute++;px=a;py=b;}
static void button(void*p,struct wl_pointer*x,uint32_t serial,uint32_t t,uint32_t code,uint32_t state){
 if(state==WL_POINTER_BUTTON_STATE_PRESSED){pressed_serial=serial;buttons++;if(code==272)left_press++;if(code==273)right_press++;}
 else if(state==WL_POINTER_BUTTON_STATE_RELEASED){if(code==272)left_release++;if(code==273)right_release++;}
}
static void axis(void*p,struct wl_pointer*x,uint32_t t,uint32_t a,wl_fixed_t v){}
static void frame(void*p,struct wl_pointer*x){}
static void axis_source(void*p,struct wl_pointer*x,uint32_t source){}
static void axis_stop(void*p,struct wl_pointer*x,uint32_t t,uint32_t a){}
static void axis_discrete(void*p,struct wl_pointer*x,uint32_t axis,int32_t value){}
static const struct wl_pointer_listener p_l={.enter=penter,.leave=pleave,.motion=motion,.button=button,.axis=axis,.frame=frame,.axis_source=axis_source,.axis_stop=axis_stop,.axis_discrete=axis_discrete};
static void capabilities(void*p,struct wl_seat*s,uint32_t caps){if((caps&WL_SEAT_CAPABILITY_KEYBOARD)&&!keyboard){keyboard=wl_seat_get_keyboard(s);wl_keyboard_add_listener(keyboard,&k_l,NULL);}if((caps&WL_SEAT_CAPABILITY_POINTER)&&!pointer){pointer=wl_seat_get_pointer(s);wl_pointer_add_listener(pointer,&p_l,NULL);}}
static void seat_name(void*p,struct wl_seat*s,const char*n){}
static const struct wl_seat_listener seat_l={.capabilities=capabilities,.name=seat_name};
static void global(void*p,struct wl_registry*r,uint32_t name,const char*type,uint32_t v){
 if(!strcmp(type,"wl_compositor"))compositor=wl_registry_bind(r,name,&wl_compositor_interface,v<4?v:4);
 else if(!strcmp(type,"wl_shm"))shm=wl_registry_bind(r,name,&wl_shm_interface,1);
 else if(!strcmp(type,"wl_seat")){seat=wl_registry_bind(r,name,&wl_seat_interface,v<5?v:5);wl_seat_add_listener(seat,&seat_l,NULL);}
 else if(!strcmp(type,"zwp_relative_pointer_manager_v1"))relmgr=wl_registry_bind(r,name,&zwp_relative_pointer_manager_v1_interface,1);
 else if(!strcmp(type,"zwp_pointer_constraints_v1"))constraints=wl_registry_bind(r,name,&zwp_pointer_constraints_v1_interface,1);
 else if(!strcmp(type,"zwp_pointer_gestures_v1")&&v>=3)gesture_mgr=wl_registry_bind(r,name,&zwp_pointer_gestures_v1_interface,3);
 else if(!strcmp(type,"xdg_wm_base")){wm=wl_registry_bind(r,name,&xdg_wm_base_interface,v<6?v:6);xdg_wm_base_add_listener(wm,&wm_l,NULL);}
}
static void removed(void*p,struct wl_registry*r,uint32_t n){}
static const struct wl_registry_listener reg_l={.global=global,.global_remove=removed};
static void sync_display(void){if(wl_display_roundtrip(d)<0||wl_display_roundtrip(d)<0)exit(4);}
static struct wl_buffer *buffer(int width,int height){
 if(width<1||height<1||width>4096||height>4096)abort();size_t n=(size_t)width*height*4;
 int fd=memfd_create("mywm-pointer-fixture",MFD_CLOEXEC);if(fd<0||ftruncate(fd,n))abort();
 uint32_t *p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);if(p==MAP_FAILED)abort();for(size_t i=0;i<n/4;i++)p[i]=0xff244b75;
 struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,n);struct wl_buffer *b=wl_shm_pool_create_buffer(pool,0,width,height,width*4,WL_SHM_FORMAT_ARGB8888);wl_shm_pool_destroy(pool);munmap(p,n);close(fd);return b;
}
static void configured(void*p,struct xdg_surface*s,uint32_t serial){struct window*v=p;xdg_surface_ack_configure(s,serial);if(v->dismissed)return;int a=v->cw?v->cw:v->w,b=v->ch?v->ch:v->h;if(a<1)a=160;if(b<1)b=120;
 if(!v->buffer||v->w!=a||v->h!=b){if(v->buffer)wl_buffer_destroy(v->buffer);v->buffer=buffer(a,b);v->w=a;v->h=b;wl_surface_attach(v->surface,v->buffer,0,0);wl_surface_damage(v->surface,0,0,a,b);}xdg_surface_set_window_geometry(s,0,0,a,b);wl_surface_commit(v->surface);v->configured++;}
static const struct xdg_surface_listener xdg_l={.configure=configured};
static void top_config(void*p,struct xdg_toplevel*t,int32_t a,int32_t b,struct wl_array*s){struct window*v=p;v->cw=a;v->ch=b;}
static void top_close(void*p,struct xdg_toplevel*t){}
static void top_bounds(void*p,struct xdg_toplevel*t,int32_t a,int32_t b){}
static void top_caps(void*p,struct xdg_toplevel*t,struct wl_array*a){}
static const struct xdg_toplevel_listener top_l={.configure=top_config,.close=top_close,.configure_bounds=top_bounds,.wm_capabilities=top_caps};
static void make_root(int index){struct window*v=&w[index];if(v->surface)abort();v->w=320;v->h=240;v->surface=wl_compositor_create_surface(compositor);v->xdg=xdg_wm_base_get_xdg_surface(wm,v->surface);xdg_surface_add_listener(v->xdg,&xdg_l,v);v->top=xdg_surface_get_toplevel(v->xdg);xdg_toplevel_add_listener(v->top,&top_l,v);xdg_toplevel_set_title(v->top,"Owned pointer protocol regression");wl_surface_commit(v->surface);sync_display();if(!v->configured)abort();}
static void hide_root(void){struct window*v=&w[0];wl_surface_attach(v->surface,NULL,0,0);wl_surface_commit(v->surface);if(v->buffer)wl_buffer_destroy(v->buffer);v->buffer=NULL;v->configured=0;}
static void raw_motion(void*p,struct zwp_relative_pointer_v1*r,uint32_t hi,uint32_t lo,wl_fixed_t x,wl_fixed_t y,wl_fixed_t ux,wl_fixed_t uy){relative++;relative_time=((uint64_t)hi<<32)|lo;dx=x;dy=y;rawx=ux;rawy=uy;}
static const struct zwp_relative_pointer_v1_listener relative_l={.relative_motion=raw_motion};
static void lock_active(void*p,struct zwp_locked_pointer_v1*x){locks++;}
static void lock_inactive(void*p,struct zwp_locked_pointer_v1*x){unlocks++;}
static const struct zwp_locked_pointer_v1_listener locked_l={.locked=lock_active,.unlocked=lock_inactive};
static void confine_active(void*p,struct zwp_confined_pointer_v1*x){confines++;}
static void confine_inactive(void*p,struct zwp_confined_pointer_v1*x){unconfines++;}
static const struct zwp_confined_pointer_v1_listener confined_l={.confined=confine_active,.unconfined=confine_inactive};
static void swipe_begin(void*p,struct zwp_pointer_gesture_swipe_v1*x,uint32_t serial,uint32_t time,struct wl_surface*s,uint32_t fingers){gestures++;}
static void swipe_update(void*p,struct zwp_pointer_gesture_swipe_v1*x,uint32_t time,wl_fixed_t x1,wl_fixed_t y1){gestures++;}
static void swipe_end(void*p,struct zwp_pointer_gesture_swipe_v1*x,uint32_t serial,uint32_t time,int32_t cancelled){gestures++;}
static const struct zwp_pointer_gesture_swipe_v1_listener swipe_l={.begin=swipe_begin,.update=swipe_update,.end=swipe_end};
static void pinch_begin(void*p,struct zwp_pointer_gesture_pinch_v1*x,uint32_t serial,uint32_t time,struct wl_surface*s,uint32_t fingers){gestures++;}
static void pinch_update(void*p,struct zwp_pointer_gesture_pinch_v1*x,uint32_t time,wl_fixed_t x1,wl_fixed_t y1,wl_fixed_t scale,wl_fixed_t rotation){gestures++;}
static void pinch_end(void*p,struct zwp_pointer_gesture_pinch_v1*x,uint32_t serial,uint32_t time,int32_t cancelled){gestures++;}
static const struct zwp_pointer_gesture_pinch_v1_listener pinch_l={.begin=pinch_begin,.update=pinch_update,.end=pinch_end};
static void hold_begin(void*p,struct zwp_pointer_gesture_hold_v1*x,uint32_t serial,uint32_t time,struct wl_surface*s,uint32_t fingers){gestures++;}
static void hold_end(void*p,struct zwp_pointer_gesture_hold_v1*x,uint32_t serial,uint32_t time,int32_t cancelled){gestures++;}
static const struct zwp_pointer_gesture_hold_v1_listener hold_l={.begin=hold_begin,.end=hold_end};
static struct wl_region *region(int offset,int radius){
 struct wl_region*r=wl_compositor_create_region(compositor);
 wl_region_add(r,wl_fixed_to_int(px)+offset-radius,wl_fixed_to_int(py)-radius,radius*2+1,radius*2+1);
 return r;
}
static void clear_constraint(void){if(locked){zwp_locked_pointer_v1_destroy(locked);locked=NULL;}if(confined){zwp_confined_pointer_v1_destroy(confined);confined=NULL;}}
int main(void){d=wl_display_connect(NULL);if(!d)return 1;struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&reg_l,NULL);sync_display();
 if(!compositor||!shm||!wm||!seat||!keyboard||!pointer||!relmgr||!constraints||!gesture_mgr)return 2;
 struct zwp_relative_pointer_v1 *rp=zwp_relative_pointer_manager_v1_get_relative_pointer(relmgr,pointer);zwp_relative_pointer_v1_add_listener(rp,&relative_l,NULL);
 struct zwp_pointer_gesture_swipe_v1 *sw=zwp_pointer_gestures_v1_get_swipe_gesture(gesture_mgr,pointer);zwp_pointer_gesture_swipe_v1_add_listener(sw,&swipe_l,NULL);
 struct zwp_pointer_gesture_pinch_v1 *pi=zwp_pointer_gestures_v1_get_pinch_gesture(gesture_mgr,pointer);zwp_pointer_gesture_pinch_v1_add_listener(pi,&pinch_l,NULL);
 struct zwp_pointer_gesture_hold_v1 *ho=zwp_pointer_gestures_v1_get_hold_gesture(gesture_mgr,pointer);zwp_pointer_gesture_hold_v1_add_listener(ho,&hold_l,NULL);
 make_root(0);puts("READY");fflush(stdout);
 char line[96],cmd[32];int a,b;
 while(1){if(wl_display_dispatch_pending(d)<0||wl_display_flush(d)<0)return 4;struct pollfd p[2]={{wl_display_get_fd(d),POLLIN,0},{STDIN_FILENO,POLLIN,0}};if(poll(p,2,-1)<0)continue;if(p[0].revents&POLLIN)if(wl_display_dispatch(d)<0)return 4;
 if(p[1].revents&(POLLIN|POLLHUP)){if(!fgets(line,sizeof(line),stdin))break;a=b=0;if(sscanf(line,"%31s %d %d",cmd,&a,&b)<1)return 5;if(!strcmp(cmd,"quit"))break;
 if(!strcmp(cmd,"lock")){if(locked||confined)return 6;struct wl_region*reg=b>0?region(a,b):NULL;locked=zwp_pointer_constraints_v1_lock_pointer(constraints,w[0].surface,pointer,reg,b>0?ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_ONESHOT:ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_PERSISTENT);zwp_locked_pointer_v1_add_listener(locked,&locked_l,NULL);if(reg)wl_region_destroy(reg);}
 else if(!strcmp(cmd,"confine")){if(locked||confined||b<=0)return 6;struct wl_region *reg=region(a,b);confined=zwp_pointer_constraints_v1_confine_pointer(constraints,w[0].surface,pointer,reg,ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_PERSISTENT);zwp_confined_pointer_v1_add_listener(confined,&confined_l,NULL);wl_region_destroy(reg);}
 else if(!strcmp(cmd,"region")){if(!confined||b<=0)return 6;struct wl_region *reg=region(a,b);zwp_confined_pointer_v1_set_region(confined,reg);wl_region_destroy(reg);wl_surface_commit(w[0].surface);}
 else if(!strcmp(cmd,"clear"))clear_constraint();else if(!strcmp(cmd,"unmap"))hide_root();else if(strcmp(cmd,"status"))return 7;
 sync_display();printf("DONE %s %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %llu %u %u %u %u\n",cmd,kfocus,pfocus,buttons,absolute,relative,locks,unlocks,confines,unconfines,gestures,px,py,dx,dy,rawx,rawy,(unsigned long long)relative_time,left_press,left_release,right_press,right_release);fflush(stdout);}}
 wl_display_disconnect(d);return 0;}

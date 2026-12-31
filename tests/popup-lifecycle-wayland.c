// Private xdg_popup lifecycle probe. Keep wl_surface/xdg_surface alive after
// destroying only the grabbed popup role, as legal client behavior permits.
#define _GNU_SOURCE
#include <wayland-client.h>
#include "xdg-shell.h"
#include <sys/mman.h>
#include <unistd.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static struct wl_display *d;
static struct wl_compositor *compositor;
static struct wl_subcompositor *subcompositor;
static struct wl_subsurface *child;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct wl_keyboard *keyboard;
static struct wl_pointer *pointer;
static struct xdg_wm_base *wm;
struct window {struct wl_surface *surface;struct xdg_surface *xdg;struct xdg_toplevel *top;struct xdg_popup *popup;struct wl_buffer *buffer;int w,h,cw,ch,configured,dismissed,close_requests;};
static struct window w[6];
static int kfocus=-1,pfocus=-1,buttons,keys,dismissals,motions,releases;
static int left_presses,left_releases,right_presses,right_releases;
static int dismissals_at_last_press,keyboard_enters,keyboard_leaves;
static uint32_t pressed_serial,last_right_down,last_right_up;
static wl_fixed_t pointer_x,pointer_y,last_right_x,last_right_y;
static int id(struct wl_surface *s){for(int i=0;i<6;i++)if(w[i].surface==s)return i;return -1;}
static void ping(void *p,struct xdg_wm_base *b,uint32_t serial){xdg_wm_base_pong(b,serial);}
static const struct xdg_wm_base_listener wm_l={.ping=ping};
static void keymap(void*p,struct wl_keyboard*k,uint32_t format,int fd,uint32_t size){close(fd);}
static void enter(void*p,struct wl_keyboard*k,uint32_t serial,struct wl_surface*s,struct wl_array*a){kfocus=id(s);keyboard_enters++;}
static void leave(void*p,struct wl_keyboard*k,uint32_t serial,struct wl_surface*s){if(kfocus==id(s))kfocus=-1;keyboard_leaves++;}
static void key(void*p,struct wl_keyboard*k,uint32_t serial,uint32_t t,uint32_t code,uint32_t state){if(state==WL_KEYBOARD_KEY_STATE_PRESSED)keys++;}
static void modifiers(void*p,struct wl_keyboard*k,uint32_t serial,uint32_t a,uint32_t b,uint32_t c,uint32_t g){}
static void repeat(void*p,struct wl_keyboard*k,int32_t rate,int32_t delay){}
static const struct wl_keyboard_listener k_l={.keymap=keymap,.enter=enter,.leave=leave,.key=key,.modifiers=modifiers,.repeat_info=repeat};
static uint32_t pointer_serial;
static int probe_enters,probe_frames,probe_matches,original_enters,probing;
static void penter(void*p,struct wl_pointer*x,uint32_t serial,struct wl_surface*s,wl_fixed_t a,wl_fixed_t b){
 if(x!=pointer){
  probe_enters++;
  if(serial==pointer_serial && pfocus>=0 && s==w[pfocus].surface && a==pointer_x && b==pointer_y)probe_matches++;
  return;
 }
 if(probing)original_enters++;
 pfocus=id(s);pointer_x=a;pointer_y=b;pointer_serial=serial;
}
static void pleave(void*p,struct wl_pointer*x,uint32_t serial,struct wl_surface*s){if(pfocus==id(s))pfocus=-1;}
static void motion(void*p,struct wl_pointer*x,uint32_t t,wl_fixed_t a,wl_fixed_t b){motions++;pointer_x=a;pointer_y=b;}
static void button(void*p,struct wl_pointer*x,uint32_t serial,uint32_t t,uint32_t code,uint32_t state){if(state==WL_POINTER_BUTTON_STATE_PRESSED){pressed_serial=serial;buttons++;dismissals_at_last_press=dismissals;if(code==272)left_presses++;if(code==273){right_presses++;last_right_down=t;last_right_x=pointer_x;last_right_y=pointer_y;}}else if(state==WL_POINTER_BUTTON_STATE_RELEASED){releases++;if(code==272)left_releases++;if(code==273){right_releases++;last_right_up=t;}}}
static void axis(void*p,struct wl_pointer*x,uint32_t t,uint32_t a,wl_fixed_t v){}
static void frame(void*p,struct wl_pointer*x){if(x!=pointer && probe_enters)probe_frames++;}
static void axis_source(void*p,struct wl_pointer*x,uint32_t source){}
static void axis_stop(void*p,struct wl_pointer*x,uint32_t t,uint32_t a){}
static void axis_discrete(void*p,struct wl_pointer*x,uint32_t axis,int32_t value){}
static const struct wl_pointer_listener p_l={.enter=penter,.leave=pleave,.motion=motion,.button=button,.axis=axis,.frame=frame,.axis_source=axis_source,.axis_stop=axis_stop,.axis_discrete=axis_discrete};
static void capabilities(void*p,struct wl_seat*s,uint32_t caps){if((caps&WL_SEAT_CAPABILITY_KEYBOARD)&&!keyboard){keyboard=wl_seat_get_keyboard(s);wl_keyboard_add_listener(keyboard,&k_l,NULL);}if((caps&WL_SEAT_CAPABILITY_POINTER)&&!pointer){pointer=wl_seat_get_pointer(s);wl_pointer_add_listener(pointer,&p_l,NULL);}}
static void seat_name(void*p,struct wl_seat*s,const char*n){}
static const struct wl_seat_listener seat_l={.capabilities=capabilities,.name=seat_name};
static void global(void*p,struct wl_registry*r,uint32_t name,const char*type,uint32_t v){
 if(!strcmp(type,"wl_compositor"))compositor=wl_registry_bind(r,name,&wl_compositor_interface,v<4?v:4);
 else if(!strcmp(type,"wl_subcompositor"))subcompositor=wl_registry_bind(r,name,&wl_subcompositor_interface,1);
 else if(!strcmp(type,"wl_shm"))shm=wl_registry_bind(r,name,&wl_shm_interface,1);
 else if(!strcmp(type,"wl_seat")){seat=wl_registry_bind(r,name,&wl_seat_interface,v<5?v:5);wl_seat_add_listener(seat,&seat_l,NULL);}
 else if(!strcmp(type,"xdg_wm_base")){wm=wl_registry_bind(r,name,&xdg_wm_base_interface,v<6?v:6);xdg_wm_base_add_listener(wm,&wm_l,NULL);}
}
static void removed(void*p,struct wl_registry*r,uint32_t n){}
static const struct wl_registry_listener reg_l={.global=global,.global_remove=removed};
static void sync_display(void){if(wl_display_roundtrip(d)<0||wl_display_roundtrip(d)<0)exit(4);}
static struct wl_buffer *buffer(int width,int height){
 if(width<1||height<1||width>4096||height>4096)abort();size_t n=(size_t)width*height*4;
 int fd=memfd_create("mywm-popup-fixture",MFD_CLOEXEC);if(fd<0||ftruncate(fd,n))abort();
 uint32_t *p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);if(p==MAP_FAILED)abort();for(size_t i=0;i<n/4;i++)p[i]=0xff244b75;
 struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,n);struct wl_buffer *b=wl_shm_pool_create_buffer(pool,0,width,height,width*4,WL_SHM_FORMAT_ARGB8888);wl_shm_pool_destroy(pool);munmap(p,n);close(fd);return b;
}
static void configured(void*p,struct xdg_surface*s,uint32_t serial){struct window*v=p;xdg_surface_ack_configure(s,serial);if(v->dismissed)return;int a=v->cw?v->cw:v->w,b=v->ch?v->ch:v->h;if(a<1)a=160;if(b<1)b=120;
 if(!v->buffer||v->w!=a||v->h!=b){if(v->buffer)wl_buffer_destroy(v->buffer);v->buffer=buffer(a,b);v->w=a;v->h=b;wl_surface_attach(v->surface,v->buffer,0,0);wl_surface_damage(v->surface,0,0,a,b);}xdg_surface_set_window_geometry(s,0,0,a,b);wl_surface_commit(v->surface);v->configured++;}
static const struct xdg_surface_listener xdg_l={.configure=configured};
static void top_config(void*p,struct xdg_toplevel*t,int32_t a,int32_t b,struct wl_array*s){struct window*v=p;v->cw=a;v->ch=b;}
static void top_close(void*p,struct xdg_toplevel*t){struct window*v=p;v->close_requests++;}
static void top_bounds(void*p,struct xdg_toplevel*t,int32_t a,int32_t b){}
static void top_caps(void*p,struct xdg_toplevel*t,struct wl_array*a){}
static const struct xdg_toplevel_listener top_l={.configure=top_config,.close=top_close,.configure_bounds=top_bounds,.wm_capabilities=top_caps};
static void popup_config(void*p,struct xdg_popup*x,int32_t a,int32_t b,int32_t c,int32_t e){struct window*v=p;v->cw=c;v->ch=e;}
static void popup_done(void*p,struct xdg_popup*x){struct window*v=p;v->dismissed=1;dismissals++;}
static void repositioned(void*p,struct xdg_popup*x,uint32_t token){}
static const struct xdg_popup_listener popup_l={.configure=popup_config,.popup_done=popup_done,.repositioned=repositioned};
static void make_root(int index){struct window*v=&w[index];if(v->surface)abort();v->w=320;v->h=240;v->surface=wl_compositor_create_surface(compositor);v->xdg=xdg_wm_base_get_xdg_surface(wm,v->surface);xdg_surface_add_listener(v->xdg,&xdg_l,v);v->top=xdg_surface_get_toplevel(v->xdg);xdg_toplevel_add_listener(v->top,&top_l,v);xdg_toplevel_set_title(v->top,"Owned popup regression");if(getenv("MYWM_WINDOW_CONTROL_TEST"))xdg_toplevel_set_app_id(v->top,"org.mywm.fixture.same-label");wl_surface_commit(v->surface);sync_display();if(!v->configured)abort();}
static void make_popup(int index,int parent,uint32_t grab_serial){int prior_dismissals=dismissals;if(!grab_serial||!w[parent].xdg||w[index].surface)abort();struct window*v=&w[index];v->w=160;v->h=120;v->surface=wl_compositor_create_surface(compositor);v->xdg=xdg_wm_base_get_xdg_surface(wm,v->surface);xdg_surface_add_listener(v->xdg,&xdg_l,v);
 struct xdg_positioner*pos=xdg_wm_base_create_positioner(wm);xdg_positioner_set_size(pos,160,120);xdg_positioner_set_anchor_rect(pos,20,20,30,30);xdg_positioner_set_anchor(pos,XDG_POSITIONER_ANCHOR_BOTTOM_RIGHT);xdg_positioner_set_gravity(pos,XDG_POSITIONER_GRAVITY_BOTTOM_RIGHT);xdg_positioner_set_constraint_adjustment(pos,XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_SLIDE_X|XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_SLIDE_Y);
 v->popup=xdg_surface_get_popup(v->xdg,w[parent].xdg,pos);xdg_popup_add_listener(v->popup,&popup_l,v);xdg_positioner_destroy(pos);xdg_popup_grab(v->popup,seat,grab_serial);wl_surface_commit(v->surface);sync_display();if(!v->configured&&dismissals==prior_dismissals)abort();}
static void make_child(void){
 if(child||!subcompositor||!w[1].surface)abort();struct window*v=&w[5];
 v->surface=wl_compositor_create_surface(compositor);
 child=wl_subcompositor_get_subsurface(subcompositor,v->surface,w[1].surface);
 wl_subsurface_set_position(child,10,10);v->buffer=buffer(40,40);
 wl_surface_attach(v->surface,v->buffer,0,0);wl_surface_damage(v->surface,0,0,40,40);
 wl_surface_commit(v->surface);wl_surface_commit(w[1].surface);
}
static void clear_child(void){if(!child)return;wl_subsurface_destroy(child);child=NULL;struct window*v=&w[5];wl_surface_destroy(v->surface);wl_buffer_destroy(v->buffer);memset(v,0,sizeof(*v));}
static void set_root_input(int empty){struct wl_region*r=empty?wl_compositor_create_region(compositor):NULL;wl_surface_set_input_region(w[0].surface,r);if(r)wl_region_destroy(r);wl_surface_commit(w[0].surface);}
static void clear_popups(void){
 clear_child();
 for(int i=3;i>=1;i--){struct window*v=&w[i];if(v->popup)xdg_popup_destroy(v->popup);if(v->xdg)xdg_surface_destroy(v->xdg);if(v->surface)wl_surface_destroy(v->surface);if(v->buffer)wl_buffer_destroy(v->buffer);memset(v,0,sizeof(*v));}
}
static void hide_root(void){struct window*v=&w[0];wl_surface_attach(v->surface,NULL,0,0);wl_surface_commit(v->surface);if(v->buffer)wl_buffer_destroy(v->buffer);v->buffer=NULL;v->configured=0;}
int main(void){d=wl_display_connect(NULL);if(!d)return 1;struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&reg_l,NULL);sync_display();if(!compositor||!shm||!wm||!seat||!keyboard||!pointer)return 2;make_root(0);puts("READY");fflush(stdout);
 char line[96],cmd[32];int a,b;unsigned serial;
 while(1){if(wl_display_dispatch_pending(d)<0||wl_display_flush(d)<0)return 4;struct pollfd p[2]={{wl_display_get_fd(d),POLLIN,0},{STDIN_FILENO,POLLIN,0}};if(poll(p,2,-1)<0)continue;if(p[0].revents&POLLIN)if(wl_display_dispatch(d)<0)return 4;
 if(p[1].revents&(POLLIN|POLLHUP)){if(!fgets(line,sizeof(line),stdin))break;a=b=-1;serial=0;if(sscanf(line,"%31s %d %d %u",cmd,&a,&b,&serial)<1)return 5;if(!strcmp(cmd,"quit"))break;
 if(!strcmp(cmd,"probe")){
  probe_enters=probe_frames=probe_matches=original_enters=0;
  probing=1;
  struct wl_pointer*late=wl_seat_get_pointer(seat);
  wl_pointer_add_listener(late,&p_l,NULL);
  sync_display();
  wl_pointer_release(late);
  probing=0;
 }else if(!strcmp(cmd,"popup")||!strcmp(cmd,"popupserial")){if(a<1||a>3||b<0||(b>=a&&b!=4))return 5;make_popup(a,b,!strcmp(cmd,"popupserial")?serial:pressed_serial);}else if(!strcmp(cmd,"destroy")){if(a<1||a>3||!w[a].popup)return 6;xdg_popup_destroy(w[a].popup);w[a].popup=NULL;}else if(!strcmp(cmd,"clear"))clear_popups();else if(!strcmp(cmd,"child"))make_child();else if(!strcmp(cmd,"emptyinput"))set_root_input(1);else if(!strcmp(cmd,"normalinput"))set_root_input(0);else if(!strcmp(cmd,"unmap"))hide_root();else if(!strcmp(cmd,"second"))make_root(4);else if(!strcmp(cmd,"remap")&&getenv("MYWM_WINDOW_CONTROL_TEST")){wl_surface_commit(w[0].surface);sync_display();if(!w[0].configured)return 9;}else if(!strcmp(cmd,"closecount")&&getenv("MYWM_WINDOW_CONTROL_TEST")){}else if(!strcmp(cmd,"parent")){if(!w[0].top||!w[4].top)return 8;xdg_toplevel_set_parent(w[0].top,w[4].top);}else if(!strcmp(cmd,"destroyroot")){xdg_toplevel_destroy(w[0].top);w[0].top=NULL;}else if(strcmp(cmd,"status"))return 7;
 sync_display();printf("DONE %s %d %d %d %d %u %d %d %d %d %d %d %d %d %d %d %d %u %u\n",cmd,kfocus,pfocus,buttons,keys,pressed_serial,dismissals,motions,releases,left_presses,left_releases,right_presses,right_releases,w[1].configured,dismissals_at_last_press,last_right_x,last_right_y,last_right_down,last_right_up);if(!strcmp(cmd,"probe"))printf("POINTER_PROBE %d %d %d %d\n",probe_enters,probe_frames,probe_matches,original_enters);if(getenv("MYWM_POPUP_TEST_DOMAINS"))printf("FOCUS_WIRE %d %d\n",keyboard_enters,keyboard_leaves);if(!strcmp(cmd,"closecount")&&getenv("MYWM_WINDOW_CONTROL_TEST"))printf("CLOSE_WIRE %d %d\n",w[0].close_requests,w[4].close_requests);fflush(stdout);}}
 wl_display_disconnect(d);return 0;}

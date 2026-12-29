/* Synthetic raw editor/method endpoint for future private IME acceptance.
 * No host socket or provider by default. The orchestrator must own a nested
 * compositor, pass an isolated WAYLAND_DISPLAY to editors, and separately
 * grant the provider a single private inherited WAYLAND_SOCKET. */
#define _GNU_SOURCE
#include <wayland-client.h>
#include <sys/mman.h>
#include <unistd.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xdg-shell.h"
#include "text-input-v3.h"
#include "input-method-v2.h"
#include "virtual-keyboard-v1.h"

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *wm;
static struct zwp_text_input_manager_v3 *tm;
static struct zwp_input_method_manager_v2 *mm;
static struct zwp_virtual_keyboard_manager_v1 *vkmanager;
static struct zwp_virtual_keyboard_v1 *vk;
static struct wl_keyboard *keyboard;
static unsigned editor_keys, down30, up30, shift_down, shift_up, mods_depressed, enter30, keyboard_leaves;
static int32_t repeat_rate,repeat_delay,grab_rate,grab_delay;
static unsigned repeat_count,grab_repeat_count;
static uint32_t last_time,last_key,last_state,press_time,press_key,prev_press_time,prev_press_key;
static struct wl_surface *surface;
static struct xdg_surface *xdg;
static struct xdg_toplevel *top;
static struct wl_buffer *buffer;
static struct zwp_text_input_v3 *editor[2];
static struct zwp_input_method_v2 *method,*duplicate;
static struct zwp_input_method_keyboard_grab_v2 *grab;
static struct wl_surface *popup_surface;
static struct zwp_input_popup_surface_v2 *popup;
static struct wl_buffer *popup_buffer;
static unsigned enters[2],leaves[2],preedits[2],commits[2],deletes[2],dones[2],last_done[2];
static unsigned activations,deactivations,method_done,method_unavailable,duplicate_unavailable,grab_keys,rectangles;
static unsigned primary_method_events,duplicate_other_events;
static int32_t rect_x,rect_y,rect_width,rect_height;
static int provider;
static void die(const char *reason) { fprintf(stderr,"IME_FIXTURE %s\n",reason); exit(4); }
static unsigned pointer_enters,pointer_leaves,pointer_down,pointer_up;
static int pointer_focus;
static int32_t pointer_x,pointer_y;
static void grip_enter(void*d,struct wl_pointer*p,uint32_t serial,struct wl_surface*surface,wl_fixed_t x,wl_fixed_t y){
    (void)d;(void)p;(void)serial;
    if(surface!=popup_surface)die("wrong provider pointer surface");
    pointer_enters++;pointer_focus=1;pointer_x=wl_fixed_to_int(x);pointer_y=wl_fixed_to_int(y);
}
static void grip_leave(void*d,struct wl_pointer*p,uint32_t serial,struct wl_surface*surface){
    (void)d;(void)p;(void)serial;
    if(surface!=popup_surface)die("wrong provider pointer leave");
    pointer_leaves++;pointer_focus=0;
}
static void grip_motion(void*d,struct wl_pointer*p,uint32_t time,wl_fixed_t x,wl_fixed_t y){
    (void)d;(void)p;(void)time;pointer_x=wl_fixed_to_int(x);pointer_y=wl_fixed_to_int(y);
}
static void grip_button(void*d,struct wl_pointer*p,uint32_t serial,uint32_t time,uint32_t button,uint32_t state){
    (void)d;(void)p;(void)serial;(void)time;
    if(button==272){if(state==1)pointer_down++;else pointer_up++;}
}
static void grip_frame(void*d,struct wl_pointer*p){(void)d;(void)p;}
static const struct wl_pointer_listener grip_listener={.enter=grip_enter,.leave=grip_leave,.motion=grip_motion,.button=grip_button,.frame=grip_frame};



static void rounds(void) { if(wl_display_roundtrip(display)<0||wl_display_roundtrip(display)<0)die("Wayland roundtrip failed"); }
static void global(void *p,struct wl_registry *r,uint32_t id,const char *name,uint32_t version) {
    (void)p;(void)version;
    if(!strcmp(name,"wl_compositor"))compositor=wl_registry_bind(r,id,&wl_compositor_interface,4);
    else if(!strcmp(name,"wl_shm"))shm=wl_registry_bind(r,id,&wl_shm_interface,1);
    else if(!strcmp(name,"wl_seat")&&!seat)seat=wl_registry_bind(r,id,&wl_seat_interface,getenv("MYWM_TEST_ISOLATED_DOMAINS")?(version<7?version:7):1);
    else if(!strcmp(name,"xdg_wm_base"))wm=wl_registry_bind(r,id,&xdg_wm_base_interface,1);
    else if(!strcmp(name,"zwp_text_input_manager_v3"))tm=wl_registry_bind(r,id,&zwp_text_input_manager_v3_interface,1);
    else if(!strcmp(name,"zwp_virtual_keyboard_manager_v1")) {
        if(!provider)die("ordinary editor saw privileged virtual keyboard");
        vkmanager=wl_registry_bind(r,id,&zwp_virtual_keyboard_manager_v1_interface,1);
    }
    else if(!strcmp(name,"zwp_input_method_manager_v2")) {
        if(!provider)die("ordinary editor saw privileged IME global");
        mm=wl_registry_bind(r,id,&zwp_input_method_manager_v2_interface,1);
    }
}
static void removed(void *p,struct wl_registry *r,uint32_t id) {(void)p;(void)r;(void)id;}
static const struct wl_registry_listener registry_listener={.global=global,.global_remove=removed};
static void ping(void *p,struct xdg_wm_base *w,uint32_t serial) {(void)p;xdg_wm_base_pong(w,serial);}
static const struct xdg_wm_base_listener wm_listener={.ping=ping};
static struct wl_buffer *pixels(int width,int height,uint32_t color) {
    size_t len=(size_t)width*(size_t)height*4;
    int fd=memfd_create("private-ime-fixture",MFD_CLOEXEC);
    if(fd<0||ftruncate(fd,(off_t)len))die("memfd");
    uint32_t *rgba=mmap(NULL,len,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(rgba==MAP_FAILED)die("mmap");
    for(size_t i=0;i<len/4;i++)rgba[i]=color;
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,(int)len);
    struct wl_buffer *b=wl_shm_pool_create_buffer(pool,0,width,height,width*4,WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);munmap(rgba,len);close(fd);return b;
}
static void configured(void *p,struct xdg_surface *x,uint32_t serial) {
    (void)p;xdg_surface_ack_configure(x,serial);
    if(!buffer)buffer=pixels(220,140,0xff223344);
    wl_surface_attach(surface,buffer,0,0);wl_surface_damage(surface,0,0,220,140);wl_surface_commit(surface);
}
static const struct xdg_surface_listener xdg_listener={.configure=configured};
static void top_cfg(void *p,struct xdg_toplevel *t,int32_t w,int32_t h,struct wl_array *states) {(void)p;(void)t;(void)w;(void)h;(void)states;}
static void top_close(void *p,struct xdg_toplevel *t) {(void)p;(void)t;}
static const struct xdg_toplevel_listener top_listener={.configure=top_cfg,.close=top_close};
static unsigned index_of(void *p) {return (unsigned)(uintptr_t)p;}
static void ti_enter(void *p,struct zwp_text_input_v3 *t,struct wl_surface *s) {(void)t;if(s!=surface)die("wrong editor surface");enters[index_of(p)]++;}
static void ti_leave(void *p,struct zwp_text_input_v3 *t,struct wl_surface *s) {(void)t;if(s!=surface)die("wrong leave surface");leaves[index_of(p)]++;}
static void ti_preedit(void *p,struct zwp_text_input_v3 *t,const char *s,int32_t a,int32_t b) {(void)t;(void)s;(void)a;(void)b;preedits[index_of(p)]++;}
static void ti_commit(void *p,struct zwp_text_input_v3 *t,const char *s) {(void)t;if(!s||strcmp(s,"synthetic-commit"))die("unexpected commit text");commits[index_of(p)]++;}
static void ti_delete(void *p,struct zwp_text_input_v3 *t,uint32_t before,uint32_t after) {(void)t;if(before!=1||after!=0)die("unexpected delete");deletes[index_of(p)]++;}
static void ti_done(void *p,struct zwp_text_input_v3 *t,uint32_t serial) {(void)t;unsigned i=index_of(p);dones[i]++;last_done[i]=serial;}
static const struct zwp_text_input_v3_listener editor_listener={.enter=ti_enter,.leave=ti_leave,.preedit_string=ti_preedit,.commit_string=ti_commit,.delete_surrounding_text=ti_delete,.done=ti_done};
static void add_editor(unsigned i) {if(editor[i])die("duplicate fixture editor");editor[i]=zwp_text_input_manager_v3_get_text_input(tm,seat);zwp_text_input_v3_add_listener(editor[i],&editor_listener,(void*)(uintptr_t)i);}
static void mi_event(struct zwp_input_method_v2 *m) {if(m==duplicate)duplicate_other_events++;else primary_method_events++;}
static void mi_activate(void *p,struct zwp_input_method_v2 *m) {(void)p;mi_event(m);if(m==method)activations++;}
static void mi_deactivate(void *p,struct zwp_input_method_v2 *m) {(void)p;mi_event(m);if(m==method)deactivations++;}
static void mi_surrounding(void *p,struct zwp_input_method_v2 *m,const char *s,uint32_t a,uint32_t b) {(void)p;(void)s;(void)a;(void)b;mi_event(m);}
static void mi_cause(void *p,struct zwp_input_method_v2 *m,uint32_t cause) {(void)p;(void)cause;mi_event(m);}
static void mi_type(void *p,struct zwp_input_method_v2 *m,uint32_t hint,uint32_t purpose) {(void)p;(void)hint;(void)purpose;mi_event(m);}
static void mi_done(void *p,struct zwp_input_method_v2 *m) {(void)p;mi_event(m);if(m==method)method_done++;}
static void mi_unavailable(void *p,struct zwp_input_method_v2 *m) {(void)p;if(m==method)method_unavailable++;else if(m==duplicate)duplicate_unavailable++;}
static const struct zwp_input_method_v2_listener method_listener={.activate=mi_activate,.deactivate=mi_deactivate,.surrounding_text=mi_surrounding,.text_change_cause=mi_cause,.content_type=mi_type,.done=mi_done,.unavailable=mi_unavailable};
static void editor_keymap(void *p,struct wl_keyboard *k,uint32_t f,int fd,uint32_t z){(void)p;(void)k;(void)f;(void)z;close(fd);}
static void editor_enter(void *p,struct wl_keyboard *k,uint32_t serial,struct wl_surface *s,struct wl_array *keys){(void)p;(void)k;(void)serial;(void)s;uint32_t *key;wl_array_for_each(key,keys){if(*key==30)enter30++;}}
static void editor_leave(void *p,struct wl_keyboard *k,uint32_t serial,struct wl_surface *s){(void)p;(void)k;(void)serial;(void)s;keyboard_leaves++;}
static void editor_key(void *p,struct wl_keyboard *k,uint32_t serial,uint32_t time,uint32_t key,uint32_t state){(void)p;(void)k;(void)serial;(void)time;if(key==30){if(state==1)down30++;else up30++;}if(key==42){if(state==1)shift_down++;else shift_up++;}editor_keys++;}
static void editor_mods(void *p,struct wl_keyboard *k,uint32_t serial,uint32_t a,uint32_t b,uint32_t c,uint32_t g){(void)p;(void)k;(void)serial;mods_depressed=a;(void)b;(void)c;(void)g;}
static void editor_repeat(void *p,struct wl_keyboard *k,int32_t rate,int32_t delay){(void)p;(void)k;repeat_rate=rate;repeat_delay=delay;repeat_count++;}
static const struct wl_keyboard_listener keyboard_listener={.keymap=editor_keymap,.enter=editor_enter,.leave=editor_leave,.key=editor_key,.modifiers=editor_mods,.repeat_info=editor_repeat};
static void grab_keymap(void *p,struct zwp_input_method_keyboard_grab_v2 *g,uint32_t format,int fd,uint32_t size) {(void)p;(void)g;if(vk)zwp_virtual_keyboard_v1_keymap(vk,format,fd,size);close(fd);}
static void grab_key(void *p,struct zwp_input_method_keyboard_grab_v2 *g,uint32_t serial,uint32_t time,uint32_t key,uint32_t state) {(void)p;(void)g;(void)serial;last_time=time;last_key=key;last_state=state;if(state==1){prev_press_time=press_time;prev_press_key=press_key;press_time=time;press_key=key;}grab_keys++;}
static void grab_mods(void *p,struct zwp_input_method_keyboard_grab_v2 *g,uint32_t serial,uint32_t a,uint32_t b,uint32_t c,uint32_t group) {(void)p;(void)g;(void)serial;(void)a;(void)b;(void)c;(void)group;}
static void grab_repeat(void *p,struct zwp_input_method_keyboard_grab_v2 *g,int32_t rate,int32_t delay) {(void)p;(void)g;grab_rate=rate;grab_delay=delay;grab_repeat_count++;}
static const struct zwp_input_method_keyboard_grab_v2_listener grab_listener={.keymap=grab_keymap,.key=grab_key,.modifiers=grab_mods,.repeat_info=grab_repeat};
static void popup_rect(void *p,struct zwp_input_popup_surface_v2 *q,int32_t x,int32_t y,int32_t width,int32_t height) {(void)p;(void)q;rect_x=x;rect_y=y;rect_width=width;rect_height=height;rectangles++;}
static const struct zwp_input_popup_surface_v2_listener popup_listener={.text_input_rectangle=popup_rect};
static void report(void) {
    if(provider)printf("METHOD %u %u %u %u %u %u %u %u %u %d %d %d %d %u %u %u\n",activations,deactivations,method_done,method_unavailable,duplicate_unavailable,duplicate_other_events,primary_method_events,grab_keys,rectangles,rect_x,rect_y,rect_width,rect_height,last_time,press_time,prev_press_time);
    else printf("EDITOR %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u %u\n",enters[0],leaves[0],preedits[0],commits[0],deletes[0],dones[0],last_done[0],enters[1],leaves[1],preedits[1],commits[1],deletes[1],dones[1],last_done[1],editor_keys,down30,up30,shift_down,shift_up,mods_depressed,enter30,keyboard_leaves);
    if(getenv("MYWM_TEST_ISOLATED_DOMAINS"))printf("REPEAT %u %d %d\n",provider?grab_repeat_count:repeat_count,provider?grab_rate:repeat_rate,provider?grab_delay:repeat_delay);
    if(getenv("MYWM_TEST_IME_GRIP"))printf("GRIP %u %u %u %u %d %d %d\n",pointer_enters,pointer_leaves,pointer_down,pointer_up,pointer_focus,pointer_x,pointer_y);
    fflush(stdout);
}
static void create_window(void) {
    if(surface)die("already mapped");
    surface=wl_compositor_create_surface(compositor);xdg=xdg_wm_base_get_xdg_surface(wm,surface);
    xdg_surface_add_listener(xdg,&xdg_listener,NULL);top=xdg_surface_get_toplevel(xdg);xdg_toplevel_add_listener(top,&top_listener,NULL);
    xdg_toplevel_set_title(top,"private IME editor");wl_surface_commit(surface);rounds();
}
int main(int argc,char **argv) {
    provider=argc==2&&!strcmp(argv[1],"method");
    if(!getenv("MYWM_PRIVATE_IME_FIXTURE"))die("requires isolated fixture opt-in");
    if(provider&&(!getenv("WAYLAND_SOCKET")||getenv("WAYLAND_DISPLAY")))die("provider requires dedicated inherited socket only");
    if(!provider&&(!getenv("WAYLAND_DISPLAY")||getenv("WAYLAND_SOCKET")))die("editor requires private nested display only");
    display=wl_display_connect(NULL);if(!display)die("connect");
    struct wl_registry *registry=wl_display_get_registry(display);wl_registry_add_listener(registry,&registry_listener,NULL);rounds();
    if(!compositor||!shm||!seat||!tm)die("missing ordinary globals");
    if(provider){if(!mm||!vkmanager)die("private provider not admitted");vk=zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(vkmanager,seat);method=zwp_input_method_manager_v2_get_input_method(mm,seat);zwp_input_method_v2_add_listener(method,&method_listener,NULL);}
    else {if(!wm)die("missing xdg shell");xdg_wm_base_add_listener(wm,&wm_listener,NULL);add_editor(0);keyboard=wl_seat_get_keyboard(seat);wl_keyboard_add_listener(keyboard,&keyboard_listener,NULL);}
    if(provider&&getenv("MYWM_TEST_IME_GRIP")){
        struct wl_pointer *pointer=wl_seat_get_pointer(seat);
        wl_pointer_add_listener(pointer,&grip_listener,NULL);
    }
    rounds();puts("READY");fflush(stdout);
    char line[128];
    while(fgets(line,sizeof line,stdin)) {
        unsigned n=0,key=0,state=0;
        if(!strncmp(line,"quit",4))break;
        if(provider) {
            if(!strncmp(line,"duplicate",9)){if(duplicate)die("already duplicate");duplicate=zwp_input_method_manager_v2_get_input_method(mm,seat);zwp_input_method_v2_add_listener(duplicate,&method_listener,NULL);}
            else if(!strncmp(line,"destroy-duplicate",17)){if(!duplicate)die("no duplicate");zwp_input_method_v2_destroy(duplicate);duplicate=NULL;}
            else if(!strncmp(line,"stage",5)){zwp_input_method_v2_delete_surrounding_text(method,1,0);zwp_input_method_v2_commit_string(method,"synthetic-commit");zwp_input_method_v2_set_preedit_string(method,"pré",0,4);}
            else if(sscanf(line,"commit %u",&n)==1)zwp_input_method_v2_commit(method,n);
            else if(!strncmp(line,"grab",4)){if(grab)die("already grabbed");grab=zwp_input_method_v2_grab_keyboard(method);zwp_input_method_keyboard_grab_v2_add_listener(grab,&grab_listener,NULL);}
            else if(sscanf(line,"return-time %u %u %u",&n,&key,&state)==3){if(!getenv("MYWM_TEST_ISOLATED_DOMAINS"))die("domain-only replay fixture");zwp_virtual_keyboard_v1_key(vk,n,key,state);}
            else if(!strncmp(line,"forward-prev",12)){if(!grab_keys)die("no hardware event");zwp_virtual_keyboard_v1_key(vk,prev_press_time,prev_press_key,1);}
            else if(!strncmp(line,"forward-press",13)){if(!grab_keys)die("no hardware event");zwp_virtual_keyboard_v1_key(vk,press_time,press_key,1);}
            else if(!strncmp(line,"forward",7)){if(!grab_keys)die("no hardware event");zwp_virtual_keyboard_v1_key(vk,last_time,last_key,last_state);}
            else if(!strncmp(line,"forge",5)){if(!grab_keys)die("no hardware event");zwp_virtual_keyboard_v1_key(vk,last_time,last_key^1u,last_state);}
            else if(!strncmp(line,"release",7)){if(!grab)die("no grab");zwp_input_method_keyboard_grab_v2_release(grab);grab=NULL;}
            else if(!strncmp(line,"popup",5)){if(popup)die("already popup");popup_surface=wl_compositor_create_surface(compositor);popup=zwp_input_method_v2_get_input_popup_surface(method,popup_surface);zwp_input_popup_surface_v2_add_listener(popup,&popup_listener,NULL);popup_buffer=pixels(100,42,0xff55aaee);wl_surface_attach(popup_surface,popup_buffer,0,0);wl_surface_damage(popup_surface,0,0,100,42);wl_surface_commit(popup_surface);}
            else if(strncmp(line,"round",5))die("unknown provider command");
        } else {
            if(!strncmp(line,"make",4))create_window();
            else if(!strncmp(line,"late",4))add_editor(1);
            else if(sscanf(line,"enable-nocaret %u",&n)==1){if(n>1||!editor[n])die("bad editor");zwp_text_input_v3_enable(editor[n]);zwp_text_input_v3_commit(editor[n]);}
            else if(sscanf(line,"enable %u",&n)==1){if(n>1||!editor[n])die("bad editor");zwp_text_input_v3_enable(editor[n]);zwp_text_input_v3_set_surrounding_text(editor[n],"aé",3,1);zwp_text_input_v3_set_cursor_rectangle(editor[n],12,12,4,16);zwp_text_input_v3_commit(editor[n]);}
            else if(sscanf(line,"disable %u",&n)==1){if(n>1||!editor[n])die("bad editor");zwp_text_input_v3_disable(editor[n]);zwp_text_input_v3_commit(editor[n]);}
            else if(sscanf(line,"bad %u",&n)==1){if(n>1||!editor[n])die("bad editor");zwp_text_input_v3_set_surrounding_text(editor[n],"aé",2,-1);zwp_text_input_v3_set_text_change_cause(editor[n],UINT32_MAX);zwp_text_input_v3_set_content_type(editor[n],UINT32_MAX,UINT32_MAX);zwp_text_input_v3_commit(editor[n]);}
            else if(sscanf(line,"destroy %u",&n)==1){if(n>1||!editor[n])die("bad editor");zwp_text_input_v3_destroy(editor[n]);editor[n]=NULL;}
            else if(strncmp(line,"round",5))die("unknown editor command");
        }
        rounds();report();
    }
    wl_display_disconnect(display);return 0;
}

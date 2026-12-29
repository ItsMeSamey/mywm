// Disposable native protocol probe. Never launch against a user's display.
#define _GNU_SOURCE
#include <wayland-client.h>
#include "ext-session-lock.h"
#include <sys/mman.h>
#include <unistd.h>
#include <poll.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_output *output;
static struct wl_shm *shm;
#ifdef MYWM_LOCK_KEYBOARD_PROBE
static struct wl_seat *seat;
static uint32_t mods,shift_up,a_down,a_up;
#endif
static struct ext_session_lock_manager_v1 *manager;
static struct ext_session_lock_v1 *lock;
static struct ext_session_lock_surface_v1 *role;
static struct wl_surface *surface;
static int accepted,finished,configured;
#ifdef MYWM_LOCK_RESIZE_PROBE
static uint32_t configured_width,configured_height;
#endif
static struct ext_session_lock_v1 *bad_lock;
static struct ext_session_lock_surface_v1 *bad_role;
static int bad_accepted,bad_finished,bad_configured;
static void output_geometry(void*p,struct wl_output*o,int32_t x,int32_t y,int32_t w,int32_t h,int32_t s,const char*m,const char*d,int32_t t){}
static void output_mode(void*p,struct wl_output*o,uint32_t f,int32_t w,int32_t h,int32_t r){}
static const struct wl_output_listener output_listener={.geometry=output_geometry,.mode=output_mode};
static void shm_format(void*p,struct wl_shm*s,uint32_t f){}
static const struct wl_shm_listener shm_listener={.format=shm_format};
static void locked(void *p,struct ext_session_lock_v1 *l){accepted++;}
static void done(void *p,struct ext_session_lock_v1 *l){finished++;}
static const struct ext_session_lock_v1_listener lock_listener={.locked=locked,.finished=done};
static void bad_locked(void*p,struct ext_session_lock_v1*l){bad_accepted++;}
static void bad_done(void*p,struct ext_session_lock_v1*l){bad_finished++;}
static const struct ext_session_lock_v1_listener bad_listener={.locked=bad_locked,.finished=bad_done};
static void bad_configure(void*p,struct ext_session_lock_surface_v1*r,uint32_t serial,uint32_t w,uint32_t h){bad_configured++;}
static const struct ext_session_lock_surface_v1_listener bad_surface_listener={.configure=bad_configure};
static void configure(void *p,struct ext_session_lock_surface_v1 *r,uint32_t serial,uint32_t w,uint32_t h){
    if(!w||!h||w>4096||h>4096)abort();
    ext_session_lock_surface_v1_ack_configure(r,serial);
    size_t bytes=(size_t)w*h*4;
    int fd=memfd_create("private-lock-fixture",MFD_CLOEXEC);
    if(fd<0||ftruncate(fd,bytes))abort();
    uint32_t *pixels=mmap(NULL,bytes,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(pixels==MAP_FAILED)abort();
    for(size_t i=0;i<bytes/4;i++)pixels[i]=0xff2d4a69;
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,bytes);
    struct wl_buffer *buffer=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);munmap(pixels,bytes);close(fd);
    struct wl_surface *target=p;
    wl_surface_attach(target,buffer,0,0);wl_surface_damage(target,0,0,w,h);wl_surface_commit(target);
    configured++;
#ifdef MYWM_LOCK_RESIZE_PROBE
    configured_width=w;configured_height=h;
#endif
}
static const struct ext_session_lock_surface_v1_listener surface_listener={.configure=configure};
#ifdef MYWM_LOCK_KEYBOARD_PROBE
static void keymap(void*p,struct wl_keyboard*k,uint32_t f,int fd,uint32_t size){close(fd);}
static void enter(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*x,struct wl_array*keys){}
static void leave(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*x){}
static void key(void*p,struct wl_keyboard*k,uint32_t s,uint32_t time,uint32_t code,uint32_t state){
    if(code==42&&state==0)shift_up++;
    if(code==30){if(state==1)a_down++;else a_up++;}
}
static void modifiers(void*p,struct wl_keyboard*k,uint32_t s,uint32_t depressed,uint32_t l,uint32_t locked,uint32_t g){mods=depressed;}
static const struct wl_keyboard_listener kbd_listener={.keymap=keymap,.enter=enter,.leave=leave,.key=key,.modifiers=modifiers};
#endif
static void global(void *p,struct wl_registry *registry,uint32_t name,const char *iface,uint32_t version){
    if(!strcmp(iface,"wl_compositor"))compositor=wl_registry_bind(registry,name,&wl_compositor_interface,version<4?version:4);
    else if(!strcmp(iface,"wl_output")&&!output){output=wl_registry_bind(registry,name,&wl_output_interface,1);wl_output_add_listener(output,&output_listener,NULL);}
#ifdef MYWM_LOCK_KEYBOARD_PROBE
    else if(!strcmp(iface,"wl_seat")&&!seat)seat=wl_registry_bind(registry,name,&wl_seat_interface,1);
#endif
    else if(!strcmp(iface,"wl_shm")){shm=wl_registry_bind(registry,name,&wl_shm_interface,1);wl_shm_add_listener(shm,&shm_listener,NULL);}
    else if(!strcmp(iface,"ext_session_lock_manager_v1"))manager=wl_registry_bind(registry,name,&ext_session_lock_manager_v1_interface,1);
}
static void removed(void *p,struct wl_registry *r,uint32_t n){}
static const struct wl_registry_listener registry_listener={.global=global,.global_remove=removed};
static int sync_display(void){return wl_display_roundtrip(display)>=0&&wl_display_roundtrip(display)>=0;}
static void new_lock(void){
    if(lock)abort();lock=ext_session_lock_manager_v1_lock(manager);
    ext_session_lock_v1_add_listener(lock,&lock_listener,NULL);
    accepted=finished=configured=bad_accepted=bad_finished=bad_configured=0;
}
static void new_surface(void){
    if(!lock||role)abort();
    surface=wl_compositor_create_surface(compositor);
    role=ext_session_lock_v1_get_lock_surface(lock,surface,output);
    ext_session_lock_surface_v1_add_listener(role,&surface_listener,surface);
}
int main(void){
    if(!getenv("MYWM_PRIVATE_LOCK_FIXTURE"))return 2;
    display=wl_display_connect(NULL);if(!display)return 3;
    struct wl_registry *registry=wl_display_get_registry(display);
    wl_registry_add_listener(registry,&registry_listener,NULL);
    if(!sync_display()||!compositor||!manager||!output||!shm)return 4;
#ifdef MYWM_LOCK_KEYBOARD_PROBE
    if(!seat)return 4;
    struct wl_keyboard*kbd=wl_seat_get_keyboard(seat);wl_keyboard_add_listener(kbd,&kbd_listener,NULL);
    if(!sync_display())return 5;
#endif
    puts("READY");fflush(stdout);
    char line[96];
    while(1){
        if(wl_display_dispatch_pending(display)<0||wl_display_flush(display)<0)return 5;
        struct pollfd p[2]={{wl_display_get_fd(display),POLLIN,0},{STDIN_FILENO,POLLIN,0}};
        if(poll(p,2,-1)<0)continue;
        if(p[0].revents&POLLIN)if(wl_display_dispatch(display)<0)return 5;
        if(p[1].revents&(POLLIN|POLLHUP)){
            if(!fgets(line,sizeof(line),stdin))break;
            line[strcspn(line,"\r\n")]=0;
            if(!strcmp(line,"lock"))new_lock();
            else if(!strcmp(line,"pipeline")){new_lock();new_surface();}
            else if(!strcmp(line,"pending_destroy")){
                new_lock();ext_session_lock_v1_destroy(lock);lock=NULL;
            }
            else if(!strcmp(line,"surface"))new_surface();
            else if(!strcmp(line,"same_pipeline")){
                if(bad_lock||bad_role)abort();
                bad_lock=ext_session_lock_manager_v1_lock(manager);
                ext_session_lock_v1_add_listener(bad_lock,&bad_listener,NULL);
                struct wl_surface *other=wl_compositor_create_surface(compositor);
                bad_role=ext_session_lock_v1_get_lock_surface(bad_lock,other,output);
                ext_session_lock_surface_v1_add_listener(bad_role,&bad_surface_listener,NULL);
            }else if(!strcmp(line,"same_destroy")){
                if(!bad_lock||!bad_role)abort();
                ext_session_lock_surface_v1_destroy(bad_role);bad_role=NULL;
                ext_session_lock_v1_destroy(bad_lock);bad_lock=NULL;
            }else if(!strcmp(line,"same_unlock")){
                if(!bad_lock)abort();
                ext_session_lock_v1_unlock_and_destroy(bad_lock);bad_lock=NULL;
            }
            else if(!strcmp(line,"destroy_role")){if(!role)abort();ext_session_lock_surface_v1_destroy(role);role=NULL;}
            else if(!strcmp(line,"unlock")){
                if(!lock)abort();ext_session_lock_v1_unlock_and_destroy(lock);lock=NULL;
            }else if(!strcmp(line,"exit"))break;
            else if(strcmp(line,"status"))return 6;
            if(!sync_display())return 5;
            #ifdef MYWM_LOCK_RESIZE_PROBE
            printf("DONE %s %d %d %d %u %u\n",line,accepted,finished,configured,configured_width,configured_height);
#elif defined(MYWM_LOCK_KEYBOARD_PROBE)
            printf("DONE %s %d %d %d %d %d %d %u %u %u %u\n",line,accepted,finished,configured,bad_accepted,bad_finished,bad_configured,mods,shift_up,a_down,a_up);
#else
            printf("DONE %s %d %d %d %d %d %d\n",line,accepted,finished,configured,bad_accepted,bad_finished,bad_configured);
#endif
            fflush(stdout);
        }
    }
    wl_display_disconnect(display);return 0;
}

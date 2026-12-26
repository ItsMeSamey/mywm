// Native xdg-shell v6 state and actual wl_surface.frame lifecycle fixture.
#define _GNU_SOURCE
#if defined(MYWM_TEST_ACTIVATION) && defined(MYWM_TEST_BANK_KEYS)
#error "Build the activation and bank-key fixtures separately"
#endif
#include <wayland-client.h>
#include <sys/mman.h>
#include <unistd.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xdg-shell.h"
#ifdef MYWM_TEST_PIXEL_METADATA
#include "single-pixel-buffer.h"
#include "viewporter.h"
#include "content-type.h"
#endif
#ifdef MYWM_TEST_ACTIVATION
#include "xdg-activation.h"
static struct xdg_activation_v1 *activation;
static char *saved_token;
static unsigned token_done_count;
static void token_done(void *data,struct xdg_activation_token_v1 *token,const char *value){
    free(saved_token);saved_token=strdup(value);if(!saved_token)abort();token_done_count++;
    xdg_activation_token_v1_destroy(token);
}
static const struct xdg_activation_token_v1_listener token_l={.done=token_done};
#endif
static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
#ifdef MYWM_TEST_PIXEL_METADATA
static struct wp_single_pixel_buffer_manager_v1 *single_pixel;
static struct wp_viewporter *viewporter;
static struct wp_content_type_manager_v1 *content_type;
#endif
static unsigned requested_version = 6;
struct window {
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *top;
    struct wl_buffer *buffer;
    struct wl_callback *frame;
    int suspended, activated, configs, changes, frames, releases, attaches, unmapping, defer_first_buffer, w,h,cw,ch;
    uint32_t color;
#ifdef MYWM_TEST_PIXEL_METADATA
    struct wp_viewport *viewport;
    struct wp_content_type_v1 *content;
    int pixel;
#endif
#ifdef MYWM_TEST_ACTIVATION
    unsigned key_enter,key_leave,key_events,pointer_enter,pointer_leave,motions,buttons,axes;
#endif
#ifdef MYWM_TEST_BANK_KEYS
    unsigned test_keys;
#endif
};
static struct window windows[2];
#ifdef MYWM_TEST_ACTIVATION
static struct wl_keyboard *keyboard;
static struct wl_pointer *pointer;
static struct window *keyboard_window, *pointer_window;
static wl_fixed_t pointer_x, pointer_y;
static struct window *lookup(struct wl_surface *surface){
    for(int i=0;i<2;i++)if(windows[i].surface==surface)return &windows[i];
    return NULL;
}
static void keymap(void *data, struct wl_keyboard*k,uint32_t format,int fd,uint32_t size){close(fd);}
static void key_enter(void*data,struct wl_keyboard*k,uint32_t serial,struct wl_surface*s,struct wl_array*keys){
    keyboard_window=lookup(s);if(keyboard_window)keyboard_window->key_enter++;
}
static void key_leave(void*data,struct wl_keyboard*k,uint32_t serial,struct wl_surface*s){
    struct window*w=lookup(s);if(w)w->key_leave++;keyboard_window=NULL;
}
static void key_event(void*data,struct wl_keyboard*k,uint32_t serial,uint32_t time,uint32_t key,uint32_t state){
    if(keyboard_window)keyboard_window->key_events++;
}
static void key_mod(void*data,struct wl_keyboard*k,uint32_t serial,uint32_t dep,uint32_t lat,uint32_t lock,uint32_t group){}
static const struct wl_keyboard_listener keyboard_l={
    .keymap=keymap,.enter=key_enter,.leave=key_leave,.key=key_event,.modifiers=key_mod
};
static void pointer_enter(void*data,struct wl_pointer*p,uint32_t serial,struct wl_surface*s,wl_fixed_t x,wl_fixed_t y){
    pointer_window=lookup(s);if(pointer_window){pointer_window->pointer_enter++;pointer_x=x;pointer_y=y;}
}
static void pointer_leave(void*data,struct wl_pointer*p,uint32_t serial,struct wl_surface*s){
    struct window*w=lookup(s);if(w)w->pointer_leave++;pointer_window=NULL;
}
static void pointer_motion(void*data,struct wl_pointer*p,uint32_t time,wl_fixed_t x,wl_fixed_t y){
    if(pointer_window){pointer_window->motions++;pointer_x=x;pointer_y=y;}
}
static void pointer_button(void*data,struct wl_pointer*p,uint32_t serial,uint32_t time,uint32_t button,uint32_t state){
    if(pointer_window)pointer_window->buttons++;
}
static void pointer_axis(void*data,struct wl_pointer*p,uint32_t time,uint32_t axis,wl_fixed_t value){
    if(pointer_window)pointer_window->axes++;
}
static const struct wl_pointer_listener pointer_l={
    .enter=pointer_enter,.leave=pointer_leave,.motion=pointer_motion,.button=pointer_button,.axis=pointer_axis
};
static void seat_caps(void*data,struct wl_seat*s,uint32_t caps){
    if((caps&WL_SEAT_CAPABILITY_KEYBOARD)&&!keyboard){keyboard=wl_seat_get_keyboard(s);wl_keyboard_add_listener(keyboard,&keyboard_l,NULL);}
    if((caps&WL_SEAT_CAPABILITY_POINTER)&&!pointer){pointer=wl_seat_get_pointer(s);wl_pointer_add_listener(pointer,&pointer_l,NULL);}
}
static const struct wl_seat_listener seat_l={.capabilities=seat_caps};
#endif
#ifdef MYWM_TEST_BANK_KEYS
static struct wl_seat *seat;
static struct wl_keyboard *keyboard;
static struct wl_surface *key_focus;
static void keymap(void*p,struct wl_keyboard*k,uint32_t f,int fd,uint32_t n){close(fd);}
static void enter(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*w,struct wl_array*keys){key_focus=w;}
static void leave(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*w){if(key_focus==w)key_focus=NULL;}
static void key(void*p,struct wl_keyboard*k,uint32_t s,uint32_t t,uint32_t code,uint32_t state){
    if(code!=30||state!=WL_KEYBOARD_KEY_STATE_PRESSED||!key_focus)return;
    for(int i=0;i<2;i++)if(windows[i].surface==key_focus)windows[i].test_keys++;
}
static void mods(void*p,struct wl_keyboard*k,uint32_t s,uint32_t a,uint32_t b,uint32_t c,uint32_t g){}
static void repeat(void*p,struct wl_keyboard*k,int32_t rate,int32_t delay){}
static const struct wl_keyboard_listener keyboard_l={.keymap=keymap,.enter=enter,.leave=leave,.key=key,.modifiers=mods,.repeat_info=repeat};
static void seat_caps(void*p,struct wl_seat*s,uint32_t caps){
    if((caps&WL_SEAT_CAPABILITY_KEYBOARD)&&!keyboard){keyboard=wl_seat_get_keyboard(s);wl_keyboard_add_listener(keyboard,&keyboard_l,NULL);}
}
static void seat_name(void*p,struct wl_seat*s,const char*n){}
static const struct wl_seat_listener seat_l={.capabilities=seat_caps,.name=seat_name};
#endif

static void ping(void *p,struct xdg_wm_base *x,uint32_t serial){xdg_wm_base_pong(x,serial);}
static const struct xdg_wm_base_listener wm_l={.ping=ping};
static void global(void *p,struct wl_registry *r,uint32_t name,const char *iface,uint32_t version){
    if(!strcmp(iface,"wl_compositor"))compositor=wl_registry_bind(r,name,&wl_compositor_interface,4);
    else if(!strcmp(iface,"wl_shm"))shm=wl_registry_bind(r,name,&wl_shm_interface,1);
#ifdef MYWM_TEST_PIXEL_METADATA
    else if(!strcmp(iface,"wp_single_pixel_buffer_manager_v1"))single_pixel=wl_registry_bind(r,name,&wp_single_pixel_buffer_manager_v1_interface,1);
    else if(!strcmp(iface,"wp_viewporter"))viewporter=wl_registry_bind(r,name,&wp_viewporter_interface,1);
    else if(!strcmp(iface,"wp_content_type_manager_v1"))content_type=wl_registry_bind(r,name,&wp_content_type_manager_v1_interface,1);
#endif
#ifdef MYWM_TEST_BANK_KEYS
    else if(!strcmp(iface,"wl_seat")){seat=wl_registry_bind(r,name,&wl_seat_interface,version<5?version:5);wl_seat_add_listener(seat,&seat_l,NULL);}
#endif
#ifdef MYWM_TEST_ACTIVATION
    else if(!strcmp(iface,"xdg_activation_v1"))activation=wl_registry_bind(r,name,&xdg_activation_v1_interface,1);
    else if(!strcmp(iface,"wl_seat")){
        struct wl_seat*s=wl_registry_bind(r,name,&wl_seat_interface,1);
        wl_seat_add_listener(s,&seat_l,NULL);
    }
#endif
    else if(!strcmp(iface,"xdg_wm_base")){
        wm=wl_registry_bind(r,name,&xdg_wm_base_interface,version<requested_version?version:requested_version);
        xdg_wm_base_add_listener(wm,&wm_l,NULL);
    }
}
static void remove_global(void*p,struct wl_registry*r,uint32_t n){}
static const struct wl_registry_listener reg_l={.global=global,.global_remove=remove_global};
static void released(void*p,struct wl_buffer*b){((struct window*)p)->releases++;}
static const struct wl_buffer_listener buffer_l={.release=released};
static struct wl_buffer *make_buffer(struct window *v,int w,int h){
    if(w<=0||h<=0||w>4096||h>4096)abort();
#ifdef MYWM_TEST_PIXEL_METADATA
    if(v->pixel){
        // Protocol uses premultiplied 32-bit components; opaque fixture
        // colors have exact values in all channels. No SHM/GPU allocation.
        struct wl_buffer*b=wp_single_pixel_buffer_manager_v1_create_u32_rgba_buffer(single_pixel,
            ((v->color>>16)&255)*UINT32_C(0x01010101),
            ((v->color>>8)&255)*UINT32_C(0x01010101),
            (v->color&255)*UINT32_C(0x01010101),UINT32_MAX);
        wl_buffer_add_listener(b,&buffer_l,v);
        return b;
    }
#endif
    size_t n=(size_t)w*h*4;
    int fd=memfd_create("mywm-visibility-fixture",MFD_CLOEXEC);
    if(fd<0||ftruncate(fd,n))abort();
    uint32_t *p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(p==MAP_FAILED)abort();
    for(size_t i=0;i<n/4;i++)p[i]=v->color;
    struct wl_shm_pool*pool=wl_shm_create_pool(shm,fd,n);
    struct wl_buffer*b=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_ARGB8888);
    wl_buffer_add_listener(b,&buffer_l,v);
    wl_shm_pool_destroy(pool);munmap(p,n);close(fd);return b;
}
static void top_config(void*p,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*states){
    struct window*v=p;v->cw=w;v->ch=h;int suspended=0;v->activated=0;
    uint32_t*s;wl_array_for_each(s,states){if(*s==XDG_TOPLEVEL_STATE_SUSPENDED)suspended=1;if(*s==XDG_TOPLEVEL_STATE_ACTIVATED)v->activated=1;}
    if(suspended!=v->suspended){v->changes++;v->suspended=suspended;}
}
static void top_close(void*p,struct xdg_toplevel*t){}
static void top_bounds(void*p,struct xdg_toplevel*t,int32_t w,int32_t h){}
static void top_caps(void*p,struct xdg_toplevel*t,struct wl_array*a){}
static const struct xdg_toplevel_listener top_l={.configure=top_config,.close=top_close,.configure_bounds=top_bounds,.wm_capabilities=top_caps};
#ifdef MYWM_TEST_PIXEL_METADATA
static void set_pixel_view(struct window*v,int w,int h){
    if(v->pixel){
        wp_viewport_set_source(v->viewport,wl_fixed_from_int(0),wl_fixed_from_int(0),wl_fixed_from_int(1),wl_fixed_from_int(1));
        wl_surface_set_buffer_transform(v->surface,WL_OUTPUT_TRANSFORM_90);
    }else{
        wl_fixed_t unset=wl_fixed_from_int(-1);
        wp_viewport_set_source(v->viewport,unset,unset,unset,unset);
        wl_surface_set_buffer_transform(v->surface,WL_OUTPUT_TRANSFORM_NORMAL);
    }
    wp_viewport_set_destination(v->viewport,w,h);
}
static void replace_pixel_buffer(struct window*v,int pixel,uint32_t color){
    v->pixel=pixel;v->color=color;set_pixel_view(v,v->w,v->h);
    struct wl_buffer*b=make_buffer(v,v->w,v->h);
    wl_surface_attach(v->surface,b,0,0);wl_surface_damage(v->surface,0,0,v->w,v->h);
    if(v->buffer)wl_buffer_destroy(v->buffer);
    v->buffer=b;v->attaches++;wl_surface_commit(v->surface);
}
#endif
static void configure(void*p,struct xdg_surface*s,uint32_t serial){
    struct window*v=p;if(v->unmapping){fprintf(stderr,"premature configure on null-unmap\n");exit(9);}v->configs++;xdg_surface_ack_configure(s,serial);
    if(v->defer_first_buffer&&!v->buffer)return;
    int w=v->cw?v->cw:v->w,h=v->ch?v->ch:v->h;
    if(w<=0)w=320;if(h<=0)h=220;
    if(!v->buffer||w!=v->w||h!=v->h){
#ifdef MYWM_TEST_PIXEL_METADATA
        set_pixel_view(v,w,h);
#endif
        struct wl_buffer*b=make_buffer(v,w,h);
        wl_surface_attach(v->surface,b,0,0);wl_surface_damage(v->surface,0,0,w,h);
        if(v->buffer)wl_buffer_destroy(v->buffer);
        v->buffer=b;v->w=w;v->h=h;v->attaches++;
    }
    xdg_surface_set_window_geometry(s,0,0,w,h);
    wl_surface_commit(v->surface);
}
static const struct xdg_surface_listener surf_l={.configure=configure};
static void frame_done(void*p,struct wl_callback*c,uint32_t time){
    struct window*v=p;v->frames++;wl_callback_destroy(c);v->frame=NULL;
}
static const struct wl_callback_listener frame_l={.done=frame_done};
static void sync_roundtrips(void){
    if(wl_display_roundtrip(display)<0||wl_display_roundtrip(display)<0)exit(4);
}
static void create(int i,int defer){
    struct window*v=&windows[i];*v=(struct window){.defer_first_buffer=defer,.color=i?0xff22dd22:0xffdd2222};
    v->surface=wl_compositor_create_surface(compositor);
#ifdef MYWM_TEST_PIXEL_METADATA
    v->pixel=1;
    v->viewport=wp_viewporter_get_viewport(viewporter,v->surface);
    v->content=wp_content_type_manager_v1_get_surface_content_type(content_type,v->surface);
    wp_content_type_v1_set_content_type(v->content,WP_CONTENT_TYPE_V1_TYPE_VIDEO);
#endif
    v->xdg=xdg_wm_base_get_xdg_surface(wm,v->surface);
    xdg_surface_add_listener(v->xdg,&surf_l,v);
    v->top=xdg_surface_get_toplevel(v->xdg);xdg_toplevel_add_listener(v->top,&top_l,v);
    xdg_toplevel_set_title(v->top,i?"visibility-green":"visibility-red");
    wl_surface_commit(v->surface);sync_roundtrips();
    if(!v->configs||(!defer&&!v->buffer)||(defer&&v->buffer))abort();
}
#ifdef MYWM_TEST_ACTIVATION
static void request_tokens(struct window *v,unsigned count){
    // Owned, non-sensitive synthetic payload. Stay well below max Wayland
    // request size while ensuring stale token retention is observable.
    char id[129];memset(id,'x',sizeof(id)-1);id[sizeof(id)-1]=0;
    unsigned before=token_done_count;
    for(unsigned i=0;i<count;i++){
        struct xdg_activation_token_v1 *token=xdg_activation_v1_get_activation_token(activation);
        xdg_activation_token_v1_add_listener(token,&token_l,NULL);
        xdg_activation_token_v1_set_surface(token,v->surface);
        xdg_activation_token_v1_set_app_id(token,id);
        xdg_activation_token_v1_commit(token);
    }
    // Submit the burst together, rather than measuring a frame/roundtrip
    // per token. All requests are admitted inside one intended TTL window.
    sync_roundtrips();if(token_done_count!=before+count){fprintf(stderr,"token done mismatch %u %u\n",before,token_done_count);abort();}
}
static void destroy_window(struct window *v){
    if(keyboard_window==v)keyboard_window=NULL;
    if(pointer_window==v)pointer_window=NULL;
    if(v->frame)wl_callback_destroy(v->frame);
    if(v->buffer)wl_buffer_destroy(v->buffer);
    xdg_toplevel_destroy(v->top);xdg_surface_destroy(v->xdg);wl_surface_destroy(v->surface);
    v->frame=NULL;v->buffer=NULL;v->top=NULL;v->xdg=NULL;v->surface=NULL;
}
#endif
static void report(char*action,int i){
    struct window*v=&windows[i];
    printf("DONE %s %d %d %d %d %d %d %d %d %d %d",action,i,v->suspended,v->activated,v->configs,v->changes,v->frames,v->releases,v->attaches,v->w,v->h);
#ifdef MYWM_TEST_ACTIVATION
    printf(" %u %u %u %u %u %u %u %u",v->key_enter,v->key_leave,v->key_events,
           v->pointer_enter,v->pointer_leave,v->motions,v->buttons,v->axes);
#endif
#ifdef MYWM_TEST_BANK_KEYS
    printf(" %d %u",v->surface&&key_focus==v->surface,v->test_keys);
#endif
    putchar('\n');
    fflush(stdout);
}
int main(int argc,char**argv){
    if(argc==2)requested_version=(unsigned)atoi(argv[1]);
    display=wl_display_connect(NULL);if(!display)return 1;
    struct wl_registry*r=wl_display_get_registry(display);wl_registry_add_listener(r,&reg_l,NULL);sync_roundtrips();
    if(!wm||!shm||!compositor)return 2;
#ifdef MYWM_TEST_PIXEL_METADATA
    if(!single_pixel||!viewporter||!content_type)return 10;
#endif
#ifdef MYWM_TEST_BANK_KEYS
    if(!keyboard)return 8;
#endif
#ifdef MYWM_TEST_ACTIVATION
    if(!activation)return 3;
#endif
    printf("READY %u\n",xdg_wm_base_get_version(wm));fflush(stdout);
    char line[100], action[40];int i;
    while(1){
        if(wl_display_dispatch_pending(display)<0||wl_display_flush(display)<0)return 4;
        struct pollfd p[2]={{wl_display_get_fd(display),POLLIN,0},{STDIN_FILENO,POLLIN,0}};
        if(poll(p,2,-1)<0)continue;
        if(p[0].revents&POLLIN)if(wl_display_dispatch(display)<0)return 4;
        if(p[1].revents&(POLLIN|POLLHUP)){
            if(!fgets(line,sizeof(line),stdin))break;
            if(!strncmp(line,"quit",4))break;
            if(sscanf(line,"%39s %d",action,&i)!=2||i<0||i>1)return 5;
            struct window*v=&windows[i];
            if(!strcmp(action,"make"))create(i,0);
#ifdef MYWM_TEST_BANK_KEYS
            else if(!strcmp(action,"make-deferred"))create(i,1);
#endif
            else if(!strcmp(action,"frame")){
                if(!v->frame){v->frame=wl_surface_frame(v->surface);wl_callback_add_listener(v->frame,&frame_l,v);wl_surface_commit(v->surface);}
            }
#ifdef MYWM_TEST_ACTIVATION
            else if(!strcmp(action,"token"))request_tokens(v,1);
            else if(!strcmp(action,"burst"))request_tokens(v,128);
            else if(!strcmp(action,"activate")){if(!saved_token||!v->surface)abort();xdg_activation_v1_activate(activation,saved_token,v->surface);}
            else if(!strcmp(action,"destroy"))destroy_window(v);
            else if(!strcmp(action,"geometry-grow")||!strcmp(action,"geometry-shift")){
                // Smithay reads the newly committed xdg geometry before
                // Window::on_commit updates its cached buffer bbox. Grow
                // the actual buffer so the old bbox clamps this geometry
                // and the compositor's previous/committed comparison fires.
                // Offset additionally moves the surface origin beneath the
                // stationary global pointer, requiring real local motion.
                int shift=!strcmp(action,"geometry-shift");
                if(!v->surface||!v->buffer||v->w<=16||v->h<=0||v->w>4096)abort();
                int w=v->w+(shift?24:8),x=shift?8:0;
                struct wl_buffer*b=make_buffer(v,w,v->h);
                wl_surface_attach(v->surface,b,0,0);wl_surface_damage(v->surface,0,0,w,v->h);
                wl_buffer_destroy(v->buffer);v->buffer=b;v->w=w;v->attaches++;
                xdg_surface_set_window_geometry(v->xdg,x,0,w-x,v->h);
                wl_surface_commit(v->surface);
            }
            else if(!strcmp(action,"geometry-origin-only")){
                // Keep the exact same committed buffer and bbox, and move
                // only the xdg geometry origin (8 -> 16 logical units).
                if(!v->surface||!v->buffer||v->w<=32||v->h<=0)abort();
                xdg_surface_set_window_geometry(v->xdg,16,0,v->w-16,v->h);
                wl_surface_commit(v->surface);
            }
            else if(!strcmp(action,"pointer-coordinates")){
                sync_roundtrips();if(pointer_window!=v)abort();
                printf("DONE pointer-coordinates %d %d %d\n",i,(int)pointer_x,(int)pointer_y);fflush(stdout);continue;
            }
#endif
#ifdef MYWM_TEST_PIXEL_METADATA
            else if(!strcmp(action,"metadata")){
                wp_content_type_v1_set_content_type(v->content,WP_CONTENT_TYPE_V1_TYPE_NONE);
                wl_surface_commit(v->surface);
                wp_content_type_v1_destroy(v->content);
                v->content=wp_content_type_manager_v1_get_surface_content_type(content_type,v->surface);
                wp_content_type_v1_set_content_type(v->content,WP_CONTENT_TYPE_V1_TYPE_GAME);
                wl_surface_commit(v->surface);
            }
            else if(!strcmp(action,"shm"))replace_pixel_buffer(v,0,0xff2222dd);
            else if(!strcmp(action,"pixel"))replace_pixel_buffer(v,1,0xff22dd22);
#endif
            else if(!strcmp(action,"status")){}
            else if(!strcmp(action,"unmap")){
                v->unmapping=1;
                wl_surface_attach(v->surface,NULL,0,0);wl_surface_commit(v->surface);
                if(v->buffer)wl_buffer_destroy(v->buffer);v->buffer=NULL;
            }else if(!strcmp(action,"remap")){v->unmapping=0;wl_surface_commit(v->surface);}
            else return 6;
            sync_roundtrips();report(action,i);
        }
    }
#ifdef MYWM_TEST_ACTIVATION
    free(saved_token);
#endif
    wl_display_disconnect(display);return 0;
}

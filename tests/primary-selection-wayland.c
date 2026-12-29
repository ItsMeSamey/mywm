// Independent two-client primary/clipboard protocol test. Deliberately keep
// one old offer alive to prove the compositor revokes access, not just UI.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <sys/mman.h>
#include <unistd.h>
#include <poll.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xdg-shell.h"
#include "primary-selection.h"
#include "ext-session-lock.h"

static struct wl_display*d;
static struct wl_compositor*comp;
static struct wl_shm*shm;
static struct wl_seat*seat;
static struct wl_keyboard*keyboard;
static struct wl_data_device_manager*cdm;
static struct wl_data_device*cd;
static struct zwp_primary_selection_device_manager_v1*pdm;
static struct zwp_primary_selection_device_v1*pd;
static struct xdg_wm_base*wm;
static struct wl_surface*surface;
static struct xdg_surface*xdg;
static struct xdg_toplevel*top;
static struct wl_buffer*buffer;
static struct wl_data_offer*coffer,*savedc;
static struct wl_output*output;
static struct ext_session_lock_manager_v1*lockmgr;
static struct ext_session_lock_v1*locker;
static struct ext_session_lock_surface_v1*lockrole;
static struct wl_surface*locksurface;
static struct wl_buffer*lockbuffer;
static int lockaccepted,lockconfigured;
static const char core_mime[]="application/x-mywm-private-clipboard-fixture";
static struct zwp_primary_selection_offer_v1*poffer,*saved;
static struct wl_data_source*csource;
static struct zwp_primary_selection_source_v1*psource;
static struct wl_surface*keyboard_surface;
static int focused,pnull,cnull,psends,csends,pcancel,ccancel;
static uint32_t serial;
static char texts[128][128];
static unsigned next_text;
static struct wl_data_source*saved_source_c;
static struct zwp_primary_selection_source_v1*saved_source_p;
static const char *payload(const char*str){if(next_text>=128)abort();char*slot=texts[next_text++];snprintf(slot,128,"%s",str);return slot;}
static void rounds(void){if(wl_display_roundtrip(d)<0||wl_display_roundtrip(d)<0)exit(4);}
static void keymap(void*p,struct wl_keyboard*k,uint32_t f,int fd,uint32_t n){close(fd);}
static void enter(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*w,struct wl_array*keys){focused=1;keyboard_surface=w;serial=s;}
static void leave(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*w){focused=0;keyboard_surface=NULL;serial=s;}
static void key(void*p,struct wl_keyboard*k,uint32_t s,uint32_t t,uint32_t key,uint32_t state){serial=s;}
static void mods(void*p,struct wl_keyboard*k,uint32_t s,uint32_t a,uint32_t b,uint32_t c,uint32_t g){}
static void repeat(void*p,struct wl_keyboard*k,int32_t rate,int32_t delay){}
static const struct wl_keyboard_listener kl={.keymap=keymap,.enter=enter,.leave=leave,.key=key,.modifiers=mods,.repeat_info=repeat};
static void caps(void*p,struct wl_seat*s,uint32_t caps){
    if((caps&WL_SEAT_CAPABILITY_KEYBOARD)&&!keyboard){keyboard=wl_seat_get_keyboard(s);wl_keyboard_add_listener(keyboard,&kl,NULL);}
}
static void seatname(void*p,struct wl_seat*s,const char*n){}
static const struct wl_seat_listener sl={.capabilities=caps,.name=seatname};
static void ping(void*p,struct xdg_wm_base*x,uint32_t s){xdg_wm_base_pong(x,s);}
static const struct xdg_wm_base_listener wml={.ping=ping};
static void ogeom(void*p,struct wl_output*o,int32_t x,int32_t y,int32_t w,int32_t h,int32_t s,const char*m,const char*d,int32_t t){}
static void omode(void*p,struct wl_output*o,uint32_t f,int32_t w,int32_t h,int32_t r){}
static const struct wl_output_listener ol={.geometry=ogeom,.mode=omode};
static void global(void*p,struct wl_registry*r,uint32_t id,const char*n,uint32_t v){
    if(!strcmp(n,"wl_compositor"))comp=wl_registry_bind(r,id,&wl_compositor_interface,4);
    else if(!strcmp(n,"wl_shm"))shm=wl_registry_bind(r,id,&wl_shm_interface,1);
    else if(!strcmp(n,"wl_output")&&!output){output=wl_registry_bind(r,id,&wl_output_interface,1);wl_output_add_listener(output,&ol,NULL);}
    else if(!strcmp(n,"ext_session_lock_manager_v1"))lockmgr=wl_registry_bind(r,id,&ext_session_lock_manager_v1_interface,1);
    else if(!strcmp(n,"wl_seat")){seat=wl_registry_bind(r,id,&wl_seat_interface,v<5?v:5);wl_seat_add_listener(seat,&sl,NULL);}
    else if(!strcmp(n,"wl_data_device_manager"))cdm=wl_registry_bind(r,id,&wl_data_device_manager_interface,1);
    else if(!strcmp(n,"zwp_primary_selection_device_manager_v1"))pdm=wl_registry_bind(r,id,&zwp_primary_selection_device_manager_v1_interface,1);
    else if(!strcmp(n,"xdg_wm_base")){wm=wl_registry_bind(r,id,&xdg_wm_base_interface,v<6?v:6);xdg_wm_base_add_listener(wm,&wml,NULL);}
    else if(!strcmp(n,"zwlr_data_control_manager_v1")||!strcmp(n,"ext_data_control_manager_v1")){fprintf(stderr,"unexpected unprivileged data-control global\n");exit(15);}
}
static void removed(void*p,struct wl_registry*r,uint32_t id){}
static const struct wl_registry_listener rl={.global=global,.global_remove=removed};
static void topcfg(void*p,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array*a){}
static void topclose(void*p,struct xdg_toplevel*t){}
static void topbounds(void*p,struct xdg_toplevel*t,int32_t w,int32_t h){}
static void topcaps(void*p,struct xdg_toplevel*t,struct wl_array*a){}
static const struct xdg_toplevel_listener tl={.configure=topcfg,.close=topclose,.configure_bounds=topbounds,.wm_capabilities=topcaps};
static void configure(void*p,struct xdg_surface*s,uint32_t ser){
    xdg_surface_ack_configure(s,ser);
    if(!buffer){
        int w=320,h=200;size_t len=(size_t)w*h*4;int fd=memfd_create("primary-selection-fixture",MFD_CLOEXEC);
        if(fd<0||ftruncate(fd,len))abort();
        uint32_t*pix=mmap(NULL,len,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);if(pix==MAP_FAILED)abort();
        for(size_t i=0;i<len/4;i++)pix[i]=0xff446688;
        struct wl_shm_pool*pool=wl_shm_create_pool(shm,fd,len);
        buffer=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_XRGB8888);
        wl_shm_pool_destroy(pool);munmap(pix,len);close(fd);
        wl_surface_attach(surface,buffer,0,0);wl_surface_damage(surface,0,0,w,h);
    }
    wl_surface_commit(surface);
}
static const struct xdg_surface_listener xl={.configure=configure};
static void ptype(void*p,struct zwp_primary_selection_offer_v1*o,const char*m){}
static const struct zwp_primary_selection_offer_v1_listener pol={.offer=ptype};
static void pdata(void*p,struct zwp_primary_selection_device_v1*dev,struct zwp_primary_selection_offer_v1*o){zwp_primary_selection_offer_v1_add_listener(o,&pol,NULL);}
static void pselection(void*p,struct zwp_primary_selection_device_v1*dev,struct zwp_primary_selection_offer_v1*o){
    if(poffer&&poffer!=saved&&poffer!=o)zwp_primary_selection_offer_v1_destroy(poffer);
    poffer=o;if(!o)pnull++;
}
static const struct zwp_primary_selection_device_v1_listener pdl={.data_offer=pdata,.selection=pselection};
static void ctype(void*p,struct wl_data_offer*o,const char*m){}
static const struct wl_data_offer_listener col={.offer=ctype};
static void cdata(void*p,struct wl_data_device*dev,struct wl_data_offer*o){wl_data_offer_add_listener(o,&col,NULL);}
static void center(void*p,struct wl_data_device*dev,uint32_t s,struct wl_surface*w,wl_fixed_t x,wl_fixed_t y,struct wl_data_offer*o){}
static void cleave(void*p,struct wl_data_device*dev){}
static void cmotion(void*p,struct wl_data_device*dev,uint32_t t,wl_fixed_t x,wl_fixed_t y){}
static void cdrop(void*p,struct wl_data_device*dev){}
static void cselection(void*p,struct wl_data_device*dev,struct wl_data_offer*o){
    if(coffer&&coffer!=savedc&&coffer!=o)wl_data_offer_destroy(coffer);
    coffer=o;if(!o)cnull++;
}
static const struct wl_data_device_listener cdl={.data_offer=cdata,.enter=center,.leave=cleave,.motion=cmotion,.drop=cdrop,.selection=cselection};
static void psend(void*p,struct zwp_primary_selection_source_v1*s,const char*m,int fd){psends++;if(write(fd,p,strlen(p))<0){}close(fd);}
static void pcancelled(void*p,struct zwp_primary_selection_source_v1*s){pcancel++;}
static const struct zwp_primary_selection_source_v1_listener psl={.send=psend,.cancelled=pcancelled};
static void ctarget(void*p,struct wl_data_source*s,const char*m){}
static void csend(void*p,struct wl_data_source*s,const char*m,int fd){csends++;if(write(fd,p,strlen(p))<0){}close(fd);}
static void ccancelled(void*p,struct wl_data_source*s){ccancel++;}
static const struct wl_data_source_listener csl={.target=ctarget,.send=csend,.cancelled=ccancelled};
static void bindp(void){if(pd)abort();pd=zwp_primary_selection_device_manager_v1_get_device(pdm,seat);zwp_primary_selection_device_v1_add_listener(pd,&pdl,NULL);}
static void bindc(void){if(cd)abort();cd=wl_data_device_manager_get_data_device(cdm,seat);wl_data_device_add_listener(cd,&cdl,NULL);}
static void lockaccepted_cb(void*p,struct ext_session_lock_v1*l){lockaccepted=1;}
static void lockfinished_cb(void*p,struct ext_session_lock_v1*l){abort();}
static const struct ext_session_lock_v1_listener lockl={.locked=lockaccepted_cb,.finished=lockfinished_cb};
static void lockconfigure(void*p,struct ext_session_lock_surface_v1*role,uint32_t s,uint32_t w,uint32_t h){
    if(!w||!h||w>4096||h>4096)abort();
    ext_session_lock_surface_v1_ack_configure(role,s);
    if(!lockbuffer){
        size_t len=(size_t)w*h*4;int fd=memfd_create("private-clipboard-lock",MFD_CLOEXEC);
        if(fd<0||ftruncate(fd,len))abort();
        uint32_t*pix=mmap(NULL,len,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);if(pix==MAP_FAILED)abort();
        for(size_t i=0;i<len/4;i++)pix[i]=0xff334455;
        struct wl_shm_pool*pool=wl_shm_create_pool(shm,fd,len);
        lockbuffer=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_XRGB8888);
        wl_shm_pool_destroy(pool);munmap(pix,len);close(fd);
        wl_surface_attach(locksurface,lockbuffer,0,0);wl_surface_damage(locksurface,0,0,w,h);
    }
    wl_surface_commit(locksurface);lockconfigured=1;
}
static const struct ext_session_lock_surface_v1_listener locksurf={.configure=lockconfigure};
static void take_lock(void){
    if(!getenv("MYWM_PRIVATE_LOCK_FIXTURE")||!lockmgr||!output||locker)abort();
    locker=ext_session_lock_manager_v1_lock(lockmgr);ext_session_lock_v1_add_listener(locker,&lockl,NULL);
    locksurface=wl_compositor_create_surface(comp);lockrole=ext_session_lock_v1_get_lock_surface(locker,locksurface,output);
    ext_session_lock_surface_v1_add_listener(lockrole,&locksurf,NULL);
}
static void drop_lock(void){
    if(!locker||!lockaccepted||!lockconfigured)abort();
    ext_session_lock_surface_v1_destroy(lockrole);wl_surface_destroy(locksurface);
    ext_session_lock_v1_unlock_and_destroy(locker);locker=NULL;
}
static void make(int late){
    surface=wl_compositor_create_surface(comp);xdg=xdg_wm_base_get_xdg_surface(wm,surface);xdg_surface_add_listener(xdg,&xl,NULL);
    top=xdg_surface_get_toplevel(xdg);xdg_toplevel_add_listener(top,&tl,NULL);xdg_toplevel_set_title(top,"Synthetic selection");
    if(!late)bindc();
    wl_surface_commit(surface);rounds();
}
static void setp(const char *str){
    if(!pd)abort();
    psource=zwp_primary_selection_device_manager_v1_create_source(pdm);zwp_primary_selection_source_v1_add_listener(psource,&psl,(void*)payload(str));
    zwp_primary_selection_source_v1_offer(psource,"text/plain");zwp_primary_selection_device_v1_set_selection(pd,psource,serial);
}
static void setc(const char *str,int raw){
    if(!cd)abort();
    // Old source deliberately remains alive until disconnect; a stale offer
    // must not be accepted just because its provider still exists.
    csource=wl_data_device_manager_create_data_source(cdm);wl_data_source_add_listener(csource,&csl,(void*)payload(str));
    wl_data_source_offer(csource,raw?core_mime:"text/plain");wl_data_device_set_selection(cd,csource,serial);
}
static void receive(const char*cmd,int primary,int old,int raw){
    struct zwp_primary_selection_offer_v1*p=old?saved:poffer;
    struct wl_data_offer*c=old?savedc:coffer;
    if((primary&&!p)||(!primary&&!c)){printf("DONE %s -\n",cmd);return;}
    int f[2];if(pipe2(f,O_CLOEXEC|O_NONBLOCK))abort();
    if(primary)zwp_primary_selection_offer_v1_receive(p,"text/plain",f[1]);else wl_data_offer_receive(c,raw?core_mime:"text/plain",f[1]);
    close(f[1]);if(wl_display_flush(d)<0)exit(5);
    // Server either forwards to the separate source process or closes fd.
    char out[256];size_t len=0;int eof=0;
    for(int i=0;i<20;i++){
        struct pollfd waiter[2]={{f[0],POLLIN|POLLHUP,0},{wl_display_get_fd(d),POLLIN,0}};
        if(poll(waiter,2,100)>0){
            if(waiter[1].revents&POLLIN){if(wl_display_dispatch(d)<0||wl_display_flush(d)<0)exit(5);}
            if(waiter[0].revents&(POLLIN|POLLHUP)){
                ssize_t n=read(f[0],out+len,sizeof(out)-len-1);
                if(n==0){eof=1;break;}
                if(n>0)len+=(size_t)n;
            }
        }
    }
    close(f[0]);if(!eof){fprintf(stderr,"selection transfer did not close\n");exit(17);}
    out[len]=0;printf("DONE %s %s\n",cmd,len?out:"-");
}
static void status(const char*cmd){printf("DONE %.*s %d %d %d %d %d %d %d %d %d\n",(int)strcspn(cmd," "),cmd,focused,poffer!=NULL,coffer!=NULL,pnull,cnull,psends,csends,pcancel,ccancel);}
#ifdef MYWM_GUI_SCOPE_FIXTURE
int gui_fd(void);
void gui_dispatch(void);
void gui_command(const char *text);
#endif
int main(void){
    d=wl_display_connect(NULL);if(!d)return 1;
    struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&rl,NULL);rounds();
    if(!comp||!shm||!wm||!seat||!cdm||!pdm)return 2;
    puts("READY");fflush(stdout);
    char cmd[256];
    while(1){
        if(wl_display_dispatch_pending(d)<0||wl_display_flush(d)<0)return 4;
#ifdef MYWM_GUI_SCOPE_FIXTURE
        struct pollfd p[3]={{wl_display_get_fd(d),POLLIN,0},{STDIN_FILENO,POLLIN,0},{gui_fd(),POLLIN,0}};
        if(poll(p,3,-1)<0)continue;
        if(p[2].revents&POLLIN)gui_dispatch();
#else
        struct pollfd p[2]={{wl_display_get_fd(d),POLLIN,0},{STDIN_FILENO,POLLIN,0}};
        if(poll(p,2,-1)<0)continue;
#endif
        if(p[0].revents&POLLIN)if(wl_display_dispatch(d)<0)return 4;
        if(p[1].revents&(POLLIN|POLLHUP)){
            if(!fgets(cmd,sizeof(cmd),stdin))break;cmd[strcspn(cmd,"\r\n")]=0;
            if(!strcmp(cmd,"quit"))break;
#ifdef MYWM_GUI_SCOPE_FIXTURE
            if(!strncmp(cmd,"gui ",4)){gui_command(cmd+4);continue;}
#endif
            if(!strcmp(cmd,"make"))make(0);
            else if(!strcmp(cmd,"make-latec"))make(1);
            else if(!strcmp(cmd,"bindc"))bindc();
            else if(!strcmp(cmd,"bindp"))bindp();
            else if(!strncmp(cmd,"setp ",5))setp(cmd+5);
            else if(!strncmp(cmd,"setc ",5))setc(cmd+5,0);
            else if(!strcmp(cmd,"setc-double-lf"))setc("\n\n",0);
            else if(!strncmp(cmd,"setc-raw ",9))setc(cmd+9,1);
            else if(!strcmp(cmd,"save-source-c")){if(!csource||saved_source_c)abort();saved_source_c=csource;}
            else if(!strcmp(cmd,"save-source-p")){if(!psource||saved_source_p)abort();saved_source_p=psource;}
            else if(!strcmp(cmd,"destroy-saved-source-c")){if(!saved_source_c)abort();if(csource==saved_source_c)csource=NULL;wl_data_source_destroy(saved_source_c);saved_source_c=NULL;}
            else if(!strcmp(cmd,"destroy-saved-source-p")){if(!saved_source_p)abort();if(psource==saved_source_p)psource=NULL;zwp_primary_selection_source_v1_destroy(saved_source_p);saved_source_p=NULL;}
            else if(!strcmp(cmd,"save-c")){if(!coffer||savedc)abort();savedc=coffer;}
            else if(!strcmp(cmd,"drop-saved-c")){if(savedc&&savedc!=coffer)wl_data_offer_destroy(savedc);savedc=NULL;}
            else if(!strcmp(cmd,"clear-c")){wl_data_device_set_selection(cd,NULL,serial);}
            else if(!strcmp(cmd,"destroy-c")){if(!csource)abort();wl_data_source_destroy(csource);csource=NULL;}
            else if(!strcmp(cmd,"take-lock"))take_lock();
            else if(!strcmp(cmd,"drop-lock"))drop_lock();
            else if(!strcmp(cmd,"save")){if(!poffer||saved)abort();saved=poffer;}
            else if(!strcmp(cmd,"drop-saved")){if(saved&&saved!=poffer)zwp_primary_selection_offer_v1_destroy(saved);saved=NULL;}
            else if(!strcmp(cmd,"destroy-p")){if(!psource)abort();zwp_primary_selection_source_v1_destroy(psource);psource=NULL;}
            else if(!strcmp(cmd,"readp")||!strcmp(cmd,"readc")||!strcmp(cmd,"read-stale")){
                receive(cmd,strcmp(cmd,"readc")!=0,!strcmp(cmd,"read-stale"),0);fflush(stdout);continue;
            }else if(!strcmp(cmd,"readc-raw")||!strcmp(cmd,"read-stale-c")){
                receive(cmd,0,!strcmp(cmd,"read-stale-c"),1);fflush(stdout);continue;
            }else if(!strcmp(cmd,"lock-status")){
                rounds();printf("DONE lock-status %d %d %d\n",lockaccepted,lockconfigured,keyboard_surface==locksurface&&locksurface!=NULL);fflush(stdout);continue;
            }else if(strcmp(cmd,"status"))return 5;
            rounds();status(cmd);fflush(stdout);
        }
    }
    wl_display_disconnect(d);return 0;
}

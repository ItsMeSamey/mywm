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
static struct wl_data_offer*coffer;
static struct zwp_primary_selection_offer_v1*poffer,*saved;
static struct wl_data_source*csource;
static struct zwp_primary_selection_source_v1*psource;
static int focused,pnull,cnull,psends,csends,pcancel,ccancel;
static uint32_t serial;
static char ptext[128],ctext[128];
static void rounds(void){if(wl_display_roundtrip(d)<0||wl_display_roundtrip(d)<0)exit(4);}
static void keymap(void*p,struct wl_keyboard*k,uint32_t f,int fd,uint32_t n){close(fd);}
static void enter(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*w,struct wl_array*keys){focused=1;serial=s;}
static void leave(void*p,struct wl_keyboard*k,uint32_t s,struct wl_surface*w){focused=0;serial=s;}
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
static void global(void*p,struct wl_registry*r,uint32_t id,const char*n,uint32_t v){
    if(!strcmp(n,"wl_compositor"))comp=wl_registry_bind(r,id,&wl_compositor_interface,4);
    else if(!strcmp(n,"wl_shm"))shm=wl_registry_bind(r,id,&wl_shm_interface,1);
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
    if(coffer&&coffer!=o)wl_data_offer_destroy(coffer);
    coffer=o;if(!o)cnull++;
}
static const struct wl_data_device_listener cdl={.data_offer=cdata,.enter=center,.leave=cleave,.motion=cmotion,.drop=cdrop,.selection=cselection};
static void psend(void*p,struct zwp_primary_selection_source_v1*s,const char*m,int fd){psends++;if(write(fd,ptext,strlen(ptext))<0){}close(fd);}
static void pcancelled(void*p,struct zwp_primary_selection_source_v1*s){pcancel++;}
static const struct zwp_primary_selection_source_v1_listener psl={.send=psend,.cancelled=pcancelled};
static void ctarget(void*p,struct wl_data_source*s,const char*m){}
static void csend(void*p,struct wl_data_source*s,const char*m,int fd){csends++;if(write(fd,ctext,strlen(ctext))<0){}close(fd);}
static void ccancelled(void*p,struct wl_data_source*s){ccancel++;}
static const struct wl_data_source_listener csl={.target=ctarget,.send=csend,.cancelled=ccancelled};
static void bindp(void){if(pd)abort();pd=zwp_primary_selection_device_manager_v1_get_device(pdm,seat);zwp_primary_selection_device_v1_add_listener(pd,&pdl,NULL);}
static void make(void){
    surface=wl_compositor_create_surface(comp);xdg=xdg_wm_base_get_xdg_surface(wm,surface);xdg_surface_add_listener(xdg,&xl,NULL);
    top=xdg_surface_get_toplevel(xdg);xdg_toplevel_add_listener(top,&tl,NULL);xdg_toplevel_set_title(top,"Synthetic selection");
    cd=wl_data_device_manager_get_data_device(cdm,seat);wl_data_device_add_listener(cd,&cdl,NULL);
    wl_surface_commit(surface);rounds();
}
static void setp(const char *str){
    if(!pd)abort();snprintf(ptext,sizeof(ptext),"%s",str);
    psource=zwp_primary_selection_device_manager_v1_create_source(pdm);zwp_primary_selection_source_v1_add_listener(psource,&psl,NULL);
    zwp_primary_selection_source_v1_offer(psource,"text/plain");zwp_primary_selection_device_v1_set_selection(pd,psource,serial);
}
static void setc(const char *str){
    if(csource)abort();snprintf(ctext,sizeof(ctext),"%s",str);
    csource=wl_data_device_manager_create_data_source(cdm);wl_data_source_add_listener(csource,&csl,NULL);
    wl_data_source_offer(csource,"text/plain");wl_data_device_set_selection(cd,csource,serial);
}
static void receive(const char*cmd,int primary,int old){
    struct zwp_primary_selection_offer_v1*p=old?saved:poffer;
    if((primary&&!p)||(!primary&&!coffer)){printf("DONE %s -\n",cmd);return;}
    int f[2];if(pipe2(f,O_CLOEXEC|O_NONBLOCK))abort();
    if(primary)zwp_primary_selection_offer_v1_receive(p,"text/plain",f[1]);else wl_data_offer_receive(coffer,"text/plain",f[1]);
    close(f[1]);if(wl_display_flush(d)<0)exit(5);
    // Server either forwards to the separate source process or closes fd.
    char out[256];size_t len=0;
    for(int i=0;i<20;i++){
        struct pollfd waiter[2]={{f[0],POLLIN|POLLHUP,0},{wl_display_get_fd(d),POLLIN,0}};
        if(poll(waiter,2,100)>0){
            if(waiter[1].revents&POLLIN){if(wl_display_dispatch(d)<0||wl_display_flush(d)<0)exit(5);}
            if(waiter[0].revents&(POLLIN|POLLHUP)){
                ssize_t n=read(f[0],out+len,sizeof(out)-len-1);
                if(n==0)break;
                if(n>0)len+=(size_t)n;
            }
        }
    }
    close(f[0]);out[len]=0;printf("DONE %s %s\n",cmd,len?out:"-");
}
static void status(const char*cmd){printf("DONE %.*s %d %d %d %d %d %d %d %d %d\n",(int)strcspn(cmd," "),cmd,focused,poffer!=NULL,coffer!=NULL,pnull,cnull,psends,csends,pcancel,ccancel);}
int main(void){
    d=wl_display_connect(NULL);if(!d)return 1;
    struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&rl,NULL);rounds();
    if(!comp||!shm||!wm||!seat||!cdm||!pdm)return 2;
    puts("READY");fflush(stdout);
    char cmd[256];
    while(1){
        if(wl_display_dispatch_pending(d)<0||wl_display_flush(d)<0)return 4;
        struct pollfd p[2]={{wl_display_get_fd(d),POLLIN,0},{STDIN_FILENO,POLLIN,0}};
        if(poll(p,2,-1)<0)continue;
        if(p[0].revents&POLLIN)if(wl_display_dispatch(d)<0)return 4;
        if(p[1].revents&(POLLIN|POLLHUP)){
            if(!fgets(cmd,sizeof(cmd),stdin))break;cmd[strcspn(cmd,"\r\n")]=0;
            if(!strcmp(cmd,"quit"))break;
            if(!strcmp(cmd,"make"))make();
            else if(!strcmp(cmd,"bindp"))bindp();
            else if(!strncmp(cmd,"setp ",5))setp(cmd+5);
            else if(!strncmp(cmd,"setc ",5))setc(cmd+5);
            else if(!strcmp(cmd,"save")){if(!poffer||saved)abort();saved=poffer;}
            else if(!strcmp(cmd,"drop-saved")){if(saved&&saved!=poffer)zwp_primary_selection_offer_v1_destroy(saved);saved=NULL;}
            else if(!strcmp(cmd,"destroy-p")){if(!psource)abort();zwp_primary_selection_source_v1_destroy(psource);psource=NULL;}
            else if(!strcmp(cmd,"readp")||!strcmp(cmd,"readc")||!strcmp(cmd,"read-stale")){
                receive(cmd,strcmp(cmd,"readc")!=0,!strcmp(cmd,"read-stale"));fflush(stdout);continue;
            }else if(strcmp(cmd,"status"))return 5;
            rounds();status(cmd);fflush(stdout);
        }
    }
    wl_display_disconnect(d);return 0;
}

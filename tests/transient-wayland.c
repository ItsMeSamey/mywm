// Real xdg-shell client used only on an isolated test compositor.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <sys/mman.h>
#include <unistd.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xdg-shell.h"
#include "xdg-decoration.h"
#include "xdg-dialog.h"
#include "xdg-foreign.h"

static struct wl_display *d;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm;
static struct zxdg_decoration_manager_v1 *decorations;
static struct xdg_wm_dialog_v1 *dialogs;
static struct zxdg_exporter_v2 *exporter;
static struct zxdg_importer_v2 *importer;
static struct zxdg_exported_v2 *exported;
static struct zxdg_imported_v2 *imported;
static char *export_handle;
static struct wl_surface *popup_surface;
static struct xdg_surface *popup_xdg;
static struct xdg_popup *popup;
struct window {
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *top;
    struct zxdg_toplevel_decoration_v1 *decoration;
    struct xdg_dialog_v1 *dialog;
    struct wl_buffer *buffer;
    int natural_w,natural_h,cfg_w,cfg_h,bound_w,bound_h,actual_w,actual_h,tiles,expanded,configured,unmapping;
    const char *name;
};
static struct window mainw, pre, late, modalw, orphan, foreignw, cleared, unmapped_parent, mid, grand, late_child;
static struct window domain_windows[3];
static struct zxdg_exported_v2 *domain_exports[2];
static struct zxdg_imported_v2 *domain_imports[3];
static char *domain_handles[2];
static unsigned domain_destroyed[3];
static struct wl_buffer *make_buffer(int w,int h){
    if(w<=0||h<=0||w>4096||h>4096)abort();
    size_t n=(size_t)w*h*4;
    int fd=memfd_create("mywm-transient-fixture",MFD_CLOEXEC);
    if(fd<0||ftruncate(fd,n))abort();
    uint32_t*p=mmap(NULL,n,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(p==MAP_FAILED)abort();
    uint32_t color=(w==360&&h==190)?0xffdd2222:(w==600&&h==400)?0xff22dd22:0xff334455;
    for(size_t i=0;i<n/4;i++)p[i]=color;
    struct wl_shm_pool *pool=wl_shm_create_pool(shm,fd,n);
    struct wl_buffer *b=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);munmap(p,n);close(fd);return b;
}
static void ping(void *p,struct xdg_wm_base *b,uint32_t s){xdg_wm_base_pong(b,s);}
static const struct xdg_wm_base_listener wm_l={.ping=ping};
static void top_config(void *p,struct xdg_toplevel*t,int32_t w,int32_t h,struct wl_array *states){
    struct window *v=p;v->cfg_w=w;v->cfg_h=h;v->tiles=0;v->expanded=0;
    uint32_t *s;wl_array_for_each(s,states){
        if(*s>=XDG_TOPLEVEL_STATE_TILED_LEFT&&*s<=XDG_TOPLEVEL_STATE_TILED_BOTTOM)v->tiles++;
        if(*s==XDG_TOPLEVEL_STATE_MAXIMIZED||*s==XDG_TOPLEVEL_STATE_FULLSCREEN)v->expanded++;
    }
}
static void top_close(void *p,struct xdg_toplevel*t){}
static void top_bounds(void *p,struct xdg_toplevel*t,int32_t w,int32_t h){struct window*v=p;v->bound_w=w;v->bound_h=h;}
static void top_caps(void*p,struct xdg_toplevel*t,struct wl_array*a){}
static const struct xdg_toplevel_listener top_l={.configure=top_config,.close=top_close,.configure_bounds=top_bounds,.wm_capabilities=top_caps};
static void configure(void*p,struct xdg_surface*s,uint32_t serial){
    struct window*v=p;xdg_surface_ack_configure(s,serial);v->configured++;
    if(v->unmapping){fprintf(stderr,"unexpected configure during null-unmap: %s\n",v->name);exit(9);}
    int w=v->cfg_w?v->cfg_w:v->natural_w,h=v->cfg_h?v->cfg_h:v->natural_h;
    if(!v->buffer||w!=v->actual_w||h!=v->actual_h){
        struct wl_buffer*b=make_buffer(w,h);
        wl_surface_attach(v->surface,b,0,0);wl_surface_damage(v->surface,0,0,w,h);
        if(v->buffer)wl_buffer_destroy(v->buffer);
        v->buffer=b;v->actual_w=w;v->actual_h=h;
    }
    xdg_surface_set_window_geometry(v->xdg,0,0,w,h);
    wl_surface_commit(v->surface);
}
static const struct xdg_surface_listener surf_l={.configure=configure};
static void decor_mode(void*p,struct zxdg_toplevel_decoration_v1*t,uint32_t mode){}
static const struct zxdg_toplevel_decoration_v1_listener decor_l={.configure=decor_mode};
static void global(void*p,struct wl_registry*r,uint32_t name,const char*iface,uint32_t version){
    if(!strcmp(iface,"wl_compositor"))compositor=wl_registry_bind(r,name,&wl_compositor_interface,4);
    else if(!strcmp(iface,"wl_shm"))shm=wl_registry_bind(r,name,&wl_shm_interface,1);
    else if(!strcmp(iface,"xdg_wm_base")){wm=wl_registry_bind(r,name,&xdg_wm_base_interface,version>6?6:version);xdg_wm_base_add_listener(wm,&wm_l,NULL);}
    else if(!strcmp(iface,"zxdg_decoration_manager_v1"))decorations=wl_registry_bind(r,name,&zxdg_decoration_manager_v1_interface,1);
    else if(!strcmp(iface,"xdg_wm_dialog_v1"))dialogs=wl_registry_bind(r,name,&xdg_wm_dialog_v1_interface,1);
    else if(!strcmp(iface,"zxdg_exporter_v2"))exporter=wl_registry_bind(r,name,&zxdg_exporter_v2_interface,1);
    else if(!strcmp(iface,"zxdg_importer_v2"))importer=wl_registry_bind(r,name,&zxdg_importer_v2_interface,1);
}
static void remove_global(void*p,struct wl_registry*r,uint32_t name){}
static const struct wl_registry_listener reg_l={.global=global,.global_remove=remove_global};
static void handle(void*p,struct zxdg_exported_v2*x,const char*name){free(export_handle);export_handle=strdup(name);}
static const struct zxdg_exported_v2_listener export_l={.handle=handle};
static void foreign_destroyed(void*p,struct zxdg_imported_v2*x){}
static const struct zxdg_imported_v2_listener import_l={.destroyed=foreign_destroyed};
static void roundtrips(void){if(wl_display_roundtrip(d)<0||wl_display_roundtrip(d)<0){fprintf(stderr,"Wayland failed: %s\n",strerror(wl_display_get_error(d)));exit(4);}}
static void create_probe(struct window*v,const char*name,int w,int h,struct window*parent,int modal,int foreign,int early_modes){
    *v=(struct window){.name=name,.natural_w=w,.natural_h=h};
    v->surface=wl_compositor_create_surface(compositor);
    v->xdg=xdg_wm_base_get_xdg_surface(wm,v->surface);
    xdg_surface_add_listener(v->xdg,&surf_l,v);
    v->top=xdg_surface_get_toplevel(v->xdg);xdg_toplevel_add_listener(v->top,&top_l,v);
    xdg_toplevel_set_title(v->top,name);
    // Ask for decoration BEFORE setting parent. Previously this sent a
    // premature tile-size configure, even for an eventual transient.
    v->decoration=zxdg_decoration_manager_v1_get_toplevel_decoration(decorations,v->top);
    zxdg_toplevel_decoration_v1_add_listener(v->decoration,&decor_l,v);
    zxdg_toplevel_decoration_v1_set_mode(v->decoration,ZXDG_TOPLEVEL_DECORATION_V1_MODE_SERVER_SIDE);
    if(parent)xdg_toplevel_set_parent(v->top,parent->top);
    if(modal>=0){
        v->dialog=xdg_wm_dialog_v1_get_xdg_dialog(dialogs,v->top);
        if(modal)xdg_dialog_v1_set_modal(v->dialog);
    }
    if(foreign>0)zxdg_imported_v2_set_parent_of(imported,v->surface);
    if(foreign<0)xdg_toplevel_set_parent(v->top,NULL);
    if(early_modes){
        // Requests before the initial commit must be folded into the
        // natural configure, never produce a premature surface configure.
        xdg_toplevel_set_maximized(v->top);
        xdg_toplevel_set_fullscreen(v->top,NULL);
        xdg_toplevel_unset_maximized(v->top);
        xdg_toplevel_unset_fullscreen(v->top);
    }
    // Before empty initial commit, no configure is legal.
    roundtrips();if(v->configured){fprintf(stderr,"premature configure %s\n",name);exit(5);}
    wl_surface_commit(v->surface);roundtrips();
    if(!v->configured){fprintf(stderr,"missing initial configure %s\n",name);exit(6);}
}
static void create(struct window*v,const char*name,int w,int h,struct window*parent,int modal,int foreign){
    create_probe(v,name,w,h,parent,modal,foreign,0);
}
static void denied_mode_receipts(struct window*v){
    static const char *names[]={"maximize","maximize-repeat","unmaximize","unmaximize-repeat",
        "fullscreen","fullscreen-repeat","unfullscreen","unfullscreen-repeat"};
    roundtrips();int settled=v->configured;roundtrips();
    if(v->configured!=settled||v->expanded||v->tiles||v->cfg_w||v->cfg_h||
       v->actual_w!=v->natural_w||v->actual_h!=v->natural_h){
        fprintf(stderr,"transient mode fixture not settled at natural size\n");exit(16);
    }
    for(unsigned i=0;i<sizeof(names)/sizeof(names[0]);++i){
        int before=v->configured;
        switch(i/2){
            case 0:xdg_toplevel_set_maximized(v->top);break;
            case 1:xdg_toplevel_unset_maximized(v->top);break;
            case 2:xdg_toplevel_set_fullscreen(v->top,NULL);break;
            case 3:xdg_toplevel_unset_fullscreen(v->top);break;
        }
        roundtrips();
        if(v->configured==before){
            fprintf(stderr,"missing mandatory transient configure: %s\n",names[i]);exit(17);
        }
        if(v->configured!=before+1||v->expanded||v->tiles||v->cfg_w||v->cfg_h||
           v->actual_w!=v->natural_w||v->actual_h!=v->natural_h){
            fprintf(stderr,"unexpected transient mode configure: %s\n",names[i]);exit(18);
        }
        printf("MODE_RECEIPT %s %d %d %d %d %d %d\n",names[i],before,v->configured,
               v->cfg_w,v->cfg_h,v->actual_w,v->actual_h);
        fflush(stdout);
    }
}
static void destroy(struct window*v){
    if(v->dialog)xdg_dialog_v1_destroy(v->dialog);
    if(v->decoration)zxdg_toplevel_decoration_v1_destroy(v->decoration);
    xdg_toplevel_destroy(v->top);xdg_surface_destroy(v->xdg);wl_surface_destroy(v->surface);
    if(v->buffer)wl_buffer_destroy(v->buffer);
    v->surface=NULL;v->top=NULL;v->buffer=NULL;
}
static void domain_handle(void*p,struct zxdg_exported_v2*x,const char*name){
    (void)x;unsigned i=(unsigned)(uintptr_t)p;free(domain_handles[i]);domain_handles[i]=strdup(name);
}
static const struct zxdg_exported_v2_listener domain_export_listener={.handle=domain_handle};
static void domain_import_destroyed(void*p,struct zxdg_imported_v2*x){
    (void)x;domain_destroyed[(unsigned)(uintptr_t)p]++;
}
static const struct zxdg_imported_v2_listener domain_import_listener={.destroyed=domain_import_destroyed};
static int domain_command(const char*command){
    unsigned i=0,j=0;char token[64]={0};
    if(sscanf(command,"domain-make %u",&i)==1 && i<3){
        if(domain_windows[i].surface)return -1;
        create(&domain_windows[i],"private-domain",310,180,NULL,-1,0);
        printf("DOMAIN WINDOW %u %u\n",i,wl_proxy_get_id((struct wl_proxy*)domain_windows[i].surface));
    }else if(sscanf(command,"domain-export %u %u",&i,&j)==2 && i<2 && j<3){
        if(domain_exports[i]||!domain_windows[j].surface)return -1;
        domain_exports[i]=zxdg_exporter_v2_export_toplevel(exporter,domain_windows[j].surface);
        zxdg_exported_v2_add_listener(domain_exports[i],&domain_export_listener,(void*)(uintptr_t)i);
        roundtrips();if(!domain_handles[i])return -1;
        printf("DOMAIN HANDLE %u %s\n",i,domain_handles[i]);
    }else if(sscanf(command,"domain-import %u %63s",&i,token)==2 && i<3){
        if(domain_imports[i])return -1;
        domain_imports[i]=zxdg_importer_v2_import_toplevel(importer,token);
        zxdg_imported_v2_add_listener(domain_imports[i],&domain_import_listener,(void*)(uintptr_t)i);
        roundtrips();printf("DOMAIN IMPORT %u %u\n",i,domain_destroyed[i]);
    }else if(sscanf(command,"domain-parent %u %u",&i,&j)==2 && i<3 && j<3){
        if(!domain_imports[i]||!domain_windows[j].surface)return -1;
        zxdg_imported_v2_set_parent_of(domain_imports[i],domain_windows[j].surface);
        roundtrips();printf("DOMAIN PARENT %u %u\n",i,j);
    }else if(sscanf(command,"domain-unimport %u",&i)==1 && i<3){
        if(!domain_imports[i])return -1;
        zxdg_imported_v2_destroy(domain_imports[i]);domain_imports[i]=NULL;
        roundtrips();printf("DOMAIN UNIMPORT %u\n",i);
    }else if(sscanf(command,"domain-unexport %u",&i)==1 && i<2){
        if(!domain_exports[i])return -1;
        zxdg_exported_v2_destroy(domain_exports[i]);domain_exports[i]=NULL;
        roundtrips();printf("DOMAIN UNEXPORT %u\n",i);
    }else if(sscanf(command,"domain-destroy %u",&i)==1 && i<3){
        if(!domain_windows[i].surface)return -1;
        destroy(&domain_windows[i]);roundtrips();printf("DOMAIN DESTROY %u\n",i);
    }else if(!strcmp(command,"domain-status")){
        roundtrips();printf("DOMAIN STATUS %u %u %u\n",domain_destroyed[0],domain_destroyed[1],domain_destroyed[2]);
    }else{return -1;}
    fflush(stdout);return 0;
}
static void popup_config(void*p,struct xdg_popup*x,int32_t a,int32_t b,int32_t w,int32_t h){}
static void popup_done(void*p,struct xdg_popup*x){}
static void popup_reposition(void*p,struct xdg_popup*x,uint32_t token){}
static const struct xdg_popup_listener popup_l={.configure=popup_config,.popup_done=popup_done,.repositioned=popup_reposition};
static void popup_surf_config(void*p,struct xdg_surface*s,uint32_t serial){
    xdg_surface_ack_configure(s,serial);
    struct wl_buffer*b=make_buffer(120,80);wl_surface_attach(popup_surface,b,0,0);wl_surface_damage(popup_surface,0,0,120,80);wl_surface_commit(popup_surface);wl_buffer_destroy(b);
}
static const struct xdg_surface_listener popup_surf_l={.configure=popup_surf_config};
static void make_popup(void){
    popup_surface=wl_compositor_create_surface(compositor);
    popup_xdg=xdg_wm_base_get_xdg_surface(wm,popup_surface);xdg_surface_add_listener(popup_xdg,&popup_surf_l,NULL);
    struct xdg_positioner*pos=xdg_wm_base_create_positioner(wm);
    xdg_positioner_set_size(pos,120,80);xdg_positioner_set_anchor_rect(pos,20,20,10,10);
    xdg_positioner_set_anchor(pos,XDG_POSITIONER_ANCHOR_BOTTOM_RIGHT);
    xdg_positioner_set_gravity(pos,XDG_POSITIONER_GRAVITY_BOTTOM_RIGHT);
    popup=xdg_surface_get_popup(popup_xdg,mainw.xdg,pos);xdg_popup_add_listener(popup,&popup_l,NULL);xdg_positioner_destroy(pos);
    wl_surface_commit(popup_surface);roundtrips();
}
static void report(const char*command,struct window*v){
    if(v)printf("DONE %s %d %d %d %d %d %d %d %d\n",command,v->cfg_w,v->cfg_h,v->bound_w,v->bound_h,v->tiles,v->configured,v->actual_w,v->actual_h);
    else printf("DONE %s\n",command);
    fflush(stdout);
}
int main(void){
    d=wl_display_connect(NULL);if(!d)return 1;
    struct wl_registry*r=wl_display_get_registry(d);wl_registry_add_listener(r,&reg_l,NULL);roundtrips();
    if(!compositor||!shm||!wm||!decorations||!dialogs||!exporter||!importer){fprintf(stderr,"missing protocol globals\n");return 2;}
    puts("READY");fflush(stdout);
    char command[128];
    for(;;){
        if(wl_display_dispatch_pending(d)<0||wl_display_flush(d)<0)return 4;
        struct pollfd p[2]={{wl_display_get_fd(d),POLLIN,0},{STDIN_FILENO,POLLIN,0}};
        int rc=poll(p,2,-1);if(rc<0)continue;
        if(p[0].revents&POLLIN){if(wl_display_dispatch(d)<0)return 4;}
        if(p[1].revents&(POLLIN|POLLHUP)){
            if(!fgets(command,sizeof(command),stdin))break;
            command[strcspn(command,"\r\n")]=0;
            if(!strncmp(command,"domain-",7)){
                if(!getenv("MYWM_TEST_FOREIGN_DOMAINS")||domain_command(command))return 21;
                continue;
            }
            struct window*v=NULL;
            if(!strcmp(command,"main")){v=&mainw;create(v,"main",420,300,NULL,-1,0);}
            else if(!strcmp(command,"pre")){v=&pre;create(v,"pre",320,220,&mainw,0,0);}
            else if(!strcmp(command,"pre-early-modes")){v=&pre;create_probe(v,"pre-early-modes",320,220,&mainw,0,0,1);}
            else if(!strcmp(command,"denied-modes")){v=&pre;denied_mode_receipts(v);}
            else if(!strcmp(command,"clear-before")){v=&cleared;create(v,"cleared",260,170,&mainw,-1,-1);}
            else if(!strcmp(command,"late")){v=&late;create(v,"late",360,190,NULL,-1,0);}
            else if(!strcmp(command,"late-parent")){v=&late;xdg_toplevel_set_parent(v->top,mainw.top);roundtrips();}
            else if(!strcmp(command,"late-clear")){v=&late;xdg_toplevel_set_parent(v->top,NULL);roundtrips();}
            else if(!strcmp(command,"late-child")){v=&late_child;create(v,"late-child",250,150,&late,1,0);}
            else if(!strcmp(command,"late-child-normal")){v=&late_child;create(v,"late-child-normal",600,400,&late,0,0);}
            else if(!strcmp(command,"clear-pre")){v=&pre;xdg_toplevel_set_parent(v->top,NULL);roundtrips();}
            else if(!strcmp(command,"modal")){v=&modalw;create(v,"modal",280,160,&mainw,1,0);}
            else if(!strcmp(command,"unset-modal")){v=&modalw;xdg_dialog_v1_unset_modal(v->dialog);roundtrips();}
            else if(!strcmp(command,"orphan-modal")){v=&orphan;create(v,"orphan",260,170,NULL,1,0);}
            else if(!strcmp(command,"foreign")){
                exported=zxdg_exporter_v2_export_toplevel(exporter,mainw.surface);zxdg_exported_v2_add_listener(exported,&export_l,NULL);roundtrips();
                if(!export_handle)return 7;
                imported=zxdg_importer_v2_import_toplevel(importer,export_handle);zxdg_imported_v2_add_listener(imported,&import_l,NULL);roundtrips();
                v=&foreignw;create(v,"foreign",310,180,NULL,0,1);
            }
            else if(!strcmp(command,"mid")){v=&mid;create(v,"mid",300,210,&mainw,0,0);}
            else if(!strcmp(command,"grand")){v=&grand;create(v,"grand",220,145,&mid,0,0);}
            else if(!strcmp(command,"destroy-mid")){destroy(&mid);roundtrips();}
            else if(!strcmp(command,"popup")){make_popup();}
            else if(!strcmp(command,"destroy-popup")){xdg_popup_destroy(popup);xdg_surface_destroy(popup_xdg);wl_surface_destroy(popup_surface);roundtrips();}
            else if(!strcmp(command,"unmap-main")){
                v=&mainw;v->unmapping=1;wl_surface_attach(v->surface,NULL,0,0);wl_surface_commit(v->surface);if(v->buffer)wl_buffer_destroy(v->buffer);v->buffer=NULL;roundtrips();
            }
            else if(!strcmp(command,"unmapped-parent")){v=&unmapped_parent;create(v,"unmapped-parent",230,140,&mainw,-1,0);}
            else if(!strcmp(command,"remap-main")){
                v=&mainw;v->unmapping=0;v->configured=0;v->actual_w=v->actual_h=0;wl_surface_commit(v->surface);roundtrips();
            }
            else if(!strcmp(command,"destroy-main")){destroy(&mainw);roundtrips();}
            else if(!strcmp(command,"quit"))break;
            else {fprintf(stderr,"invalid fixture command %s\n",command);return 8;}
            report(command,v);
        }
    }
    wl_display_disconnect(d);
    return 0;
}

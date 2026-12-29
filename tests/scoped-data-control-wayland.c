// Raw WLR and ext data-control clients; no clipboard utility or host data.
// As a shell child in MyTerm this process has an actual foreground PTY.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include <poll.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <signal.h>
#include <sys/wait.h>
#include "wlr-data-control.h"
#include "ext-data-control.h"
static struct wl_display *display;
static struct wl_seat *seat;
static struct zwlr_data_control_manager_v1 *wm;
static struct ext_data_control_manager_v1 *em;
static struct zwlr_data_control_device_v1 *wd;
static struct ext_data_control_device_v1 *ed;
static struct zwlr_data_control_offer_v1 *wo[2],*wsaved[2];
static struct ext_data_control_offer_v1 *eo[2],*esaved[2];
static int core,primary,wfinished,efinished;
#ifdef MYWM_GUI_SCOPE_FIXTURE
static struct zwlr_data_control_source_v1 *wprepared;
static struct ext_data_control_source_v1 *eprepared;
#endif
static pid_t job_pid;
static int is_job,is_detached;
static const char raw_mime[]="application/x-mywm-private-clipboard-fixture";
static const char text_mime[]="text/plain;charset=utf-8";
struct payload { char value[96]; struct payload *next; };
static struct payload *payloads;
static void free_payloads(void){while(payloads){struct payload *p=payloads;payloads=p->next;free(p);}}
static struct payload *payload(const char *s){
    struct payload *p=calloc(1,sizeof(*p));if(!p)abort();
    if(strlen(s)>=sizeof(p->value))abort();
    strcpy(p->value,s);p->next=payloads;payloads=p;return p;
}
static void rounds(void){if(!display||wl_display_roundtrip(display)<0||wl_display_roundtrip(display)<0)abort();}
static void seat_caps(void*x,struct wl_seat*s,uint32_t caps){}
static void seat_name(void*x,struct wl_seat*s,const char*n){}
static const struct wl_seat_listener seat_listener={.capabilities=seat_caps,.name=seat_name};
static void global(void *x,struct wl_registry*r,uint32_t id,const char *name,uint32_t v){
    if(!strcmp(name,"wl_seat")){seat=wl_registry_bind(r,id,&wl_seat_interface,1);wl_seat_add_listener(seat,&seat_listener,NULL);}
    else if(!strcmp(name,"wl_data_device_manager"))core=1;
    else if(!strcmp(name,"zwp_primary_selection_device_manager_v1"))primary=1;
    else if(!strcmp(name,"zwlr_data_control_manager_v1"))wm=wl_registry_bind(r,id,&zwlr_data_control_manager_v1_interface,v<2?v:2);
    else if(!strcmp(name,"ext_data_control_manager_v1"))em=wl_registry_bind(r,id,&ext_data_control_manager_v1_interface,1);
}
static void removed(void*x,struct wl_registry*r,uint32_t id){}
static const struct wl_registry_listener registry_listener={.global=global,.global_remove=removed};
static void wmime(void *x,struct zwlr_data_control_offer_v1 *o,const char *m){}
static void emime(void *x,struct ext_data_control_offer_v1 *o,const char *m){}
static const struct zwlr_data_control_offer_v1_listener wol={.offer=wmime};
static const struct ext_data_control_offer_v1_listener eol={.offer=emime};
static void woffer(void*x,struct zwlr_data_control_device_v1*d,struct zwlr_data_control_offer_v1*o){zwlr_data_control_offer_v1_add_listener(o,&wol,NULL);}
static void eoffer(void*x,struct ext_data_control_device_v1*d,struct ext_data_control_offer_v1*o){ext_data_control_offer_v1_add_listener(o,&eol,NULL);}
static void wclipboard(void*x,struct zwlr_data_control_device_v1*d,struct zwlr_data_control_offer_v1*o){wo[0]=o;}
static void eclipboard(void*x,struct ext_data_control_device_v1*d,struct ext_data_control_offer_v1*o){eo[0]=o;}
static void wprimary(void*x,struct zwlr_data_control_device_v1*d,struct zwlr_data_control_offer_v1*o){wo[1]=o;}
static void eprimary(void*x,struct ext_data_control_device_v1*d,struct ext_data_control_offer_v1*o){eo[1]=o;}
static void wfinish(void*x,struct zwlr_data_control_device_v1*d){wfinished++;}
static void efinish(void*x,struct ext_data_control_device_v1*d){efinished++;}
static const struct zwlr_data_control_device_v1_listener wdl={.data_offer=woffer,.selection=wclipboard,.finished=wfinish,.primary_selection=wprimary};
static const struct ext_data_control_device_v1_listener edl={.data_offer=eoffer,.selection=eclipboard,.finished=efinish,.primary_selection=eprimary};
static void send_value(void *x,int fd){
    struct payload *p=x;size_t len=strlen(p->value);
    if(write(fd,p->value,len)!=(ssize_t)len){/* reader may have revoked */}close(fd);
}
static void wsend(void*x,struct zwlr_data_control_source_v1*s,const char*m,int fd){send_value(x,fd);}
static void esend(void*x,struct ext_data_control_source_v1*s,const char*m,int fd){send_value(x,fd);}
static void wcancel(void*x,struct zwlr_data_control_source_v1*s){}
static void ecancel(void*x,struct ext_data_control_source_v1*s){}
static const struct zwlr_data_control_source_v1_listener wsl={.send=wsend,.cancelled=wcancel};
static const struct ext_data_control_source_v1_listener esl={.send=esend,.cancelled=ecancel};
static void disconnect(void){
    if(display)wl_display_disconnect(display);
    display=NULL;seat=NULL;wm=NULL;em=NULL;wd=NULL;ed=NULL;
    core=primary=wfinished=efinished=0;
    memset(wo,0,sizeof wo);memset(eo,0,sizeof eo);memset(wsaved,0,sizeof wsaved);memset(esaved,0,sizeof esaved);
    free_payloads();
}
static void connect_display(void){
    disconnect();
    display=wl_display_connect(NULL);if(!display)abort();
    struct wl_registry*r=wl_display_get_registry(display);
    wl_registry_add_listener(r,&registry_listener,NULL);rounds();
    if(seat&&wm){wd=zwlr_data_control_manager_v1_get_data_device(wm,seat);zwlr_data_control_device_v1_add_listener(wd,&wdl,NULL);}
    if(seat&&em){ed=ext_data_control_manager_v1_get_data_device(em,seat);ext_data_control_device_v1_add_listener(ed,&edl,NULL);}
    rounds();
}
static void globals(int fd){dprintf(fd,"GLOBALS %d %d %d %d\n",!!wm,!!em,core,primary);}
static void set_value(int fd,char protocol,int target,const char *value,const char *mime){
    if(protocol=='w'&&wd){
        struct zwlr_data_control_source_v1*s=zwlr_data_control_manager_v1_create_data_source(wm);
        zwlr_data_control_source_v1_add_listener(s,&wsl,payload(value));zwlr_data_control_source_v1_offer(s,mime);
        if(target)zwlr_data_control_device_v1_set_primary_selection(wd,s);else zwlr_data_control_device_v1_set_selection(wd,s);
    }else if(protocol=='e'&&ed){
        struct ext_data_control_source_v1*s=ext_data_control_manager_v1_create_data_source(em);
        ext_data_control_source_v1_add_listener(s,&esl,payload(value));ext_data_control_source_v1_offer(s,mime);
        if(target)ext_data_control_device_v1_set_primary_selection(ed,s);else ext_data_control_device_v1_set_selection(ed,s);
    }else{dprintf(fd,"NO DEVICE\n");return;}
    rounds();dprintf(fd,"SET\n");
}
static void receive_value(int fd,char protocol,int target,int saved,const char*mime){
    int p[2];if(pipe2(p,O_CLOEXEC|O_NONBLOCK))abort();
    if(protocol=='w'){
        struct zwlr_data_control_offer_v1*o=saved?wsaved[target]:wo[target];
        if(!o){close(p[0]);close(p[1]);dprintf(fd,"NONE\n");return;}
        zwlr_data_control_offer_v1_receive(o,mime,p[1]);
    }else{
        struct ext_data_control_offer_v1*o=saved?esaved[target]:eo[target];
        if(!o){close(p[0]);close(p[1]);dprintf(fd,"NONE\n");return;}
        ext_data_control_offer_v1_receive(o,mime,p[1]);
    }
    close(p[1]);rounds();
    struct pollfd ready={.fd=p[0],.events=POLLIN|POLLHUP};
    if(poll(&ready,1,750)<=0){close(p[0]);dprintf(fd,"TIMEOUT\n");return;}
    char value[128]={0};ssize_t n=read(p[0],value,sizeof value-1);close(p[0]);
    if(n==0)dprintf(fd,"EOF\n");else if(n>0)dprintf(fd,"VALUE %s\n",value);else dprintf(fd,"READ ERROR\n");
}
// Simulate an actual terminal shell starting a foreground job without a
// pane switch or new lease. Both have the same controlling tty; only the
// kernel foreground process group distinguishes them.
static void spawn_job(int fd){
    if(is_job||job_pid>0||!isatty(STDIN_FILENO)||tcgetpgrp(STDIN_FILENO)!=getpgrp()){
        dprintf(fd,"JOB ERROR\n");return;
    }
    pid_t pid=fork();
    if(pid<0){dprintf(fd,"JOB ERROR\n");return;}
    if(pid==0){
        if(setpgid(0,0)<0)_exit(18);
        char *const argv[]={(char*)"scoped-data-control-wayland",(char*)"--job",NULL};
        execv("/proc/self/exe",argv);_exit(19);
    }
    // Either side can win the setpgid race, but the child must be in its
    // separate group before we acknowledge that it is available.
    if(setpgid(pid,pid)<0&&getpgid(pid)!=pid){
        kill(pid,SIGTERM);waitpid(pid,NULL,0);dprintf(fd,"JOB ERROR\n");return;
    }
    job_pid=pid;dprintf(fd,"JOB %ld\n",(long)pid);
}
static void spawn_detached(int fd){
    if(!is_job||!isatty(STDIN_FILENO)){dprintf(fd,"DETACHED ERROR\n");return;}
    pid_t pid=fork();if(pid<0){dprintf(fd,"DETACHED ERROR\n");return;}
    if(pid==0){if(setsid()<0)_exit(20);char *const argv[]={(char*)"scoped-data-control-wayland",(char*)"--detached",NULL};execv("/proc/self/exe",argv);_exit(21);}
    dprintf(fd,"DETACHED %ld\n",(long)pid);
}
static void focus_group(int fd,pid_t group){
    if(group<=0||tcsetpgrp(STDIN_FILENO,group)<0||tcgetpgrp(STDIN_FILENO)!=group){
        dprintf(fd,"GROUP ERROR\n");return;
    }
    dprintf(fd,"GROUP %ld\n",(long)group);
}
static void reap_job(int fd){
    if(job_pid<=0){dprintf(fd,"NO JOB\n");return;}
    int status;pid_t reaped=waitpid(job_pid,&status,WNOHANG);
    if(reaped==0){dprintf(fd,"RUNNING\n");return;}
    if(reaped!=job_pid||!WIFEXITED(status)||WEXITSTATUS(status)!=0){
        dprintf(fd,"REAP ERROR\n");job_pid=0;return;
    }
    job_pid=0;dprintf(fd,"REAPED\n");
}
#ifdef MYWM_GUI_SCOPE_FIXTURE
static void prepared(int fd,char protocol,int target,const char *value,int publish){
    if(protocol=='w'&&wd){
        if(!publish){wprepared=zwlr_data_control_manager_v1_create_data_source(wm);zwlr_data_control_source_v1_add_listener(wprepared,&wsl,payload(value));zwlr_data_control_source_v1_offer(wprepared,raw_mime);}
        else if(wprepared){if(target)zwlr_data_control_device_v1_set_primary_selection(wd,wprepared);else zwlr_data_control_device_v1_set_selection(wd,wprepared);}
    }else if(protocol=='e'&&ed){
        if(!publish){eprepared=ext_data_control_manager_v1_create_data_source(em);ext_data_control_source_v1_add_listener(eprepared,&esl,payload(value));ext_data_control_source_v1_offer(eprepared,raw_mime);}
        else if(eprepared){if(target)ext_data_control_device_v1_set_primary_selection(ed,eprepared);else ext_data_control_device_v1_set_selection(ed,eprepared);}
    }else{dprintf(fd,"NO DEVICE\n");return;}
    rounds();dprintf(fd,"SET\n");
}
#endif
// Run the actual installed clipboard clients in the real foreground pane
// process group. This fixture only passes fixed synthetic strings; the
// original raw source must keep dispatching while the child receives.
static void run_utility(int fd){
    if(!isatty(STDIN_FILENO)||tcgetpgrp(STDIN_FILENO)!=getpgrp()){
        dprintf(fd,"UTILITY ERROR\n");return;
    }
    const char *root=getenv("MYWM_SCOPED_TEST_ROOT");
    char script[4096];if(!root||snprintf(script,sizeof script,"%s/utility-fixture.sh",root)>=(int)sizeof script)abort();
    pid_t pid=fork();
    if(pid<0){dprintf(fd,"UTILITY ERROR\n");return;}
    if(pid==0){
        execl("/bin/sh","sh",script,NULL);_exit(24);
    }
    dprintf(fd,"UTILITY %ld\n",(long)pid);
}
static int command(int fd){
    char buffer[256]={0};ssize_t n=read(fd,buffer,sizeof buffer-1);
    if(n<=0)return 1;
    char op[24]={0},mode[24]={0},value[96]={0},proto=0,target=0;
    if(sscanf(buffer,"%23s",op)!=1)return 1;
    if(!strcmp(op,"connect")){connect_display();globals(fd);}
    else if(!strcmp(op,"spawn-job"))spawn_job(fd);
    else if(!strcmp(op,"run-utility"))run_utility(fd);
    else if(!strcmp(op,"spawn-detached"))spawn_detached(fd);
    else if(!strcmp(op,"foreground-job"))focus_group(fd,job_pid);
    else if(!strcmp(op,"foreground-root"))focus_group(fd,getpgrp());
    else if(!strcmp(op,"reap-job"))reap_job(fd);
#ifdef MYWM_GUI_SCOPE_FIXTURE
    else if(!strcmp(op,"status")){rounds();dprintf(fd,"FINISHED %d %d OFFERS %d %d %d %d\n",wfinished,efinished,!!wo[0],!!eo[0],!!wo[1],!!eo[1]);}
    else if(!strcmp(op,"prepare")&&sscanf(buffer,"%*s %c %c %95s",&proto,&target,value)==3)prepared(fd,proto,target=='p',value,0);
    else if(!strcmp(op,"publish")&&sscanf(buffer,"%*s %c %c",&proto,&target)==2)prepared(fd,proto,target=='p',"",1);
#else
    else if(!strcmp(op,"status")){rounds();dprintf(fd,"FINISHED %d %d\n",wfinished,efinished);}
#endif
    else if(!strcmp(op,"save")){memcpy(wsaved,wo,sizeof wo);memcpy(esaved,eo,sizeof eo);dprintf(fd,"SAVED\n");}
    else if(!strcmp(op,"clear")&&sscanf(buffer,"%*s %c %c",&proto,&target)==2){
        if(proto=='w'&&wd){if(target=='p')zwlr_data_control_device_v1_set_primary_selection(wd,NULL);else zwlr_data_control_device_v1_set_selection(wd,NULL);}
        else if(proto=='e'&&ed){if(target=='p')ext_data_control_device_v1_set_primary_selection(ed,NULL);else ext_data_control_device_v1_set_selection(ed,NULL);}
        rounds();dprintf(fd,"SET\n");
    }
    else if(!strcmp(op,"set")&&sscanf(buffer,"%*s %c %c %23s %95s",&proto,&target,mode,value)==4)
        set_value(fd,proto,target=='p',value,!strcmp(mode,"text")?text_mime:raw_mime);
    else if(!strcmp(op,"read")&&sscanf(buffer,"%*s %c %c %23s %95s",&proto,&target,mode,value)==4)
        receive_value(fd,proto,target=='p',!strcmp(mode,"saved"),!strcmp(value,"text")?text_mime:raw_mime);
    else if(!strcmp(op,"quit")){dprintf(fd,"BYE\n");return 0;}
    else dprintf(fd,"BAD COMMAND\n");
    return 1;
}
#ifdef MYWM_GUI_SCOPE_FIXTURE
// Keep the independent data-control connection in the exact GUI process.
int gui_fd(void){return display?wl_display_get_fd(display):-1;}
void gui_dispatch(void){if(display&&wl_display_dispatch(display)<0)disconnect();}
void gui_command(const char *text){
    int pair[2];if(socketpair(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC,0,pair))abort();
    if(write(pair[0],text,strlen(text))!=(ssize_t)strlen(text))abort();
    command(pair[1]);close(pair[1]);char out[256]={0};ssize_t n=read(pair[0],out,sizeof out-1);close(pair[0]);
    if(n<=0)abort();printf("GUI %s",out);fflush(stdout);
}
#else
int main(int argc,char**argv){
    signal(SIGPIPE,SIG_IGN);
    // The shell is temporarily a background group while it controls its
    // child. Do not let tcsetpgrp suspend this synthetic command surface.
    signal(SIGTTOU,SIG_IGN);
    is_job=argc==2&&!strcmp(argv[1],"--job");
    is_detached=argc==2&&!strcmp(argv[1],"--detached");
    if(argc==2&&!strcmp(argv[1],"--denied")){
        connect_display();globals(1);int ok=!wm&&!em&&core&&primary;disconnect();return ok?0:17;
    }
    const char *root=getenv("MYWM_SCOPED_TEST_ROOT");if(!root)return 2;
    struct sockaddr_un addr={.sun_family=AF_UNIX};
    if(snprintf(addr.sun_path,sizeof addr.sun_path,"%s/%s-%ld.sock",root,is_detached?"detached":is_job?"job":"pane",(long)getpid())>=(int)sizeof addr.sun_path)return 3;
    int listener=socket(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC,0);
    if(listener<0||bind(listener,(struct sockaddr*)&addr,sizeof addr)||listen(listener,4))return 4;
    // Source events are dispatched even when the test controller is idle.
    for(;;){
        struct pollfd p[2]={{.fd=listener,.events=POLLIN},{.fd=display?wl_display_get_fd(display):-1,.events=POLLIN}};
        if(poll(p,2,-1)<0)continue;
        if(p[1].revents&(POLLIN|POLLHUP|POLLERR)){if(wl_display_dispatch(display)<0)disconnect();}
        if(p[0].revents&POLLIN){
            int fd=accept4(listener,NULL,NULL,SOCK_CLOEXEC);if(fd<0)continue;
            int keep=command(fd);close(fd);if(!keep)break;
        }
    }
    disconnect();close(listener);unlink(addr.sun_path);
    if(job_pid>0){
        // Only our own unreaped synthetic child, never another terminal.
        kill(job_pid,SIGTERM);waitpid(job_pid,NULL,0);
    }
    return 0;
}
#endif

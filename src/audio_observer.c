/* Read-only observer of the same PipeWire default graph used by wpctl.
 * All proxies, hooks and callbacks live on one blocking worker-owned loop.
 * No streams, mixer writes, child process or periodic polling. */
#include <pipewire/pipewire.h>
#include <pipewire/extensions/metadata.h>
#include <pipewire/permission.h>
#include <spa/param/param.h>
#include <spa/param/route.h>
#include <spa/pod/parser.h>
#include <spa/utils/json.h>
#include <errno.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include "audio_observer_state.h"

#define NAME_LIMIT 4096u
#define OBJECT_LIMIT 4096u
/* Scalar ABI, private to audio_watch.rs. READY means both registration
 * barriers have actually completed, not merely that connect returned. */
enum notice { READY, SINK_TOPOLOGY, SOURCE_TOPOLOGY, SINK_CHANGED, SOURCE_CHANGED, SINK_UNAVAILABLE, SOURCE_UNAVAILABLE };
typedef bool (*notify_fn)(void *, unsigned);
enum object_kind { METADATA, NODE, DEVICE };
struct watch;
struct tracked {
    struct tracked *next;
    struct watch *watch;
    enum object_kind kind;
    uint32_t id, device, version, permissions;
    uint64_t serial, generation;
    int32_t profile;
    char *name;
    bool subscribed, params_known, denied;
    struct observer_param_serial param_serial;
    struct pw_proxy *proxy;
    struct spa_hook listener;
};
struct watch {
    struct pw_main_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_registry *registry;
    struct spa_hook core_listener, registry_listener;
    struct spa_source *deadline;
    struct tracked *objects, *metadata;
    unsigned count;
    char *name[2];
    struct observer_ack ack;
    bool failed;
    struct observer_state presented;
    notify_fn notify;
    void *userdata;
};
static void fail(struct watch *w) {
    if (!w->failed) { w->failed = true; pw_main_loop_quit(w->loop); }
}
static void emit(struct watch *w, unsigned event) {
    if (!w->failed && !w->notify(w->userdata, event)) fail(w);
}
static void emit_mask(struct watch *w, unsigned changed, unsigned base) {
    for (unsigned i=0; i<2; ++i) if (changed & (1u << i)) emit(w,base+i);
}
static bool parse_u64(const char *s,uint64_t *out) {
    if (!s || !*s) return false;
    for (const char *c=s; *c; ++c) if (*c<'0'||*c>'9') return false;
    errno=0; char *end=NULL; unsigned long long n=strtoull(s,&end,10);
    if (errno || !end || *end) return false;
    *out=(uint64_t)n; return true;
}
static uint32_t device_id(const char *s) {
    uint64_t n; return parse_u64(s,&n)&&n<SPA_ID_INVALID ? (uint32_t)n : SPA_ID_INVALID;
}
static int32_t profile_id(const char *s) {
    uint64_t n; return parse_u64(s,&n)&&n<=INT32_MAX ? (int32_t)n : -1;
}
static bool replace_name(char **dst,const char *name) {
    char *next=NULL;
    if (name && *name) {
        size_t length=strnlen(name,NAME_LIMIT+1);
        if (length<=NAME_LIMIT) { next=strdup(name); if (!next) return false; }
    }
    free(*dst); *dst=next; return true;
}
static bool acknowledged(const struct tracked *o) { return o&&o->proxy&&!o->denied&&observer_generation_admitted(&o->watch->ack,o->generation); }
static struct tracked *find_id(struct watch *w,uint32_t id,enum object_kind kind) {
    for (struct tracked *o=w->objects; o; o=o->next) if (o->id==id&&o->kind==kind) return o;
    return NULL;
}
static struct endpoint_identity resolve(struct watch *w,unsigned i) {
    struct endpoint_identity result={0};
    if (!acknowledged(w->metadata)||!w->name[i]) return result;
    struct tracked *found=NULL;
    for (struct tracked *o=w->objects; o; o=o->next) {
        if (o->kind!=NODE||!o->name||strcmp(o->name,w->name[i])) continue;
        /* Ambiguous or not-yet-acknowledged identity must not earn a receipt. */
        if (found||!acknowledged(o)) return result;
        found=o;
    }
    if (!found||!found->params_known) return result;
    struct tracked *device=find_id(w,found->device,DEVICE);
    if (found->device!=SPA_ID_INVALID&&(!acknowledged(device)||!device->params_known)) return result;
    /* Do not claim complete observation if neither actual control path is
     * subscribed, or an associated device is invisible/not executable. */
    if(!found->subscribed&&(!device||!device->subscribed)) return result;
    result.id=found->id; result.serial=found->serial; result.profile=found->profile;
    if (acknowledged(device)) { result.device=device->id; result.device_serial=device->serial; }
    return result;
}
static void reconcile(struct watch *w) {
    if (!w->ack.ready||w->failed) return;
    struct endpoint_identity now[2]={resolve(w,0),resolve(w,1)};
    const bool first=!w->presented.ready;
    unsigned mask=observer_reconcile(&w->presented,true,now);
    if(first) emit(w,READY); /* registration ACK, not a claim that either default exists */
    for(unsigned i=0;i<2;++i) if(mask&(1u<<i))
        emit(w,(now[i].serial?SINK_TOPOLOGY:SINK_UNAVAILABLE)+i);
}
static void setup_timeout(void *data,uint64_t expirations) { (void)expirations; fail(data); }
static bool arm_deadline(struct watch *w) {
    if(w->deadline) return true; /* total initial setup budget, not reset per barrier */
    struct pw_loop *loop=pw_main_loop_get_loop(w->loop);
    w->deadline=pw_loop_add_timer(loop,setup_timeout,w);
    struct timespec bound={.tv_sec=5};
    return w->deadline&&pw_loop_update_timer(loop,w->deadline,&bound,NULL,false)>=0;
}
static void clear_deadline(struct watch *w) {
    if(w->deadline) pw_loop_destroy_source(pw_main_loop_get_loop(w->loop),w->deadline);
    w->deadline=NULL;
}
static void request_binding_ack(struct watch *w) {
    if (w->failed||w->ack.awaiting||!w->ack.initial_registry||
        (w->ack.ready&&w->ack.acknowledged==w->ack.generation)) return;
    int seq=pw_core_sync(w->core,PW_ID_CORE,0);
    if (seq<0||!arm_deadline(w)) { fail(w); return; }
    observer_ack_begin(&w->ack,seq);
}
static void core_done(void *data,uint32_t id,int seq) {
    struct watch *w=data;
    if (w->failed||id!=PW_ID_CORE) return;
    enum ack_receipt receipt=observer_ack_done(&w->ack,seq);
    if(receipt==ACK_IGNORED)return;
    if(receipt==ACK_REGISTRY){
        /* Global callbacks queued listener bindings during registry burst.
         * Another sync acknowledges those requests on the same connection. */
        request_binding_ack(w); return;
    }
    if(w->ack.ready) clear_deadline(w);
    reconcile(w); request_binding_ack(w);
}
static void clear_metadata_names(struct watch *w) {
    free(w->name[0]);free(w->name[1]);w->name[0]=w->name[1]=NULL;
}
static void mark_denied(struct tracked *o) {
    struct watch *w=o->watch;
    o->denied=true;o->subscribed=false;
    if(w->metadata==o){w->metadata=NULL;clear_metadata_names(w);}
    /* Keep proxy owned until registry removal/normal teardown. No proxy
     * destruction while dispatching its error and no blind retry. */
    reconcile(w);
}
static void core_error(void *data,uint32_t id,int seq,int res,const char *message) {
    (void)seq; (void)message;
    struct watch *w=data;
    /* Error IDs are local proxy IDs, not registry global IDs. Never suppress
     * a core/client/registry or non-object-local transport/protocol failure. */
    if(id==PW_ID_CORE||id==PW_ID_CLIENT||(w->registry&&id==pw_proxy_get_id((struct pw_proxy*)w->registry))||
        !observer_local_error(res)){fail(w);return;}
    for(struct tracked *o=w->objects;o;o=o->next) if(o->proxy&&pw_proxy_get_id(o->proxy)==id){
        mark_denied(o);return;
    }
    /* A soft error directed at an already-retired non-core proxy cannot
     * invalidate any currently owned endpoint. Native messages are ordered. */
}
static const struct pw_core_events core_events={PW_VERSION_CORE_EVENTS,.done=core_done,.error=core_error};
static int metadata_property(void *data,uint32_t subject,const char *key,const char *type,const char *value) {
    struct tracked *o=data; struct watch *w=o->watch;
    if (w->failed||o->denied||w->metadata!=o||subject!=PW_ID_CORE) return 0;
    if (!key) { clear_metadata_names(w); reconcile(w); return 0; }
    unsigned i;
    if (!strcmp(key,"default.audio.sink")) i=0;
    else if (!strcmp(key,"default.audio.source")) i=1;
    else return 0; /* not configured/preferred defaults or video */
    char name[NAME_LIMIT+1]; const char *wanted=NULL;
    if (value&&type&&!strcmp(type,"Spa:String:JSON")&&strnlen(value,NAME_LIMIT*2+1)<=NAME_LIMIT*2) {
        struct spa_json json, object; const char *token, *field;
        spa_json_init(&json,value,strlen(value));
        if (spa_json_enter_object(&json,&object)>0) {
            int length;
            while ((length=spa_json_next(&object,&field))>0) {
                char key[16];
                const bool is_name=spa_json_parse_stringn(field,length,key,sizeof(key))>0&&!strcmp(key,"name");
                length=spa_json_next(&object,&token);
                if (length<=0) break;
                if (!is_name) continue;
                if (spa_json_is_string(token,length)&&
                    spa_json_parse_stringn(token,length,name,sizeof(name))>0) wanted=name;
                break;
            }
        }
    }
    if (!replace_name(&w->name[i],wanted)) fail(w);
    reconcile(w); return 0;
}
static const struct pw_metadata_events metadata_events={PW_VERSION_METADATA_EVENTS,.property=metadata_property};
static bool sync_param_subscription(struct tracked *o,const struct spa_param_info *params,uint32_t n) {
    struct watch *w=o->watch;
    if(o->denied||!observer_bind_allowed(PW_PERM_IS_R(o->permissions),PW_PERM_IS_X(o->permissions)))return false;
    o->params_known=true;
    uint32_t param=o->kind==NODE?SPA_PARAM_Props:SPA_PARAM_Route;
    bool readable=false,serial=false,serial_conflict=false;
    for(uint32_t i=0;i<n;++i) if(params[i].id==param&&(params[i].flags&SPA_PARAM_INFO_READ)){
        bool bit=(params[i].flags&SPA_PARAM_INFO_SERIAL)!=0;
        if(readable&&serial!=bit) serial_conflict=true;
        serial=bit;readable=true;
    }
    /* Preserve the existing subscription rule: any matching readable
     * entry is sufficient. An ambiguous duplicate serial bit cannot earn
     * an INFO receipt; reset only its serial baseline, never subscription.
     * Both Props and Route use this single traversal and ACK guard. */
    bool dirty=observer_param_serial_update(&o->param_serial,readable&&!serial_conflict,serial,o->subscribed&&acknowledged(o));
    if(readable==o->subscribed) return dirty;
    /* Subscribe only to parameters the peer actually advertised as readable;
     * unconditional subscribe_params can cause server errors on unsupported
     * nodes. The new registration has its own barrier generation. */
    int result=o->kind==NODE?pw_node_subscribe_params((struct pw_node*)o->proxy,&param,readable?1:0)
                           :pw_device_subscribe_params((struct pw_device*)o->proxy,&param,readable?1:0);
    if(result<0){if(observer_local_error(result))mark_denied(o);else fail(w);return false;}
    o->subscribed=readable; o->generation=++w->ack.generation;
    request_binding_ack(w);
    return false;
}
static void node_info(void *data,const struct pw_node_info *info) {
    struct tracked *o=data; struct watch *w=o->watch;
    if (!info||w->failed||o->denied) return;
    if ((info->change_mask&PW_NODE_CHANGE_MASK_PROPS)&&info->props) {
        /* Registry globals need not include card.profile.device. Use the
         * authoritative node proxy properties as wpctl's mixer module does. */
        o->device=device_id(spa_dict_lookup(info->props,PW_KEY_DEVICE_ID));
        o->profile=profile_id(spa_dict_lookup(info->props,"card.profile.device"));
        if (!replace_name(&o->name,spa_dict_lookup(info->props,PW_KEY_NODE_NAME))) fail(w);
    }
    bool dirty=(info->change_mask&PW_NODE_CHANGE_MASK_PARAMS)&&sync_param_subscription(o,info->params,info->n_params);
    reconcile(w);
    /* A Props value can change without changing endpoint identity or
     * producing a subscribed param callback. Use the exact node identity;
     * if both callbacks arrive, Rust merges their pending dirty read. */
    if(dirty&&o->subscribed&&acknowledged(o))
        emit_mask(w,observer_node_dirty(&w->presented,o->id,o->serial),SINK_CHANGED);
}
static void device_info(void *data,const struct pw_device_info *info) {
    struct tracked *o=data; struct watch *w=o->watch;
    if(!info||w->failed||o->denied||!(info->change_mask&PW_DEVICE_CHANGE_MASK_PARAMS))return;
    bool dirty=sync_param_subscription(o,info->params,info->n_params);
    reconcile(w);
    /* An exported asynchronous device may deliver only this actual Route
     * serial event, not param callbacks. Info has no profile index; refresh
     * only selected endpoints on precisely this device. Normal param events
     * keep their finer profile-specific path; Rust coalesces dirty reads. */
    if(dirty&&o->subscribed&&acknowledged(o))
        emit_mask(w,observer_device_dirty(&w->presented,o->id,o->serial,-1),SINK_CHANGED);
}
static void node_param(void *data,int seq,uint32_t id,uint32_t index,uint32_t next,const struct spa_pod *param) {
    (void)seq; (void)index; (void)next; (void)param;
    struct tracked *o=data; struct watch *w=o->watch;
    if (id==SPA_PARAM_Props&&o->subscribed&&acknowledged(o))
        emit_mask(w,observer_node_dirty(&w->presented,o->id,o->serial),SINK_CHANGED);
}
static const struct pw_node_events node_events={PW_VERSION_NODE_EVENTS,.info=node_info,.param=node_param};
static void device_param(void *data,int seq,uint32_t id,uint32_t index,uint32_t next,const struct spa_pod *param) {
    (void)seq; (void)index; (void)next;
    struct tracked *o=data; struct watch *w=o->watch;
    if (id!=SPA_PARAM_Route||!o->subscribed||!acknowledged(o)) return;
    int32_t profile=-1;
    if (param&&spa_pod_parse_object(param,SPA_TYPE_OBJECT_ParamRoute,NULL,
        SPA_PARAM_ROUTE_device,SPA_POD_Int(&profile))<0) profile=-1;
    /* A nulled/unknown Route has no profile to match: refresh only default
       nodes on this exact device, not unrelated endpoints. */
    emit_mask(w,observer_device_dirty(&w->presented,o->id,o->serial,profile),SINK_CHANGED);
}
static const struct pw_device_events device_events={PW_VERSION_DEVICE_EVENTS,.info=device_info,.param=device_param};
static void drop_proxy(struct tracked *o) {
    if(o->proxy){spa_hook_remove(&o->listener);pw_proxy_destroy(o->proxy);o->proxy=NULL;}
    memset(&o->listener,0,sizeof(o->listener));o->subscribed=false;o->params_known=false;o->param_serial=(struct observer_param_serial){0};
}
static void destroy_object(struct tracked *o) {drop_proxy(o);free(o->name);free(o);}
static bool allowed(const struct tracked *o) {
    return !o->denied&&observer_bind_allowed(PW_PERM_IS_R(o->permissions),PW_PERM_IS_X(o->permissions));
}
static void bind_tracked(struct tracked *o) {
    struct watch *w=o->watch;
    if(!allowed(o)||o->proxy||w->failed)return;
    const char *type=o->kind==METADATA?PW_TYPE_INTERFACE_Metadata:o->kind==NODE?PW_TYPE_INTERFACE_Node:PW_TYPE_INTERFACE_Device;
    o->generation=++w->ack.generation;
    errno=0;
    o->proxy=pw_registry_bind(w->registry,o->id,type,o->version,0);
    if(!o->proxy){if(observer_local_error(-errno))mark_denied(o);else fail(w);return;}
    int ret;
    if(o->kind==METADATA)ret=pw_metadata_add_listener((struct pw_metadata*)o->proxy,&o->listener,&metadata_events,o);
    else if(o->kind==NODE)ret=pw_node_add_listener((struct pw_node*)o->proxy,&o->listener,&node_events,o);
    else ret=pw_device_add_listener((struct pw_device*)o->proxy,&o->listener,&device_events,o);
    if(ret<0){if(observer_local_error(ret))mark_denied(o);else fail(w);return;}
    request_binding_ack(w);
}
static void select_metadata(struct watch *w) {
    unsigned count=0;struct tracked *sole=NULL;
    for(struct tracked *o=w->objects;o;o=o->next)if(o->kind==METADATA){++count;sole=o;}
    struct tracked *want=observer_unique_store(count,sole&&allowed(sole))?sole:NULL;
    if(w->metadata==want)return;
    if(w->metadata)drop_proxy(w->metadata);
    w->metadata=NULL;clear_metadata_names(w);reconcile(w);
    /* Keep the registry subscribed throughout overlapping stores. Only an
     * unambiguous surviving store gets a fresh real listener ACK. */
    if(want){w->metadata=want;bind_tracked(want);}
}
static void remove_tracked(struct watch *w,uint32_t id) {
    for(struct tracked **at=&w->objects;*at;at=&(*at)->next){
        struct tracked *o=*at;if(o->id!=id)continue;
        *at=o->next;--w->count;
        if(w->metadata==o){w->metadata=NULL;clear_metadata_names(w);}
        destroy_object(o);return;
    }
}
static void global(void *data,uint32_t id,uint32_t permissions,const char *type,uint32_t version,const struct spa_dict *props) {
    struct watch *w=data;if(w->failed)return;
    if(!PW_PERM_IS_R(permissions)){remove_tracked(w,id);reconcile(w);select_metadata(w);return;}
    if(!props)return;
    enum object_kind kind;uint32_t supported;
    const char *mc=spa_dict_lookup(props,PW_KEY_MEDIA_CLASS);
    const char *meta=spa_dict_lookup(props,PW_KEY_METADATA_NAME);
    if(!strcmp(type,PW_TYPE_INTERFACE_Metadata)&&meta&&!strcmp(meta,"default")){
        kind=METADATA;supported=PW_VERSION_METADATA;
    }else if(!strcmp(type,PW_TYPE_INTERFACE_Node)&&mc&&!strncmp(mc,"Audio/",6)){
        kind=NODE;supported=PW_VERSION_NODE;
    }else if(!strcmp(type,PW_TYPE_INTERFACE_Device)&&mc&&!strcmp(mc,"Audio/Device")){
        kind=DEVICE;supported=PW_VERSION_DEVICE;
    }else return;
    uint64_t serial=0;
    bool identity_known=parse_u64(spa_dict_lookup(props,PW_KEY_OBJECT_SERIAL),&serial)&&serial;
    if(!identity_known)serial=0;
    struct tracked *old=find_id(w,id,kind);
    if(old&&old->serial==serial&&old->permissions==permissions&&!old->denied)return;
    remove_tracked(w,id);reconcile(w);
    if(w->count>=OBJECT_LIMIT){fail(w);return;}
    struct tracked *o=calloc(1,sizeof(*o));if(!o){fail(w);return;}
    o->watch=w;o->kind=kind;o->id=id;o->serial=serial;o->permissions=permissions;o->version=SPA_MIN(version,supported);
    o->denied=!identity_known; /* retain visible name for ambiguity, never use an unfenced identity */
    o->device=SPA_ID_INVALID;o->profile=-1;
    if(kind==NODE){
        /* R-only globals still participate in identity/ambiguity detection,
         * but no proxy binding or params method is attempted. */
        if(!replace_name(&o->name,spa_dict_lookup(props,PW_KEY_NODE_NAME))){destroy_object(o);fail(w);return;}
        o->device=device_id(spa_dict_lookup(props,PW_KEY_DEVICE_ID));
    }
    o->next=w->objects;w->objects=o;++w->count;
    if(kind!=METADATA)bind_tracked(o);
    select_metadata(w);reconcile(w);
}
static void global_remove(void *data,uint32_t id) {
    struct watch *w=data;remove_tracked(w,id);reconcile(w);select_metadata(w);reconcile(w);
}
static const struct pw_registry_events registry_events={PW_VERSION_REGISTRY_EVENTS,.global=global,.global_remove=global_remove};
static void init_pipewire(void) { pw_init(NULL,NULL); }
int mywm_audio_observe(notify_fn notify,void *userdata) {
    static pthread_once_t initialized=PTHREAD_ONCE_INIT;
    pthread_once(&initialized,init_pipewire);
    struct watch w={.notify=notify,.userdata=userdata};
    w.loop=pw_main_loop_new(NULL); if (!w.loop) return -1;
    struct pw_loop *loop=pw_main_loop_get_loop(w.loop);
    w.context=pw_context_new(loop,NULL,0); if (!w.context) goto done;
    /* Match wpctl 0.5.21's manager-then-normal remote selection, not the
       Pulse compatibility graph. No runtime/environment mutation. */
    struct pw_properties *props=pw_properties_new(PW_KEY_REMOTE_NAME,
        "[" PW_DEFAULT_REMOTE "-manager," PW_DEFAULT_REMOTE "]",
        PW_KEY_APP_NAME,"mywm-audio-observer",NULL);
    if(!props) goto done;
    w.core=pw_context_connect(w.context,props,0); if(!w.core) goto done;
    if(pw_core_add_listener(w.core,&w.core_listener,&core_events,&w)<0) goto done;
    w.registry=pw_core_get_registry(w.core,PW_VERSION_REGISTRY,0); if(!w.registry) goto done;
    if(pw_registry_add_listener(w.registry,&w.registry_listener,&registry_events,&w)<0) goto done;
    int seq=pw_core_sync(w.core,PW_ID_CORE,0); if(seq<0||!arm_deadline(&w)) goto done;
    observer_ack_begin(&w.ack,seq);
    (void)pw_main_loop_run(w.loop);
done:
    /* Stop callbacks before stack userdata disappears. All destruction is
       serialized on the same worker thread; no asynchronous GLib tasks. */
    w.failed=true;
    clear_deadline(&w);
    if(w.registry) spa_hook_remove(&w.registry_listener);
    if(w.core) spa_hook_remove(&w.core_listener);
    while(w.objects){struct tracked *o=w.objects;w.objects=o->next;destroy_object(o);}
    free(w.name[0]);free(w.name[1]);
    if(w.registry) pw_proxy_destroy((struct pw_proxy*)w.registry);
    if(w.core) pw_core_disconnect(w.core);
    if(w.context) pw_context_destroy(w.context);
    pw_main_loop_destroy(w.loop);
    return w.ack.ready?0:-1;
}

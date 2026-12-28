/* Exercise the actual Node INFO callback with only admitted synthetic
 * proxy identities. No PipeWire connect/init, server, device or mixer call.
 * The fixture never changes subscription readability, so the callbacks
 * cannot call pw_node_subscribe_params on these identity-only placeholders. */
#include "../src/audio_observer.c"
#include <assert.h>
#include <stdio.h>
struct receipt {
    unsigned count;
    unsigned events[16];
};
static bool record(void *data,unsigned event) {
    struct receipt *r=data;
    assert(r->count<sizeof(r->events)/sizeof(r->events[0]));
    r->events[r->count++]=event;
    return true;
}
static void props(struct tracked *o,bool serial) {
    struct spa_param_info p=SPA_PARAM_INFO(SPA_PARAM_Props,
        SPA_PARAM_INFO_READ|(serial?SPA_PARAM_INFO_SERIAL:0));
    struct pw_node_info info={.change_mask=PW_NODE_CHANGE_MASK_PARAMS,
        .params=&p,.n_params=1};
    node_info(o,&info);
}
static void require_one(struct receipt *r,unsigned expect) {
    if(r->count!=1||r->events[0]!=expect){
        fprintf(stderr,"expected exact Node Props dirty event %u, got %u events\n",expect,r->count);
        exit(17);
    }
    r->count=0;
}
int main(void) {
    struct receipt receipt={0};
    struct watch w={.notify=record,.userdata=&receipt,
        .ack={.generation=1,.acknowledged=1,.initial_registry=true,.ready=true}};
    /* Opaque non-null placeholders only. The fixture uses no proxy API. */
    struct pw_proxy *identity=(struct pw_proxy*)&w;
    struct tracked metadata={.watch=&w,.kind=METADATA,.proxy=identity,
        .generation=1,.serial=90,.permissions=PW_PERM_R|PW_PERM_X};
    struct tracked sink={.watch=&w,.kind=NODE,.proxy=identity,.id=10,.serial=100,
        .device=SPA_ID_INVALID,.profile=-1,.name="fixture-sink",
        .params_known=true,.subscribed=true,.generation=1,.permissions=PW_PERM_R|PW_PERM_X};
    struct tracked source={.watch=&w,.kind=NODE,.proxy=identity,.id=20,.serial=200,
        .device=SPA_ID_INVALID,.profile=-1,.name="fixture-source",
        .params_known=true,.subscribed=true,.generation=1,.permissions=PW_PERM_R|PW_PERM_X};
    struct tracked other={.watch=&w,.kind=NODE,.proxy=identity,.id=30,.serial=300,
        .device=SPA_ID_INVALID,.profile=-1,.name="fixture-other",
        .params_known=true,.subscribed=true,.generation=1,.permissions=PW_PERM_R|PW_PERM_X};
    w.metadata=&metadata;w.name[0]="fixture-sink";w.name[1]="fixture-source";
    w.objects=&sink;sink.next=&source;source.next=&other;other.next=&metadata;
    reconcile(&w);
    assert(receipt.count==3&&receipt.events[0]==READY&&receipt.events[1]==SINK_TOPOLOGY&&receipt.events[2]==SOURCE_TOPOLOGY);
    receipt.count=0;
    props(&sink,false);props(&source,false);props(&other,false);
    assert(receipt.count==0); /* first INFO / admitted duplicate */
    props(&other,true);assert(receipt.count==0);
    props(&sink,true);
    require_one(&receipt,SINK_CHANGED); /* old driver misses this entirely */
    props(&sink,true);assert(receipt.count==0);
    /* A serial bit on a different node parameter is not a Props update. */
    struct spa_param_info params[]={
        SPA_PARAM_INFO(SPA_PARAM_Props,SPA_PARAM_INFO_READ|SPA_PARAM_INFO_SERIAL),
        SPA_PARAM_INFO(SPA_PARAM_Format,SPA_PARAM_INFO_READ|SPA_PARAM_INFO_SERIAL)};
    struct pw_node_info ignored={.change_mask=PW_NODE_CHANGE_MASK_PARAMS,
        .params=params,.n_params=2};
    node_info(&sink,&ignored);assert(receipt.count==0);
    /* Preserve the old subscription admission across duplicate IDs even
     * if the first is unreadable. Conflicting readable serial bits are
     * ambiguous, so they cannot manufacture a dirty receipt. */
    struct spa_param_info duplicates[]={
        SPA_PARAM_INFO(SPA_PARAM_Props,0),
        SPA_PARAM_INFO(SPA_PARAM_Props,SPA_PARAM_INFO_READ|SPA_PARAM_INFO_SERIAL)};
    ignored.params=duplicates;node_info(&sink,&ignored);
    assert(sink.subscribed&&receipt.count==0);
    duplicates[0].flags=SPA_PARAM_INFO_READ;
    node_info(&sink,&ignored);assert(sink.subscribed&&receipt.count==0);
    props(&sink,false);assert(receipt.count==0); /* re-establish baseline */
    props(&sink,true);require_one(&receipt,SINK_CHANGED);
    props(&source,true);require_one(&receipt,SOURCE_CHANGED);
    props(&source,true);assert(receipt.count==0);
    /* Normal param callbacks are still independently valid. Two notices
     * for the same endpoint share the existing Rust queue dirty deadline. */
    node_param(&sink,0,SPA_PARAM_Props,0,0,NULL);
    require_one(&receipt,SINK_CHANGED);
    node_param(&source,0,SPA_PARAM_Props,0,0,NULL);
    require_one(&receipt,SOURCE_CHANGED);
    /* A different object serial at the same numeric ID must not refresh
     * the new owner through a stale callback. */
    struct tracked stale=source;
    source.serial=201;reconcile(&w);require_one(&receipt,SOURCE_TOPOLOGY);
    node_param(&stale,0,SPA_PARAM_Props,0,0,NULL);assert(receipt.count==0);
    /* Device Route INFO traverses the same generic serial/subscription
     * function after this change. Preserve exact associated-device notices. */
    struct tracked device={.watch=&w,.kind=DEVICE,.proxy=identity,.id=40,.serial=400,
        .params_known=true,.subscribed=true,.generation=1,.permissions=PW_PERM_R|PW_PERM_X};
    device.next=&metadata;other.next=&device;
    sink.device=40;source.device=40;reconcile(&w);
    assert(receipt.count==2&&receipt.events[0]==SINK_TOPOLOGY&&receipt.events[1]==SOURCE_TOPOLOGY);
    receipt.count=0;
    struct spa_param_info route=SPA_PARAM_INFO(SPA_PARAM_Route,SPA_PARAM_INFO_READ);
    struct pw_device_info di={.change_mask=PW_DEVICE_CHANGE_MASK_PARAMS,
        .params=&route,.n_params=1};
    device_info(&device,&di);assert(receipt.count==0);
    route.flags|=SPA_PARAM_INFO_SERIAL;device_info(&device,&di);
    assert(receipt.count==2&&receipt.events[0]==SINK_CHANGED&&receipt.events[1]==SOURCE_CHANGED);
    receipt.count=0;device_info(&device,&di);assert(receipt.count==0);
    puts("exact Node Props INFO serial events and default identity routing PASS");
    return 0;
}

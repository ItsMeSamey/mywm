#include "../src/audio_observer_state.h"
#include <assert.h>
int main(void) {
    assert(!observer_bind_allowed(false,false));
    assert(!observer_bind_allowed(true,false)); /* R-only unrelated endpoint: never bind/call */
    assert(!observer_bind_allowed(false,true));
    assert(observer_bind_allowed(true,true));
    assert(observer_local_error(-EACCES)&&observer_local_error(-EPERM)&&observer_local_error(-ESTALE));
    assert(!observer_local_error(-EPIPE)&&!observer_local_error(-ECONNRESET)&&!observer_local_error(-EIO));
    assert(!observer_local_error(-ENOMEM)&&!observer_local_error(-EINVAL));
    assert(!observer_unique_store(0,false)&&!observer_unique_store(2,true));
    assert(!observer_unique_store(1,false)&&observer_unique_store(1,true));
    struct observer_ack ack={0};
    observer_ack_begin(&ack,10); ++ack.generation; /* initial proxy binding */
    assert(observer_ack_done(&ack,9)==ACK_IGNORED);
    assert(observer_ack_done(&ack,10)==ACK_REGISTRY&&!ack.ready);
    observer_ack_begin(&ack,11); ++ack.generation; /* info triggers param subscription */
    assert(observer_ack_done(&ack,11)==ACK_BINDINGS&&!ack.ready&&ack.acknowledged==1);
    observer_ack_begin(&ack,12);
    assert(observer_ack_done(&ack,11)==ACK_IGNORED);
    assert(observer_ack_done(&ack,12)==ACK_READY&&ack.ready&&ack.acknowledged==2);
    ++ack.generation; observer_ack_begin(&ack,13);
    assert(observer_ack_done(&ack,13)==ACK_BINDINGS&&ack.ready&&ack.acknowledged==3);
    struct observer_state s={0};
    struct endpoint_identity now[2]={
        {.id=10,.serial=100,.device=30,.device_serial=300,.profile=1},
        {.id=20,.serial=200,.device=30,.device_serial=300,.profile=2}};
    assert(observer_reconcile(&s,false,now)==0);
    assert(observer_node_dirty(&s,10,100)==0);
    /* Route mutation while listeners are registering: only the final ACK
       publishes the latest identity, not the original selection. */
    now[0].id=11; now[0].serial=101;
    assert(observer_reconcile(&s,false,now)==0);
    assert(observer_reconcile(&s,true,now)==3);
    assert(observer_node_dirty(&s,10,100)==0);
    assert(observer_node_dirty(&s,11,101)==1);
    assert(observer_node_dirty(&s,20,200)==2);
    assert(observer_device_dirty(&s,30,300,1)==1);
    assert(observer_device_dirty(&s,30,300,2)==2);
    assert(observer_device_dirty(&s,30,300,-1)==3);
    assert(observer_device_dirty(&s,30,301,-1)==0);
    struct observer_param_serial route={0};
    assert(!observer_param_serial_update(&route,true,false,false)); /* initial pre-ACK */
    assert(!observer_param_serial_update(&route,true,true,false)); /* registration in flight */
    assert(!observer_param_serial_update(&route,true,true,true)); /* same info after ACK */
    assert(observer_param_serial_update(&route,true,false,true)); /* actual serial flip */
    unsigned info_mask=observer_device_dirty(&s,30,300,-1);
    assert(info_mask==3); /* no profile in info; same exact device only */
    assert(observer_device_dirty(&s,31,300,-1)==0);
    assert(observer_device_dirty(&s,30,301,-1)==0);
    unsigned param_mask=observer_device_dirty(&s,30,300,1);
    assert(param_mask==1&&(info_mask|param_mask)==3); /* duplicate dirty union, not locus expansion */
    assert(!observer_param_serial_update(&route,true,false,true)); /* duplicate info */
    assert(!observer_param_serial_update(&route,false,true,true)); /* lost readability, ACK path */
    assert(!observer_param_serial_update(&route,true,false,true)); /* restored readability */
    assert(observer_param_serial_update(&route,true,true,true)); /* next actual flip */
    route=(struct observer_param_serial){0};
    assert(!observer_param_serial_update(&route,true,true,true)); /* rebound first info */
    /* Same id, new object serial, no stale old volume observation. */
    now[0].serial=102;
    assert(observer_reconcile(&s,true,now)==1);
    assert(observer_node_dirty(&s,11,101)==0);
    assert(observer_node_dirty(&s,11,102)==1);
    assert(observer_reconcile(&s,true,now)==0);
    /* An unrelated R-only/denied object contributes no selected identity and
       cannot invalidate the real default or its exact receipt generation. */
    assert(observer_node_dirty(&s,99,999)==0);
    assert(observer_device_dirty(&s,99,999,-1)==0);
    assert(observer_reconcile(&s,true,now)==0);
    /* Overlapping authoritative stores invalidate both, but do not reset
       the connection's ACK state. The sole survivor has a new binding. */
    struct endpoint_identity unavailable[2]={0};
    assert(!observer_unique_store(2,true));
    assert(observer_reconcile(&s,true,unavailable)==3);
    assert(observer_node_dirty(&s,11,102)==0);
    assert(observer_unique_store(1,true));
    ++ack.generation;observer_ack_begin(&ack,14);
    assert(!observer_generation_admitted(&ack,ack.generation));
    assert(observer_reconcile(&s,true,unavailable)==0);
    assert(observer_ack_done(&ack,13)==ACK_IGNORED);
    assert(observer_ack_done(&ack,14)==ACK_BINDINGS&&observer_generation_admitted(&ack,ack.generation));
    assert(observer_reconcile(&s,true,now)==3);
    now[1]=(struct endpoint_identity){0};
    assert(observer_reconcile(&s,true,now)==2);
    assert(observer_device_dirty(&s,30,300,2)==0);
    s=(struct observer_state){0};
    assert(observer_reconcile(&s,false,now)==0);
    assert(observer_reconcile(&s,true,now)==3);
}

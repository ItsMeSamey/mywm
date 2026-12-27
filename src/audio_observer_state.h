#ifndef MYWM_AUDIO_OBSERVER_STATE_H
#define MYWM_AUDIO_OBSERVER_STATE_H
#include <stdbool.h>
#include <stdint.h>
#include <errno.h>

/* Sequence matches are the actual server acknowledgment, and listener
 * registrations performed during an in-flight barrier belong to the next
 * one. This state is independent of the PipeWire event transport. */
struct observer_ack {
    uint64_t generation, acknowledged, pending_generation;
    int sequence;
    bool initial_registry, awaiting, ready;
};
enum ack_receipt { ACK_IGNORED, ACK_REGISTRY, ACK_BINDINGS, ACK_READY };
static inline void observer_ack_begin(struct observer_ack *a,int seq) {
    a->sequence=seq; a->pending_generation=a->generation; a->awaiting=true;
}
static inline enum ack_receipt observer_ack_done(struct observer_ack *a,int seq) {
    if(!a->awaiting||seq!=a->sequence) return ACK_IGNORED;
    a->awaiting=false;
    if(!a->initial_registry){a->initial_registry=true;return ACK_REGISTRY;}
    a->acknowledged=a->pending_generation;
    if(!a->ready&&a->acknowledged==a->generation){a->ready=true;return ACK_READY;}
    return ACK_BINDINGS;
}
static inline bool observer_generation_admitted(const struct observer_ack *a,uint64_t generation) {
    return generation!=0&&generation<=a->acknowledged;
}
/* Registry visibility does not authorize methods. Do not bind even a
 * readable-only object: keep its identity as a registry stub. */
static inline bool observer_bind_allowed(bool read,bool execute) { return read&&execute; }
static inline bool observer_unique_store(unsigned count,bool allowed) { return count==1&&allowed; }
/* Only these explicitly object-local failures may be scoped to a proxy.
 * In particular EPIPE, ECONNRESET, EIO, ENOMEM and unknown errors must not
 * disappear as a harmless per-endpoint permission issue. */
static inline bool observer_local_error(int res) {
    return res==-EACCES||res==-EPERM||res==-ENOENT||res==-ESTALE||res==-ENOTSUP||res==-ENOSYS;
}
/* Route INFO's serial bit is a real invalidation even for exported SPA
 * devices whose asynchronous enum path does not deliver subscribed params.
 * Only a previously readable, still readable, admitted subscription can
 * use a serial transition; initial info and readability/rebind use ACKs. */
struct observer_route_serial { bool readable, serial; };
static inline bool observer_route_serial_update(struct observer_route_serial *s,
                                               bool readable,bool serial,bool admitted) {
    bool dirty=s->readable&&readable&&admitted&&s->serial!=serial;
    *s=(struct observer_route_serial){readable,serial};
    return dirty;
}
/* Identity exists only when the corresponding native binding has crossed an
 * ACK. Device serial distinguishes a reused associated device ID. */
struct endpoint_identity {
    uint32_t id, device;
    uint64_t serial, device_serial;
    int32_t profile;
};
struct observer_state {
    bool ready;
    struct endpoint_identity endpoint[2];
};
static inline bool endpoint_equal(struct endpoint_identity a, struct endpoint_identity b) {
    return a.id == b.id && a.serial == b.serial && a.device == b.device &&
           a.device_serial == b.device_serial && a.profile == b.profile;
}
/* No callback may publish before the final native registration ACK. The
 * first admission always requests a fresh read, even with no default. */
static inline unsigned observer_reconcile(struct observer_state *s, bool ready,
                                          const struct endpoint_identity now[2]) {
    if (!ready) return 0;
    unsigned changed = 0;
    for (unsigned i=0; i<2; ++i) {
        if (!s->ready || !endpoint_equal(s->endpoint[i], now[i])) changed |= 1u << i;
        s->endpoint[i] = now[i];
    }
    s->ready = true;
    return changed;
}
static inline unsigned observer_node_dirty(const struct observer_state *s, uint32_t id, uint64_t serial) {
    unsigned changed = 0;
    if (!s->ready || !serial) return 0;
    for (unsigned i=0; i<2; ++i)
        if (s->endpoint[i].serial == serial && s->endpoint[i].id == id) changed |= 1u << i;
    return changed;
}
static inline unsigned observer_device_dirty(const struct observer_state *s, uint32_t id, uint64_t serial, int32_t profile) {
    unsigned changed = 0;
    if (!s->ready || !serial) return 0;
    for (unsigned i=0; i<2; ++i)
        if (s->endpoint[i].device_serial == serial && s->endpoint[i].device == id &&
            (profile < 0 || s->endpoint[i].profile < 0 || s->endpoint[i].profile == profile)) changed |= 1u << i;
    return changed;
}
#endif

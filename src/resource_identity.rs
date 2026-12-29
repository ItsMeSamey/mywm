//! Exact backend resource allocation identity, including destruction.
use smithay::reexports::wayland_server::Resource;

/// A generated Resource carries the actual backend object-data Arc. It
/// survives destruction on retained resource clones, unlike client(). Raw
/// IDs alone collide; compare both ID and the exact allocation. This avoids
/// backend locking on render/input hot paths and permits exact retirements.
pub(crate) fn same_object<A: Resource, B: Resource>(a: &A, b: &B) -> bool {
    if a.id()!=b.id() { return false; }
    match (a.object_data(),b.object_data()) {
        (Some(a),Some(b)) => std::sync::Arc::ptr_eq(a,b),
        _ => false,
    }
}

/// Generic retained resource key. Its private constructor requires actual
/// object data; clone/Hash/Eq never substitute raw backend-local identity.
#[derive(Clone, Debug)]
pub(crate) struct ScopedResource<R:Resource>(R);
impl<R:Resource> ScopedResource<R> {
    pub(crate) fn new(resource:R)->Option<Self> { resource.object_data()?; Some(Self(resource)) }
    pub(crate) fn resource(&self)->&R { &self.0 }
}
impl<R:Resource> std::ops::Deref for ScopedResource<R> {
    type Target=R;
    fn deref(&self)->&R { &self.0 }
}
impl<R:Resource> PartialEq for ScopedResource<R> {
    fn eq(&self,other:&Self)->bool { same_object(&self.0,&other.0) }
}
impl<R:Resource> Eq for ScopedResource<R> {}
impl<R:Resource> std::hash::Hash for ScopedResource<R> {
    fn hash<H:std::hash::Hasher>(&self,state:&mut H) {
        self.0.id().hash(state);
        // ResourceData allocation is retained by self. Pointer identity is
        // stable for this object's entire cached lifetime, even after death.
        let data=self.0.object_data().expect("scoped resource holds object data");
        let ptr=std::sync::Arc::as_ptr(data) as *const ();
        ptr.hash(state);
    }
}

pub(crate) fn same_optional<R:Resource>(a:Option<&R>,b:Option<&R>)->bool {
    match (a,b) { (Some(a),Some(b))=>same_object(a,b),(None,None)=>true,_=>false }
}

pub(crate) fn same_toplevel(a:&smithay::wayland::shell::xdg::ToplevelSurface,b:&smithay::wayland::shell::xdg::ToplevelSurface)->bool {
    same_object(a.xdg_toplevel(),b.xdg_toplevel())
}

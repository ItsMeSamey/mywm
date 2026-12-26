"""Run from the patched MyWM root after sh scripts/prepare-smithay.sh.
CPU only. Extract actual production methods, replace Wayland/GL objects with
in-memory owners. No renderer, hardware, package build, or client connection.
"""
from pathlib import Path
import subprocess, tempfile
renderer = Path(".tmp/smithay-0.7.0/src/backend/renderer").resolve()
wayland = (renderer/"utils/wayland.rs").read_text()
gles = (renderer/"gles/mod.rs").read_text()
native = Path("src/native.rs").read_text()
def section(src, start, end):
    i = src.index(start)
    return src[i:src.index(end, i)]
code = r"""
#![allow(dead_code)]
use std::{any::Any,collections::HashMap,sync::{Arc, Mutex},time::Duration};
struct DataMap(Box<dyn Any>);
impl DataMap {
    fn get<T: 'static>(&self) -> Option<&T> { self.0.downcast_ref() }
}
struct SurfaceData { data_map: DataMap }
mod wayland {pub mod compositor {pub(crate) use crate::SurfaceData;}}
type ContextId<T> = (usize, std::marker::PhantomData<T>);
#[derive(Eq,PartialEq,Hash)]
struct GlesTexture;
struct GlesTextureInternal;
type Cache = Arc<Mutex<HashMap<ContextId<GlesTexture>, Arc<GlesTextureInternal>>>>;
mod backend {pub mod renderer {pub mod gles {
use crate::*;
""" + section(gles, "pub(crate) fn drop_detached_shm", "\n\nimpl GlesRenderer") + "}}}\n"
code += section(wayland, "/// Buffer events applied", "impl RendererSurfaceState")
code += """
#[derive(Default)]
struct State { textures: Vec<Arc<GlesTextureInternal>>, renderer_seen: Vec<u32> }
struct Attrs { buffer: Option<()> }
impl State {
    fn reset(&mut self) {self.textures.clear()}
    fn observe(&self, attrs: Attrs, changes: &mut CommitBufferChanges) {
""" + section(wayland, "        if attrs.buffer.is_some() {", "        let new_buffer = matches!") + "    }\n"
code += section(wayland, "    fn detach_buffer", "    fn reset(") + "}\n"
assert "Some(BufferAssignment::Removed) => {\n                self.detach_buffer(states, changes);" in wayland
assert wayland.count("self.detach_buffer(states, changes);") == 2
assert "data.update_buffer(states, &mut changes," in wayland
assert 'if changes.assigned && (hidden || self.screen_off_due() || self.frozen.is_some()) {\n                    self.hidden_import_dirty.insert(owner.clone());\n                }' in Path("src/handlers/compositor.rs").read_text()
code += r"""
#[test]
fn detach_releases_cache_only_and_preserves_inflight_owner() {
    let cache = Cache::default();
    let surface = SurfaceData { data_map: DataMap(Box::new(cache.clone())) };
    for _ in 0..1000 {
        let held = Arc::new(GlesTextureInternal);
        let other = Arc::new(GlesTextureInternal);
        let weak = Arc::downgrade(&other);
        cache.lock().unwrap().insert((0,Default::default()), held.clone());
        cache.lock().unwrap().insert((1,Default::default()), other.clone());
        let mut child = State {textures: vec![held.clone(),other], renderer_seen: vec![1,2]};
        let mut changes = CommitBufferChanges::default();
        child.observe(Attrs{buffer:Some(())}, &mut changes);
        child.detach_buffer(&surface,&mut changes);
        assert!(changes.assigned && changes.retired && changes.detached_shm);
        assert!(weak.upgrade().is_none());
        assert_eq!(Arc::strong_count(&held),1);
        assert!(child.renderer_seen.is_empty());
        child.detach_buffer(&surface,&mut changes);
        assert!(changes.detached_shm);
        let mut clean = CommitBufferChanges::default();
        child.detach_buffer(&surface,&mut clean);
        assert!(!clean.detached_shm);
    }
}
#[test]
fn callback_only_is_quiet_and_child_assignment_survives_other_commits() {
    let mut s = State::default();
    let mut c = CommitBufferChanges::default();
    for _ in 0..10000 {s.observe(Attrs{buffer:None}, &mut c);}
    assert!(!c.assigned && !c.retired);
    s.observe(Attrs{buffer:Some(())}, &mut c);
    assert!(c.assigned && !c.retired);
    s.textures.push(Arc::new(GlesTextureInternal));
    s.observe(Attrs{buffer:None}, &mut c);
    assert!(c.assigned && !c.retired);
    s.observe(Attrs{buffer:Some(())}, &mut c);
    s.detach_buffer(&SurfaceData{data_map:DataMap(Box::new(()))}, &mut c);
    assert!(c.assigned && c.retired && !c.detached_shm);
}
"""
code += section(native,"struct WakePlan", "impl Native{")
code += section(native, "#[test]\nfn held_control_waits", "#[test]\nfn failed_draw_wakes")
for name in ["idle_imports","validation_leases"]:
    code += f'#[path="{renderer}/gles/{name}.rs"] mod {name};\n'
code += "mod display_cleanup {\n" + Path("src/native/display_cleanup.rs").read_text().split("    /// Real private GBM")[0] + "}\n}\n"
with tempfile.TemporaryDirectory(dir=".tmp") as tmp:
    src=Path(tmp)/"fixture.rs"
    src.write_text(code)
    exe=src.with_suffix("")
    subprocess.run(["rustc","--edition=2021","--test","--cfg",'feature="renderer_gl"',src,"-o",exe],check=True)
    subprocess.run([exe],check=True)

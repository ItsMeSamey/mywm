//! Advertise independent backend-local wl_output resources while keeping one
//! real physical output/renderer. Never call a foreign display's Output::enter
//! or leave with a backend-local ID from another domain.
use crate::{MyWm,session_domain::{DomainId,object_id},resource_identity::ScopedResource};
use smithay::{backend::renderer::utils::RendererSurfaceStateUserData,output::Output,
    wayland::compositor::{with_surface_tree_downward,TraversalAction},
    reexports::wayland_server::{backend::{GlobalId,WeakHandle},protocol::wl_surface::WlSurface,DisplayHandle},
    utils::{Logical,Point,Rectangle}};
use std::collections::{BTreeMap,HashMap};

type Surface=ScopedResource<WlSurface>;
struct Mirror {
    master:Output,
    advertised:Output,
    global:GlobalId,
    backend:WeakHandle,
    // Surface tree roots admitted on this mirror, not per-frame buffers.
    mapped:HashMap<Surface,(Rectangle<i32,Logical>,u64)>,
}
#[derive(Default)]
pub(crate) struct DomainOutputs {
    mirrors:BTreeMap<DomainId,Vec<Mirror>>,
    generation:u64,
}
impl DomainOutputs {
    /// Instantiate a protocol-only Output. The master owns the physical
    /// geometry, frame schedule, scanout and textures; mirror owns none.
    pub(crate) fn advertise(&mut self,domain:DomainId,master:&Output,dh:&DisplayHandle)->bool {
        let mirrors=self.mirrors.entry(domain).or_default();
        if mirrors.iter().any(|m|&m.master==master){return false;}
        let output=Output::new(master.name(),master.physical_properties());
        for mode in master.modes(){output.add_mode(mode);}
        if let Some(mode)=master.preferred_mode(){output.set_preferred(mode);}
        output.change_current_state(master.current_mode(),Some(master.current_transform()),Some(master.current_scale()),Some(master.current_location()));
        let global=output.create_global::<MyWm>(dh);
        mirrors.push(Mirror{master:master.clone(),advertised:output,global,backend:dh.backend_handle().downgrade(),mapped:HashMap::new()});true
    }
    /// Only actual configuration differences trigger output events. A
    /// successful reconfigure precedes the next scene's output receipts.
    pub(crate) fn sync_config(&mut self,master:&Output){
        for mirrors in self.mirrors.values_mut(){
            for m in mirrors.iter_mut().filter(|m|&m.master==master){
                let mode=master.current_mode().filter(|mode|Some(*mode)!=m.advertised.current_mode());
                let transform=(master.current_transform()!=m.advertised.current_transform()).then(||master.current_transform());
                let scale=(master.current_scale().fractional_scale()!=m.advertised.current_scale().fractional_scale()).then(||master.current_scale());
                let location=(master.current_location()!=m.advertised.current_location()).then(||master.current_location());
                if mode.is_some()||transform.is_some()||scale.is_some()||location.is_some(){m.advertised.change_current_state(mode,transform,scale,location);}
            }
        }
    }
    /// Route root/subsurface/popup tree clipping to the exact home backend.
    /// A standard subsurface tree cannot contain another client; cross-client
    /// popup roots must be admitted individually by the scene owner.
    pub(crate) fn update_tree(&mut self,master:&Output,root:&WlSurface,overlap:Option<Rectangle<i32,Logical>>,force:bool)->bool{
        let Some(domain)=object_id(root).map(|owner|owner.domain) else{return false;};
        let Some(mirror)=self.mirrors.get_mut(&domain).and_then(|ms|ms.iter_mut().find(|m|&m.master==master)) else{return false;};
        let Some(key)=Surface::new(root.clone()) else{return false;};
        match overlap {
            Some(overlap)=>{
                let changed=mirror.mapped.get(&key).is_none_or(|(prior,_)|*prior!=overlap);
                if force||changed {update_tree(domain,&mirror.advertised,Some(overlap),root);}
                mirror.mapped.insert(key,(overlap,self.generation));force||changed
            }
            None=>{
                if mirror.mapped.remove(&key).is_none(){return false;}
                update_tree(domain,&mirror.advertised,None,root);true
            }
        }
    }
    /// Called only for actual scene/geometry/topology changes, not every
    /// frame. Mirror the same root-relative overlap used by Space and route
    /// popup roots through their own domain, including IME. Retire all roots
    /// no longer on the physical desktop without scanning unrelated clients.
    pub(crate) fn refresh_scene(&mut self,space:&smithay::desktop::Space<smithay::desktop::Window>){
        if self.mirrors.is_empty(){return;}
        self.generation=self.generation.wrapping_add(1);
        let generation=self.generation;
        for master in space.outputs(){
            let Some(rect)=space.output_geometry(master) else{continue;};
            self.sync_config(master);
            for window in space.elements(){
                let Some(top)=window.toplevel().filter(|top|top.alive()) else{continue;};
                let Some(bbox)=space.element_bbox(window) else{continue;};
                let Some(mut overlap)=rect.intersection(bbox) else{continue;};
                overlap.loc-=bbox.loc;
                let root=top.wl_surface();
                self.update_tree(master,root,Some(overlap),true);
                for (popup,location) in smithay::desktop::PopupManager::popups_for_surface(root){
                    let mut overlap=overlap;overlap.loc-=location;
                    self.update_tree(master,popup.wl_surface(),Some(overlap),true);
                }
            }
        }
        for (domain,mirrors) in &mut self.mirrors{
            for mirror in mirrors{
                mirror.mapped.retain(|surface,(_,seen)|{
                    if *seen==generation {return true;}
                    if object_id(surface.resource()).is_some_and(|owner|owner.domain==*domain){
                        update_tree(*domain,&mirror.advertised,None,surface.resource());
                    }
                    false
                });
            }
        }
    }

    /// Resolve an actual backend output resource to its physical master.
    /// Needed for maximize/fullscreen, lock surface and output requests.
    pub(crate) fn advertised(&self,domain:DomainId,master:&Output)->Option<&Output>{
        self.mirrors.get(&domain)?.iter().find(|m|&m.master==master).map(|m|&m.advertised)
    }
    pub(crate) fn master(&self,domain:DomainId,advertised:&Output)->Option<&Output>{
        self.mirrors.get(&domain)?.iter().find(|m|&m.advertised==advertised).map(|m|&m.master)
    }
    /// Retire after client/backend disconnect; remove only the globals from
    /// that backend, never an equal raw GlobalId on another display.
    pub(crate) fn retire(&mut self,domain:DomainId){
        if let Some(mirrors)=self.mirrors.remove(&domain){for mirror in mirrors{if let Some(backend)=mirror.backend.upgrade(){backend.remove_global::<MyWm>(mirror.global);}}}
    }
}

/// Public Smithay tree traversal, with exact domain ownership at every leaf.
/// Match normal view/offset clipping; an unmapped ancestor still traverses
/// descendants so their previous actual output association is retired.
fn update_tree(domain:DomainId,output:&Output,overlap:Option<Rectangle<i32,Logical>>,root:&WlSurface){
    with_surface_tree_downward(root,(Point::from((0,0)),false),
        |_,states,(location,parent_unmapped)|{
            let view=states.data_map.get::<RendererSurfaceStateUserData>().and_then(|data|data.lock().ok()?.view());
            if *parent_unmapped{TraversalAction::DoChildren((*location,true))}
            else if let Some(view)=view {TraversalAction::DoChildren((*location+view.offset,false))}
            else{TraversalAction::DoChildren((*location,true))}
        },
        |surface,states,(location,parent_unmapped)|{
            if object_id(surface).is_none_or(|id|id.domain!=domain){return;}
            if let Some(overlap)=overlap.filter(|_|!*parent_unmapped){
                let view=states.data_map.get::<RendererSurfaceStateUserData>().and_then(|data|data.lock().ok()?.view());
                if let Some(view)=view {
                    if overlap.overlaps(Rectangle::new(*location+view.offset,view.dst)){output.enter(surface);return;}
                }
            }
            output.leave(surface);
        },|_,_,_|true);
}

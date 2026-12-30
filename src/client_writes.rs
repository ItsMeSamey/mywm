//! Application Wayland socket backpressure belongs to the event loop. The
//! Rust backend's bulk flush ignores per-client WouldBlock and monitors only
//! readable sockets. Watch the exact admitted app socket for writes only
//! while its actual per-client flush is blocked; never poll or write buffers
//! ourselves, and never keep a periodic retry timer.
use crate::write_deps::{calloop,wayland_server};
use calloop::{generic::Generic,Interest,LoopHandle,Mode,PostAction,RegistrationToken};
use std::{collections::HashMap,io,os::fd::{AsFd,BorrowedFd},os::unix::net::UnixStream,sync::Arc};
use wayland_server::{backend::{ClientId,Handle},DisplayHandle};

#[derive(Clone,Debug)]
struct WriteFd(Arc<UnixStream>);
impl AsFd for WriteFd {
    fn as_fd(&self)->BorrowedFd<'_>{self.0.as_fd()}
}
struct Armed {generation:u64,token:RegistrationToken}
struct ClientWrite {watch:Option<WriteFd>,armed:Option<Armed>}

/// One instance per real display backend. All admitted client IDs are kept
/// here, including internal providers. The backend inventory is copied into
/// a persistent scratch vector (one backend lock, growth only on admission)
/// so even a future unregistered client is always flushed exactly once. No
/// redundant bulk flush or per-frame temporary allocation. Only app sockets
/// have a readiness owner; a clone of the already accepted FD is retained,
/// not a new connection or buffer.
pub(crate) struct ClientWrites {
    backend:Handle,
    clients:HashMap<ClientId,ClientWrite>,
    active:Vec<ClientId>,
    next_generation:u64,
}
impl ClientWrites {
    pub(crate) fn new(display:&DisplayHandle)->Self{
        Self{backend:display.backend_handle(),clients:HashMap::new(),active:Vec::new(),next_generation:0}
    }
    pub(crate) fn register(&mut self,id:ClientId,watch:Option<UnixStream>){
        assert!(!self.clients.contains_key(&id),"duplicate Wayland write owner");
        self.clients.insert(id,ClientWrite{watch:watch.map(|socket|WriteFd(Arc::new(socket))),armed:None});
        if self.active.capacity()<self.clients.len(){self.active.reserve(self.clients.len().saturating_sub(self.active.len()));}
    }
    fn disarm<D:'static>(entry:&mut ClientWrite,loop_handle:&LoopHandle<'static,D>){
        if let Some(armed)=entry.armed.take(){loop_handle.remove(armed.token);}
    }
    pub(crate) fn disconnect<D:'static>(&mut self,id:&ClientId,loop_handle:&LoopHandle<'static,D>){
        if let Some(mut entry)=self.clients.remove(id){
            Self::disarm(&mut entry,loop_handle);
        }
    }
    pub(crate) fn retire<D:'static>(&mut self,loop_handle:&LoopHandle<'static,D>){
        for (_,mut entry) in self.clients.drain(){Self::disarm(&mut entry,loop_handle);}
        self.active.clear();
    }
    pub(crate) fn flush<D:'static,K:Copy+'static>(&mut self,loop_handle:&LoopHandle<'static,D>,domain:K,
        ready:fn(&mut D,K,&ClientId,u64)->PostAction){
        // with_all_clients holds the backend mutex. Never flush within its
        // closure. Retain the capacity across every publication, and include
        // unknown/internal clients rather than making registration a gate.
        self.active.clear();
        let active=&mut self.active;
        self.backend.with_all_clients(|id|active.push(id));
        for id in &self.active {
            let result=self.backend.flush(Some(id.clone()));
            let Some(entry)=self.clients.get_mut(id) else {
                // No owned app FD is available for this client; preserve its
                // ordinary flush. Never invent or borrow a foreign FD.
                if let Err(error)=result{if error.kind()!=io::ErrorKind::WouldBlock{eprintln!("Wayland unregistered client flush: {error}");}}
                continue;
            };
            match result {
                Ok(())=>Self::disarm(entry,loop_handle),
                Err(error) if error.kind()==io::ErrorKind::WouldBlock=>{
                    if entry.armed.is_some(){continue;}
                    let Some(watch)=entry.watch.as_ref() else {continue;};
                    let Some(generation)=self.next_generation.checked_add(1) else {
                        eprintln!("Wayland write readiness generation exhausted");continue;
                    };
                    self.next_generation=generation;
                    let id=id.clone();
                    // Edge interest is essential: another flush returning
                    // WouldBlock must not turn a congested app into a busy loop.
                    match loop_handle.insert_source(Generic::new(watch.clone(),Interest::WRITE,Mode::Edge),move|_,_,data|{
                        Ok(ready(data,domain,&id,generation))
                    }){
                        Ok(token)=>entry.armed=Some(Armed{generation,token}),
                        Err(error)=>eprintln!("Wayland write readiness registration: {}",error.error),
                    }
                }
                Err(error)=>{
                    Self::disarm(entry,loop_handle);
                    eprintln!("Wayland client flush: {error}");
                }
            }
        }
    }
    /// Only the exact previous armed owner can consume this edge. An ordinary
    /// flush may already have completed it; a late callback must not remove
    /// or flush a later registration, even if the OS has recycled the FD.
    pub(crate) fn ready(&mut self,id:&ClientId,generation:u64)->PostAction{
        let Some(entry)=self.clients.get_mut(id) else{return PostAction::Remove;};
        if !entry.armed.as_ref().is_some_and(|a|a.generation==generation){return PostAction::Remove;}
        match self.backend.flush(Some(id.clone())){
            Ok(())=>{entry.armed=None;PostAction::Remove}
            Err(error) if error.kind()==io::ErrorKind::WouldBlock=>PostAction::Continue,
            Err(error)=>{eprintln!("Wayland client write readiness flush: {error}");entry.armed=None;PostAction::Remove}
        }
    }
}

//! The physical hardware stream and backend-visible focus are different
//! owners. Each independent application domain has exactly one advertised
//! logical seat; a separate unadvertised keyboard will interpret shortcuts.
use crate::{session_domain::DomainId,MyWm};
use smithay::input::{Seat,pointer::CursorImageStatus};
use std::collections::BTreeMap;

pub(crate) struct DomainSeats {
    live:BTreeMap<DomainId,Seat<MyWm>>,
    active:DomainId,
    pointer_active:DomainId,
    pointer_parked:bool,
    cursors:BTreeMap<DomainId,CursorImageStatus>,
    popups:BTreeMap<DomainId,smithay::desktop::PopupGrab<MyWm>>,
}
impl DomainSeats {
    pub(crate) fn initial(seat:Seat<MyWm>)->Self {
        seat.user_data().insert_if_missing_threadsafe(||DomainId::INITIAL);
        Self {live:[(DomainId::INITIAL,seat)].into(),active:DomainId::INITIAL,pointer_active:DomainId::INITIAL,pointer_parked:false,cursors:BTreeMap::new(),popups:BTreeMap::new()}
    }
    pub(crate) fn active_domain(&self)->DomainId {self.active}
    pub(crate) fn domains(&self)->impl Iterator<Item=DomainId> + '_ {self.live.keys().copied()}
    pub(crate) fn save_popup(&mut self,id:DomainId,popup:Option<smithay::desktop::PopupGrab<MyWm>>){if let Some(popup)=popup{self.popups.insert(id,popup);}else{self.popups.remove(&id);}}
    pub(crate) fn take_popup(&mut self,id:DomainId)->Option<smithay::desktop::PopupGrab<MyWm>>{self.popups.remove(&id)}
    pub(crate) fn pointer_domain(&self)->DomainId{self.pointer_active}
    pub(crate) fn set_cursor(&mut self,id:DomainId,image:CursorImageStatus){if self.live.contains_key(&id){self.cursors.insert(id,image);}}
    pub(crate) fn cursor(&self,id:DomainId)->CursorImageStatus{self.cursors.get(&id).cloned().unwrap_or_else(CursorImageStatus::default_named)}
    pub(crate) fn pointer_seat(&self)->&Seat<MyWm>{self.live.get(&self.pointer_active).expect("active pointer seat")}
    pub(crate) fn park_pointer(&mut self){self.pointer_parked=true;}
    pub(crate) fn take_pointer_parked(&mut self)->bool{std::mem::take(&mut self.pointer_parked)}
    pub(crate) fn activate_pointer(&mut self,id:DomainId)->Option<Seat<MyWm>>{let seat=self.live.get(&id)?.clone();self.pointer_active=id;Some(seat)}
    pub(crate) fn seat(&self,id:DomainId)->Option<&Seat<MyWm>>{self.live.get(&id)}
    pub(crate) fn owner(seat:&Seat<MyWm>)->Option<DomainId>{seat.user_data().get::<DomainId>().copied()}
    /// An existing seat cannot be relabelled or moved between backends.
    pub(crate) fn insert(&mut self,id:DomainId,seat:Seat<MyWm>)->bool {
        if self.live.contains_key(&id)||Self::owner(&seat).is_some(){return false;}
        seat.user_data().insert_if_missing_threadsafe(||id);
        self.live.insert(id,seat);true
    }
    /// This does not emit focus or input. Caller owns the real old-focus,
    /// pointer, selection, IME and carried-grab transition before activation.
    pub(crate) fn activate(&mut self,id:DomainId)->Option<Seat<MyWm>>{
        let seat=self.live.get(&id)?.clone();self.active=id;Some(seat)
    }
    /// Domain retirement requires completed backend/client teardown and no
    /// remaining focus/grab/callback; this only removes the app's own handle.
    /// Caller separately removes the advertised seat from central SeatState.
    pub(crate) fn take_inactive(&mut self,id:DomainId)->Option<Seat<MyWm>>{
        if id==self.active||id==self.pointer_active||id==DomainId::INITIAL{return None;}
        self.popups.remove(&id);
        self.cursors.remove(&id);
        self.live.remove(&id)
    }
}


impl MyWm {
    /// One authority for logical pointer routing and its saved cursor. DnD
    /// carries its source hotspot independently while a true target cursor
    /// is selected; returning to an already-entered parked seat need not
    /// fabricate a new wl_pointer.enter.
    pub(crate) fn activate_domain_pointer(&mut self,id:DomainId)->Option<Seat<Self>>{
        let seat=self.domain_seats.activate_pointer(id)?;
        let image=self.domain_seats.cursor(id);
        <Self as smithay::input::SeatHandler>::cursor_image(self,&seat,image);
        Some(seat)
    }
}

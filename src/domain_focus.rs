//! Physical input owner is not the set of protocol-focused seats. A hidden
//! independent app may retain its genuine focus but never receive new input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Bank { Normal, Special }
impl Bank {
    fn index(self) -> usize { match self { Self::Normal => 0, Self::Special => 1 } }
    fn other(self) -> Self { match self { Self::Normal => Self::Special, Self::Special => Self::Normal } }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Owner<D,S> { pub(crate) domain: D, pub(crate) surface: S }

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Transition<D,S> {
    /// Seats that must genuinely relinquish old focus. At most the previous
    /// owner of this bank and a same-connection owner from the other bank.
    pub(crate) leave: [Option<Owner<D,S>>;2],
    /// Physical input recipient only; unchanged retained focus needs no enter.
    pub(crate) active: Option<Owner<D,S>>,
}

pub(crate) struct BankFocus<D,S> {
    active: Bank,
    focused: [Option<Owner<D,S>>;2],
}
impl<D:Copy+Eq,S:Clone+Eq> BankFocus<D,S> {
    pub(crate) fn new(active: Bank) -> Self { Self { active, focused: [None,None] } }
    /// Called on a real selection in the given visible bank, including the
    /// newly mapped workspace after switch. The other independent seat keeps
    /// genuine focus. Selection on the same bank always follows normal focus
    /// rules; one actual domain cannot simultaneously focus two surfaces.
    pub(crate) fn select(&mut self, bank: Bank, target: Option<Owner<D,S>>) -> Transition<D,S> {
        self.active=bank;
        let old=self.focused[bank.index()].take();
        let mut leave=[None,None];
        if old!=target { leave[0]=old; }
        if let Some(new)=target.as_ref() {
            let opposite=&mut self.focused[bank.other().index()];
            if opposite.as_ref().is_some_and(|owner|owner.domain==new.domain) {
                let other=opposite.take();
                // Moving the same genuine surface must not invent a focus
                // loss. A different surface on that actual seat must leave.
                if other.as_ref()!=Some(new) { leave[1]=other; }
            }
        }
        self.focused[bank.index()]=target.clone();
        Transition {leave,active:target}
    }
    pub(crate) fn active_bank(&self)->Bank{self.active}
    pub(crate) fn forget_active(&mut self){self.focused[self.active.index()]=None;}
    pub(crate) fn active_owner(&self) -> Option<&Owner<D,S>> { self.focused[self.active.index()].as_ref() }
    /// A destroyed surface/domain is forgotten without emitting an event to a
    /// dead resource. Revocation of live grabs/held keys is separate policy.
    pub(crate) fn retire_domain(&mut self, domain:D) {
        for entry in &mut self.focused {
            if entry.as_ref().is_some_and(|owner|owner.domain==domain) { *entry=None; }
        }
    }
    /// Lock/VT must revoke all previously live protocol focus owners.
    pub(crate) fn clear(&mut self) -> [Option<Owner<D,S>>;2] {
        std::mem::replace(&mut self.focused,[None,None])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owner(domain:u8,surface:u8) -> Option<Owner<u8,u8>> { Some(Owner {domain,surface}) }
    #[test]
    fn other_independent_bank_retains_focus_without_input() {
        let mut f=BankFocus::new(Bank::Normal);
        assert_eq!(f.select(Bank::Normal,owner(1,7)).leave,[None,None]);
        assert_eq!(f.select(Bank::Special,owner(2,7)).leave,[None,None]);
        assert_eq!(f.active_owner(),owner(2,7).as_ref());
        assert_eq!(f.select(Bank::Normal,owner(1,7)).leave,[None,None]);
        assert_eq!(f.active_owner(),owner(1,7).as_ref());
        assert_eq!(f.clear(),[owner(1,7),owner(2,7)]);
        assert!(f.active_owner().is_none());
    }
    #[test]
    fn same_bank_focus_still_leaves_previous_independent_domain() {
        let mut f=BankFocus::new(Bank::Normal);
        f.select(Bank::Normal,owner(1,7));
        f.select(Bank::Special,owner(2,7));
        assert_eq!(f.select(Bank::Special,owner(3,7)).leave,[owner(2,7),None]);
        assert_eq!(f.select(Bank::Normal,None).leave,[owner(1,7),None]);
        assert!(f.active_owner().is_none());
        assert_eq!(f.clear(),[None,owner(3,7)]);
    }
    #[test]
    fn one_connection_cannot_focus_two_distinct_surfaces() {
        let mut f=BankFocus::new(Bank::Normal);
        f.select(Bank::Normal,owner(1,7));
        assert_eq!(f.select(Bank::Special,owner(1,8)).leave,[None,owner(1,7)]);
        assert_eq!(f.active_owner(),owner(1,8).as_ref());
        assert_eq!(f.clear(),[None,owner(1,8)]);
    }
    #[test]
    fn moving_same_surface_does_not_blur_its_domain_or_leave_stale_bank() {
        let mut f=BankFocus::new(Bank::Normal);
        f.select(Bank::Normal,owner(1,7));
        f.select(Bank::Special,owner(2,7));
        assert_eq!(f.select(Bank::Special,owner(1,7)).leave,[owner(2,7),None]);
        assert_eq!(f.select(Bank::Normal,owner(3,7)).leave,[None,None]);
        assert_eq!(f.clear(),[owner(3,7),owner(1,7)]);
    }
    #[test]
    fn disconnect_active_or_hidden_never_leaves_stale_recipients() {
        let mut f=BankFocus::new(Bank::Normal);
        f.select(Bank::Normal,owner(1,7));
        f.select(Bank::Special,owner(2,7));
        f.retire_domain(1);assert_eq!(f.active_owner(),owner(2,7).as_ref());
        f.retire_domain(2);assert!(f.active_owner().is_none());
        assert_eq!(f.clear(),[None,None]);
    }
}

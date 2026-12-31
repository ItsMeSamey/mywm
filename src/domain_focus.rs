//! Independent client seats can retain genuine focus in hidden workspaces.
//! Only the visible workspace receives new physical input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Owner<D, S> {
    pub(crate) domain: D,
    pub(crate) surface: S,
}

pub(crate) struct WorkspaceFocus<D, S> {
    active: usize,
    // At most one owner per occupied workspace and one per real seat.
    // Storage grows only to the highest occupied slot. No new seats or render buffers.
    focused: Vec<Option<Owner<D, S>>>,
}

impl<D: Copy + Eq, S: Eq> WorkspaceFocus<D, S> {
    pub(crate) fn new() -> Self {
        Self {
            active: 0,
            focused: Vec::new(),
        }
    }
    pub(crate) fn active_workspace(&self) -> usize {
        self.active
    }
    pub(crate) fn forget_active(&mut self) {
        if let Some(slot) = self.focused.get_mut(self.active) {
            *slot = None;
        }
    }

    /// Return the displaced workspace owner and any conflicting owner on
    /// the same connection. Moving the very same surface needs no leave.
    pub(crate) fn select(
        &mut self,
        workspace: usize,
        target: Option<Owner<D, S>>,
    ) -> [Option<Owner<D, S>>; 2] {
        self.active = workspace;
        if self.focused.get(workspace).and_then(Option::as_ref) == target.as_ref() {
            return [None, None];
        }
        if workspace >= self.focused.len() {
            self.focused.resize_with(workspace + 1, || None);
        }
        let old = self.focused[workspace].take();
        let conflict = target.as_ref().and_then(|new| {
            self.focused
                .iter_mut()
                .find(|slot| {
                    slot.as_ref()
                        .is_some_and(|other| other.domain == new.domain)
                })
                .and_then(Option::take)
                .filter(|other| other != new)
        });
        self.focused[workspace] = target;
        [old, conflict]
    }

    pub(crate) fn retire_domain(&mut self, domain: D) {
        if let Some(slot) = self
            .focused
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|owner| owner.domain == domain))
        {
            *slot = None;
        }
    }
    pub(crate) fn clear(&mut self) {
        self.focused.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owner(domain: u8, surface: u8) -> Option<Owner<u8, u8>> {
        Some(Owner { domain, surface })
    }

    #[test]
    fn independent_slots_retain_focus_and_only_visible_selection_displaces() {
        let mut f = WorkspaceFocus::new();
        assert_eq!(f.select(511, None), [None, None]);
        assert_eq!(f.focused.capacity(), 0);
        for slot in [0, 5, 1, 0, 1, 5] {
            assert_eq!(f.select(slot, owner(slot as u8, 7)), [None, None]);
            assert_eq!(f.active_workspace(), slot);
        }
        assert_eq!(f.select(1, owner(3, 7)), [owner(1, 7), None]);
        assert_eq!(f.select(0, None), [owner(0, 7), None]);
        assert_eq!(f.focused[5], owner(5, 7));
        f.retire_domain(3);
        assert!(f.focused[1].is_none());
        f.clear();
        assert!(f.focused.is_empty());
    }

    #[test]
    fn one_connection_only_has_one_focus_even_after_carry_and_disconnect() {
        let mut f = WorkspaceFocus::new();
        f.select(0, owner(1, 7));
        f.select(5, owner(2, 7));
        assert_eq!(f.select(1, owner(1, 8)), [None, owner(1, 7)]);
        assert_eq!(f.select(5, owner(1, 8)), [owner(2, 7), None]);
        assert_eq!(f.select(1, None), [None, None]);
        assert_eq!(f.select(5, owner(1, 8)), [None, None]);
        f.retire_domain(1);
        assert!(f.focused.iter().all(Option::is_none));
        f.select(511, owner(4, 7));
        f.forget_active();
        assert!(f.focused.iter().all(Option::is_none));
    }
}

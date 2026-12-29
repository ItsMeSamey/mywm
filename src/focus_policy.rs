//! Seat policy that can be tested without a Wayland server.

/// The preferred window must still be visible. Space can also contain
/// configured toplevels awaiting their first buffer.
pub(crate) fn replacement<'a, T>(
    preferred: Option<&'a T>,
    stack: impl DoubleEndedIterator<Item = &'a T>,
    mapped: impl Fn(&T) -> bool,
) -> Option<&'a T> {
    preferred.filter(|w| mapped(w)).or_else(|| stack.rev().find(|w| mapped(w)))
}

/// A denied popup was already registered by new_popup. Retire its tree
/// entry before the next commit, even if the client delays destruction.
pub(crate) fn admit_popup<T>(
    locked: bool,
    visible: bool,
    input: impl FnOnce() -> Option<T>,
    dismiss: impl FnOnce(),
) -> Option<T> {
    let handles = if !locked && visible { input() } else { None };
    if handles.is_none() {
        dismiss();
    }
    handles
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutsidePopupPress { Ignore, Handoff, Deferred, Drain }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PopupPressHit { InsideOrAbsent, SameClientOutside, DifferentClient }

/// A real hit outside the exact popup tree may transfer a fresh right
/// press, even on the same root. Dismiss before delivery so the client
/// receives a normal implicit-grab press rather than a popup-dismissal
/// event. A held stream cannot cross clients; same-client held input and
/// events inside menus preserve the existing owner.
pub(crate) fn outside_popup_press(
    owns_popup: bool, held_buttons: bool, hit: PopupPressHit, right: bool,
) -> OutsidePopupPress {
    use PopupPressHit::*;
    if !owns_popup { return OutsidePopupPress::Ignore; }
    match (hit, held_buttons, right) {
        (DifferentClient, true, _) => OutsidePopupPress::Drain,
        (SameClientOutside | DifferentClient, false, true) => OutsidePopupPress::Handoff,
        _ => OutsidePopupPress::Ignore,
    }
}

/// A real first button press owns the implicit click grab. A later right
/// press can supply its own popup serial without changing that grab's
/// identity. Keep an actually delivered secondary press serial through
/// its release while the original ordinary ClickGrab still owns the
/// first held button. A new right press retires that receipt before
/// dispatch; only genuine wire delivery can mint the new serial.
pub(crate) struct ImplicitPopupPress<S, O> {
    grab_serial: S,
    owner: O,
    first_button: u32,
    right_serial: Option<S>,
}
impl<S: Copy + Eq, O: Eq> ImplicitPopupPress<S, O> {
    pub(crate) fn new(grab_serial: S, owner: O, first_button: u32) -> Self {
        Self { grab_serial, owner, first_button, right_serial: None }
    }
    pub(crate) fn owns_click(&self, serial: S, owner: &O, button: u32) -> bool {
        self.grab_serial == serial && &self.owner == owner && self.first_button == button
    }
    /// Called before routing every physical button event, including one
    /// consumed by a modal. False retires the original click authority.
    pub(crate) fn observe_button(&mut self, button: u32, pressed: bool) -> bool {
        if button == self.first_button { return false; }
        if button == 273 && pressed { self.right_serial = None; }
        true
    }
    /// Only called after a second actual right press was delivered through
    /// the same verified ordinary ClickGrab. A first right uses the normal
    /// implicit-grab serial check instead.
    pub(crate) fn delivered_right(&mut self, serial: S) {
        if self.first_button != 273 && serial != self.grab_serial {
            self.right_serial = Some(serial);
        }
    }
    pub(crate) fn has_right(&self, serial: S) -> bool {
        self.right_serial == Some(serial)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_popup_press_handoff_or_drain_requires_exact_owner_and_hit() {
        use PopupPressHit::*;
        for owns in [false, true] {
            for held in [false, true] {
                for hit in [InsideOrAbsent, SameClientOutside, DifferentClient] {
                    for right in [false, true] {
                        let expected = match (owns, held, hit, right) {
                            (true, true, DifferentClient, _) => OutsidePopupPress::Drain,
                            (true, false, SameClientOutside | DifferentClient, true) => OutsidePopupPress::Handoff,
                            _ => OutsidePopupPress::Ignore,
                        };
                        assert_eq!(outside_popup_press(owns, held, hit, right), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn prefer_buffered_owner_then_highest_buffered_peer() {
        let stack = [1, 2, 0]; // zero represents an unbuffered toplevel
        let choose = |i: Option<usize>| {
            replacement(i.map(|j| &stack[j]), stack.iter(), |w| *w != 0).copied()
        };
        assert_eq!(choose(Some(0)), Some(1));
        assert_eq!(choose(Some(2)), Some(2));
        assert_eq!(choose(None), Some(2));
        assert_eq!(replacement(None, [0, 0].iter(), |w| *w != 0), None);
        assert_eq!(replacement(None, [].iter(), |_: &u8| true), None);
    }

    #[test]
    fn second_right_popup_serial_is_exact_while_original_grab_owns_focus() {
        // Numeric owner tokens model distinct protocol surfaces/clients.
        let mut press = ImplicitPopupPress::new(45u32, 1u32, 272);
        assert!(press.owns_click(45, &1, 272));
        assert!(!press.has_right(65));
        assert!(press.observe_button(273, true));
        press.delivered_right(65);
        assert!(press.has_right(65));
        assert!(!press.has_right(45));
        assert!(!press.has_right(66));
        assert!(!press.owns_click(46, &1, 272));
        assert!(!press.owns_click(45, &2, 272));
        assert!(!press.owns_click(45, &1, 274));
        // An additional unrelated held button cannot replace the receipt.
        assert!(press.observe_button(274, true));
        assert!(press.has_right(65));
        // The actual client may submit xdg_popup.grab after receiving the
        // right release; the original left grab still owns this stream.
        assert!(press.observe_button(273, false));
        assert!(press.has_right(65));
        // A newer right press invalidates the old receipt before routing,
        // even if compositor/modal ownership prevents new wire delivery.
        assert!(press.observe_button(273, true));
        assert!(!press.has_right(65));
        press.delivered_right(67);
        assert!(press.has_right(67));
        // Original release (or ambiguous repeated press) retires the whole
        // authority, even if the compositor swallowed the client delivery.
        assert!(!press.observe_button(272, false));
        assert!(!press.observe_button(272, true));
        // A default one-button right popup never uses this exception.
        let mut ordinary = ImplicitPopupPress::new(70u32, 1u32, 273);
        ordinary.delivered_right(70);
        ordinary.delivered_right(71);
        assert!(!ordinary.has_right(70));
        assert!(!ordinary.has_right(71));
        // A different/protected grab cannot manufacture a matching first
        // ordinary click; the caller's typed ClickGrab lookup yields None.
        let no_ordinary_click: Option<ImplicitPopupPress<u32,u32>> = None;
        assert!(!no_ordinary_click.as_ref().is_some_and(|p| p.has_right(65)));
    }

    #[test]
    fn denied_popup_is_retired_once_before_a_delayed_commit() {
        for (locked, visible, input, allowed) in [
            (false, false, true, false), (false, false, false, false),
            (false, true, false, false), (false, true, true, true),
            // While locked even a valid visible parent/input is denied and
            // its registered subtree is retired before a delayed commit.
            (true, true, true, false), (true, true, false, false),
            (true, false, true, false), (true, false, false, false),
        ] {
            let mut tree = vec!["peer", "request"];
            let accepted = admit_popup(locked, visible, || {
                assert!(!locked && visible);
                input.then_some(7)
            }, || assert_eq!(tree.pop(), Some("request")));
            assert_eq!(accepted, allowed.then_some(7));
            assert_eq!(tree.contains(&"request"), allowed);
            assert_eq!(tree.first(), Some(&"peer"));
        }
    }
}

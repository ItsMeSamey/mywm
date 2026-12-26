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

#[cfg(test)]
mod tests {
    use super::*;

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

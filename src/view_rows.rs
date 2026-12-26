//! Which rows of the model of views come and go when a toplevel has other surfaces than before.
//!
//! A buffer on the GPU becomes a texture only while Slint is about to render, so the model can
//! change at a time when a row that is added gets no element in the frame anymore. Elements that
//! are there show what their row says, though. A new view therefore gets a row at its place, and
//! those above it keep theirs: with a row at the end instead and all contents moved up by one, the
//! view on top would be missing in that frame, although it was there before.

use std::collections::HashSet;
use std::hash::Hash;

/// The rows of `these` that `others` does not have, in ascending order, but only as many as
/// `these` has more rows. With what was told and what is to be told it finds the rows to be
/// inserted, and the other way round those to be removed. All other rows are to be set in place,
/// which is how a view that takes the place of another is seen without waiting for an element.
#[allow(clippy::mutable_key_type)] // neither the hash nor `==` of an id read what can change
pub fn rows_only_in<T: Eq + Hash>(these: &[T], others: &[T]) -> Vec<usize> {
    let count = these.len().saturating_sub(others.len());
    if count == 0 {
        return Vec::new();
    }
    let others: HashSet<&T> = others.iter().collect();
    these.iter().enumerate().filter(|(_, id)| !others.contains(id)).map(|(row, _)| row).take(count).collect()
}

/// What of `now` is in the frame that Slint is about to render, if the UI was told `told` before
/// it and is told `now` for it: all but the rows that are inserted.
pub fn shown_in_frame<T: Eq + Hash + Clone>(told: &[T], now: &[T]) -> Vec<T> {
    let inserted = rows_only_in(now, told);
    let shown = now.iter().enumerate().filter(|(row, _)| inserted.binary_search(row).is_err());
    shown.map(|(_, id)| id.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::{rows_only_in, shown_in_frame};

    /// Checks what is inserted and removed when the views change, and what the frame shows if that
    /// is while Slint renders. Every letter is a surface.
    fn check(told: &str, now: &str, inserted: &[usize], removed: &[usize], shown: &str) {
        let [told_ids, now_ids] = [told, now].map(|views| views.chars().collect::<Vec<_>>());
        assert_eq!(rows_only_in(&now_ids, &told_ids), inserted, "inserted from {told} to {now}");
        assert_eq!(rows_only_in(&told_ids, &now_ids), removed, "removed from {told} to {now}");
        assert_eq!(shown_in_frame(&told_ids, &now_ids).iter().collect::<String>(), shown, "from {told} to {now}");
    }

    #[test]
    fn views_that_are_added() {
        check("", "ab", &[0, 1], &[], "");
        check("ab", "xab", &[0], &[], "ab");
        check("ab", "axb", &[1], &[], "ab");
        check("ab", "abx", &[2], &[], "ab");
        check("abc", "axbyc", &[1, 3], &[], "abc");
        check("ab", "axyb", &[1, 2], &[], "ab");
    }

    #[test]
    fn views_that_are_removed() {
        check("abc", "bc", &[], &[0], "bc");
        check("abc", "ac", &[], &[1], "ac");
        check("abc", "ab", &[], &[2], "ab");
        check("abcd", "ac", &[], &[1, 3], "ac");
        check("ab", "", &[], &[0, 1], "");
    }

    /// Nothing that stays is missing then, and what is new is there at once.
    #[test]
    fn views_in_the_place_of_others() {
        check("abc", "axc", &[], &[], "axc");
        check("abc", "acx", &[], &[], "acx");
        // With one more than before, one of the two waits for the next frame.
        check("abc", "axcy", &[1], &[], "acy");
        check("abcd", "xd", &[], &[0, 1], "xd");
    }

    #[test]
    fn views_in_a_new_order() {
        check("abc", "acb", &[], &[], "acb");
        check("abc", "cxba", &[1], &[], "cba");
        check("abcd", "dca", &[], &[1], "dca");
    }
}

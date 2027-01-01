//! Keeps the opaque region of a surface small enough for smithay.
//!
//! smithay 0.7.0 cuts the rectangles of an opaque region into pieces that do not overlap, with
//! every new buffer, and compares each rectangle with all the pieces there are so far. The
//! rectangles a region can have (`MAX_REGION_RECTANGLES` in `crate::limits`) make millions of
//! pieces if they cross each other, which blocked the event loop for seconds per commit.
//!
//! A region of more than a few rectangles is therefore cut apart here, once and not with every
//! commit, and smithay is given the pieces, of which there are never many. The region is only a
//! hint: a part can be left out of it, but what the client has subtracted must not stay in. So
//! rectangles that are added are not all looked at, and those that are subtracted are.
//!
//! Regions for input are left alone.

use smithay::utils::{Logical, Rectangle};
use smithay::wayland::compositor::{RectangleKind, RegionAttributes};

/// Regions of up to this many rectangles are left to smithay, which cannot make much of them.
const FEW_RECTANGLES: usize = 16;

/// How many of the rectangles that are added to a region are looked at, from the first one on.
/// Toolkits send one, or some dozens for a window with rounded corners. This is a limit of its
/// own, as a rectangle that is covered already takes time and leaves no piece.
const MAX_ADDED: usize = 256;

/// How many pieces a region can have.
const MAX_PIECES: usize = 256;

/// A rectangle by its edges.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Piece {
    fn new(rect: &Rectangle<i32, Logical>) -> Self {
        let (left, top) = (rect.loc.x, rect.loc.y);
        Self { left, top, right: left.saturating_add(rect.size.w), bottom: top.saturating_add(rect.size.h) }
    }

    fn rectangle(self) -> Rectangle<i32, Logical> {
        let size = (self.right.saturating_sub(self.left), self.bottom.saturating_sub(self.top));
        Rectangle::new((self.left, self.top).into(), size.into())
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.left < other.right && other.left < self.right && self.top < other.bottom && other.top < self.bottom
    }

    /// What is left of this piece without another one that overlaps it: above, below, and to the
    /// left and the right in between.
    fn without(self, hole: &Self) -> impl Iterator<Item = Self> {
        let (top, bottom) = (self.top.max(hole.top), self.bottom.min(hole.bottom));
        [
            Self { bottom: top, ..self },
            Self { top: bottom, ..self },
            Self { top, bottom, right: hole.left, ..self },
            Self { top, bottom, left: hole.right, ..self },
        ]
        .into_iter()
        .filter(|piece| piece.left < piece.right && piece.top < piece.bottom)
    }
}

/// Takes a rectangle out of pieces that do not overlap. There are up to four times as many
/// afterwards.
fn subtract(pieces: &mut Vec<Piece>, hole: &Piece) {
    let mut index = 0;
    // What is put at the end does not overlap the hole and need not be looked at.
    let mut unseen = pieces.len();
    while index < unseen {
        if !pieces[index].overlaps(hole) {
            index += 1;
            continue;
        }
        let piece = pieces[index];
        // The last one that was not looked at comes here, and the last of all in its place.
        unseen -= 1;
        pieces.swap(index, unseen);
        pieces.swap_remove(unseen);
        pieces.extend(piece.without(hole));
    }
}

/// An opaque region as pieces that do not overlap, at most [`MAX_PIECES`] of them.
#[derive(Default)]
pub struct OpaquePieces {
    /// How many rectangles of the region are in here. A region only ever gets more.
    seen: usize,
    /// How many of those were added and not subtracted.
    added: usize,
    pieces: Vec<Piece>,
}

impl OpaquePieces {
    /// Puts pieces in the place of the rectangles of a region, if there are more than a few.
    pub fn replace(&mut self, region: &mut RegionAttributes) {
        if region.rects.len() <= FEW_RECTANGLES {
            return;
        }
        for (kind, rect) in region.rects.iter().skip(self.seen) {
            match kind {
                RectangleKind::Add => self.add(Piece::new(rect)),
                RectangleKind::Subtract => {
                    subtract(&mut self.pieces, &Piece::new(rect));
                    self.pieces.truncate(MAX_PIECES);
                }
            }
        }
        self.seen = region.rects.len();
        region.rects = self.pieces.iter().map(|piece| (RectangleKind::Add, piece.rectangle())).collect();
    }

    /// Adds what is not covered yet, or nothing if that makes too many pieces.
    fn add(&mut self, piece: Piece) {
        if self.added == MAX_ADDED {
            return;
        }
        self.added += 1;
        let mut new = vec![piece];
        for known in &self.pieces {
            subtract(&mut new, known);
            if self.pieces.len() + new.len() > MAX_PIECES {
                return;
            }
        }
        self.pieces.append(&mut new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Area = (i32, i32, i32, i32);

    fn region(rects: impl IntoIterator<Item = (RectangleKind, Area)>) -> RegionAttributes {
        let rects = rects.into_iter().map(|(kind, (x, y, w, h))| (kind, Rectangle::new((x, y).into(), (w, h).into())));
        RegionAttributes { rects: rects.collect() }
    }

    fn add(area: Area) -> (RectangleKind, Area) {
        (RectangleKind::Add, area)
    }

    fn cut(area: Area) -> (RectangleKind, Area) {
        (RectangleKind::Subtract, area)
    }

    fn replaced(region: &RegionAttributes) -> RegionAttributes {
        let mut region = region.clone();
        OpaquePieces::default().replace(&mut region);
        region
    }

    /// How often each point of a square is in the pieces.
    fn cover(region: &RegionAttributes, size: i32) -> Vec<u32> {
        let mut cover = vec![0; (size * size) as usize];
        for (kind, rect) in &region.rects {
            assert!(matches!(kind, RectangleKind::Add));
            for y in rect.loc.y..(rect.loc.y + rect.size.h).min(size) {
                for x in rect.loc.x..(rect.loc.x + rect.size.w).min(size) {
                    cover[(y * size + x) as usize] += 1;
                }
            }
        }
        cover
    }

    /// Whether each point of a square is in the region of a client.
    fn contained(region: &RegionAttributes, size: i32) -> Vec<bool> {
        let points = (0..size * size).map(|i| (i % size, i / size));
        let last = |point| region.rects.iter().rev().find(|(_, rect)| rect.contains(point));
        points.map(|point| matches!(last(point), Some((RectangleKind::Add, _)))).collect()
    }

    /// Numbers that look random and are the same every time.
    fn numbers() -> impl FnMut(i32) -> i32 {
        let mut state = 1u64;
        move |end| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((state >> 33) % end as u64) as i32
        }
    }

    #[test]
    fn small_regions_are_left_alone() {
        let few =
            region((0..FEW_RECTANGLES as i32).map(|i| if i % 2 == 0 { add((0, i, 9, 9)) } else { cut((i, 0, 1, 9)) }));
        let left = replaced(&few);
        assert_eq!(left.rects.len(), FEW_RECTANGLES);
        assert!(left.rects.iter().zip(&few.rects).all(|(a, b)| a.1 == b.1));
    }

    #[test]
    fn pieces_cover_what_the_rectangles_do_and_only_once() {
        const SIZE: i32 = 24;
        let mut number = numbers();
        for round in 0..300 {
            // Of any size, so few enough that nothing has to be left out.
            let client = region((0..20).map(|_| {
                let (x, y) = (number(SIZE), number(SIZE));
                let area = (x, y, 1 + number(SIZE - x), 1 + number(SIZE - y));
                if number(3) == 0 {
                    cut(area)
                } else {
                    add(area)
                }
            }));
            let cover: Vec<_> = cover(&replaced(&client), SIZE);
            let expected: Vec<_> = contained(&client, SIZE).into_iter().map(u32::from).collect();
            assert_eq!(cover, expected, "round {round}: {:?}", client.rects);
        }
    }

    #[test]
    fn what_is_left_out_is_never_what_was_subtracted() {
        const SIZE: i32 = 100;
        let mut number = numbers();
        for round in 0..30 {
            let client = region((0..1500).map(|i| {
                let (x, y) = (number(SIZE), number(SIZE));
                let area = if number(2) == 0 { (x, 0, 1, SIZE) } else { (0, y, SIZE, 1) };
                match i % 100 {
                    0 => add((0, 0, SIZE, SIZE)),
                    _ if number(8) == 0 => cut(area),
                    _ => add(area),
                }
            }));
            let pieces = replaced(&client);
            assert!(pieces.rects.len() <= MAX_PIECES);
            let cover = cover(&pieces, SIZE);
            let allowed = contained(&client, SIZE);
            assert!(cover.iter().zip(&allowed).all(|(cover, allowed)| *cover <= u32::from(*allowed)), "round {round}");
        }
    }

    /// Nothing is subtracted here, which would cut down what there is too much of.
    #[test]
    fn lines_that_cross_make_no_more_pieces_than_there_can_be() {
        let lines = (0..200).map(|i| add(if i % 2 == 0 { (0, i, 500, 1) } else { (i, 0, 1, 500) }));
        let client = region(lines);
        let pieces = replaced(&client);
        assert!(pieces.rects.len() <= MAX_PIECES, "{} pieces", pieces.rects.len());
        let allowed = contained(&client, 200);
        assert!(cover(&pieces, 200).iter().zip(&allowed).all(|(cover, allowed)| *cover <= u32::from(*allowed)));
    }

    #[test]
    fn subtracting_counts_after_as_many_rectangles_as_there_can_be() {
        let all = || add((0, 0, 100, 100));
        // One rectangle more than is looked at, and one that is subtracted after all of them.
        let client = region((0..4095).map(|_| all()).chain([cut((50, 50, 1, 1))]));
        let expected: Vec<_> = contained(&client, 100).into_iter().map(u32::from).collect();
        assert_eq!(cover(&replaced(&client), 100), expected);
        // Nothing but subtracting, of more lines than there can be pieces.
        let lines = (0..2000).map(|i| cut((2 * i, 0, 1, 5000))).chain((0..2000).map(|i| cut((0, 2 * i, 5000, 1))));
        let pieces = replaced(&region([add((0, 0, 5000, 5000))].into_iter().chain(lines)));
        assert_eq!(pieces.rects.len(), MAX_PIECES);
        assert!(pieces.rects.iter().all(|(_, rect)| {
            let within = |start: i32, length: i32| start >= 4000 || (start % 2 == 1 && length == 1);
            within(rect.loc.x, rect.size.w) && within(rect.loc.y, rect.size.h)
        }));
    }

    #[test]
    fn region_that_grows_is_cut_apart_from_where_it_was() {
        let rows = |count: i32| (0..count).map(|i| add((0, i, 50, 1)));
        let mut pieces = OpaquePieces::default();
        pieces.replace(&mut region(rows(20)));
        let mut grown = region(rows(50).chain([cut((10, 10, 5, 5))]));
        let expected: Vec<_> = contained(&grown, 60).into_iter().map(u32::from).collect();
        pieces.replace(&mut grown);
        assert_eq!(cover(&grown, 60), expected);
        assert_eq!((pieces.seen, pieces.added), (51, 50));
    }

    #[test]
    fn extreme_rectangles_do_not_overflow() {
        let extreme = [i32::MIN, -1, 0, 1, i32::MAX];
        let mut number = numbers();
        // No size is negative: requests with such a rectangle do not get this far.
        let mut area = || {
            (
                extreme[number(5) as usize],
                extreme[number(5) as usize],
                extreme[2 + number(3) as usize],
                extreme[2 + number(3) as usize],
            )
        };
        let areas: Vec<_> = (0..500).map(|i| (i % 3, area())).collect();
        replaced(&region(areas.into_iter().map(|(kind, area)| if kind == 0 { cut(area) } else { add(area) })));
    }
}

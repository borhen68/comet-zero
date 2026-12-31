/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] Which inline `<svg>` elements show which picture.
//!
//! The same icon often is on a page many times, and all of them share one picture. So it can only
//! go when the last of them does. Pictures that nobody shows are kept for a while, because icons
//! tend to change back: a colour under the pointer, for example.

use std::collections::VecDeque;
use std::hash::Hash;

use malloc_size_of_derive::MallocSizeOf;
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

const MOST_UNUSED: usize = 64;
const MOST_UNUSED_BYTES: usize = 8 << 20;
/// These stay whatever their size, because they may still be on the screen.
const JUST_REPLACED: usize = 2;

#[derive(MallocSizeOf)]
pub(crate) struct InlineSvgs<Picture: Eq + Hash> {
    shown: FxHashMap<Uuid, Picture>,
    users: FxHashMap<Picture, usize>,
    /// The oldest is first.
    unused: VecDeque<Picture>,
    /// Elements that have been on the screen.
    drawn: FxHashSet<Uuid>,
}

impl<Picture: Eq + Hash> Default for InlineSvgs<Picture> {
    fn default() -> Self {
        Self {
            shown: Default::default(),
            users: Default::default(),
            unused: Default::default(),
            drawn: Default::default(),
        }
    }
}

impl<Picture: Copy + Eq + Hash> InlineSvgs<Picture> {
    pub(crate) fn show(&mut self, element: Uuid, picture: Picture) {
        if self.shown.get(&element) == Some(&picture) {
            return;
        }
        self.release(&element);
        self.unused.retain(|unused| *unused != picture);
        *self.users.entry(picture).or_default() += 1;
        self.shown.insert(element, picture);
    }

    /// The element has gone, or shows something else.
    pub(crate) fn release(&mut self, element: &Uuid) {
        let Some(picture) = self.shown.remove(element) else {
            return;
        };
        if let Some(users) = self.users.get_mut(&picture) {
            *users -= 1;
            if *users == 0 {
                self.users.remove(&picture);
                self.unused.push_back(picture);
            }
        }
    }

    pub(crate) fn forget(&mut self, element: &Uuid) {
        self.release(element);
        self.drawn.remove(element);
    }

    /// Notes that the element is on the screen. Returns whether it was before.
    pub(crate) fn draw(&mut self, element: Uuid) -> bool {
        !self.drawn.insert(element)
    }

    /// Takes out the pictures that are no longer worth their memory.
    pub(crate) fn take_surplus(&mut self, bytes: impl Fn(&Picture) -> usize) -> Vec<Picture> {
        let mut surplus = Vec::new();
        if self.unused.len() <= JUST_REPLACED {
            return surplus;
        }
        let mut total: usize = self.unused.iter().map(&bytes).sum();
        while self.unused.len() > JUST_REPLACED &&
            (self.unused.len() > MOST_UNUSED || total > MOST_UNUSED_BYTES)
        {
            let picture = self.unused.pop_front().unwrap();
            total -= bytes(&picture);
            surplus.push(picture);
        }
        surplus
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids<const N: usize>() -> [Uuid; N] {
        std::array::from_fn(|n| Uuid::from_u128(n as u128 + 1))
    }

    #[test]
    fn a_picture_stays_while_somebody_shows_it() {
        let mut svgs = InlineSvgs::default();
        let [a, b] = ids();
        svgs.show(a, 1);
        svgs.show(b, 1);
        for other in 10..200 {
            svgs.show(a, other);
        }
        let gone = svgs.take_surplus(|_| 1);
        assert!(!gone.contains(&1));
        assert_eq!(svgs.unused.len(), MOST_UNUSED);
        svgs.forget(&b);
        assert_eq!(svgs.unused.back(), Some(&1));
    }

    #[test]
    fn a_picture_that_comes_back_is_not_surplus() {
        let mut svgs = InlineSvgs::default();
        let [a] = ids();
        svgs.show(a, 1);
        svgs.show(a, 2);
        svgs.show(a, 1);
        assert_eq!(svgs.unused, [2]);
        assert_eq!(svgs.users[&1], 1);
    }

    #[test]
    fn large_pictures_go_sooner_but_not_the_last_ones() {
        let mut svgs = InlineSvgs::default();
        let [a] = ids();
        for picture in 0..6 {
            svgs.show(a, picture);
        }
        assert_eq!(svgs.take_surplus(|_| MOST_UNUSED_BYTES), [0, 1, 2]);
        assert_eq!(svgs.unused, [3, 4]);
    }

    #[test]
    fn knows_what_was_on_the_screen() {
        let mut svgs = InlineSvgs::<u32>::default();
        let [a] = ids();
        assert!(!svgs.draw(a));
        assert!(svgs.draw(a));
        svgs.forget(&a);
        assert!(!svgs.draw(a));
    }
}

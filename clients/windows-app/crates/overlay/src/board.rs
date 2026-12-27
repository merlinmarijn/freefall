//! Every drawing on screen, with the client's limits (`DrawBoard`).

use std::sync::Arc;

use crate::draw::Item;
use crate::geometry::{Rect, Screen, desktop};

pub const MAX_ON_SCREEN: usize = 24;
pub const MAX_KEPT: usize = 8;

/// Oldest first. Shared with the overlay thread, which paints without the lock.
#[derive(Debug, Clone, Default)]
pub struct Board {
    items: Vec<Arc<Item>>,
}

impl Board {
    pub fn items(&self) -> &[Arc<Item>] {
        &self.items
    }

    /// The drawing `item` takes the place of: the same @id, or the answer
    /// before it when neither names a place, since both would lie in the
    /// same corner.
    fn replaces(&self, item: &Item) -> Option<usize> {
        self.items.iter().position(|i| match (&i.spec.id, &item.spec.id) {
            (a, b) if a.is_some() || b.is_some() => a == b,
            _ => i.spec.place.is_none() && item.spec.place.is_none(),
        })
    }

    /// Whether `add` will take it.
    pub fn check(&self, item: &Item) -> Result<(), String> {
        let old = self.replaces(item);
        let kept = self.items.iter().filter(|i| i.kept()).count();
        let had = old.is_some_and(|i| self.items[i].kept());
        if item.kept() && !had && kept >= MAX_KEPT {
            return Err(format!(
                "draw_limit: at most {MAX_KEPT} kept drawings; erase some first"
            ));
        }
        // With at most 8 kept, one of 24 can always go; the check guards that.
        if old.is_none() && self.items.len() >= MAX_ON_SCREEN && kept == self.items.len() {
            return Err(format!("draw_limit: {MAX_ON_SCREEN} drawings on screen; clear first"));
        }
        Ok(())
    }

    /// Add or replace; the oldest one not kept makes room.
    pub fn add(&mut self, item: Item) -> Result<(), String> {
        self.check(&item)?;
        if let Some(i) = self.replaces(&item) {
            self.items[i] = Arc::new(item);
            return Ok(());
        }
        while self.items.len() >= MAX_ON_SCREEN
            && let Some(i) = self.items.iter().position(|i| !i.kept())
        {
            self.items.remove(i);
        }
        self.items.push(Arc::new(item));
        Ok(())
    }

    pub fn erase_id(&mut self, id: &str) {
        self.items.retain(|i| i.spec.id.as_deref() != Some(id));
    }

    /// The eraser: every drawing it touches goes.
    pub fn erase(&mut self, r: &Rect) {
        self.items
            .retain(|i| !i.covers.grow(2.0, 2.0).intersects(r) && !r.contains(i.anchor));
    }

    pub fn clear(&mut self) -> bool {
        let any = !self.items.is_empty();
        self.items.clear();
        any
    }

    pub fn expire(&mut self, t: f64) {
        self.items.retain(|i| !i.gone(t));
    }

    /// The displays changed: a drawing on none of them would hold a place
    /// nobody can see.
    pub fn keep_on(&mut self, screens: &[Screen]) {
        let all = desktop(screens);
        self.items
            .retain(|i| i.covers.intersects(&all) && screens.iter().any(|s| s.bounds.intersects(&i.covers)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::tests::item;
    use crate::geometry::tests::two_screens;

    fn at(line: &str, t: f64) -> Item {
        Item { start: t, ..item(line) }
    }

    #[test]
    fn the_oldest_drawing_not_kept_makes_room() {
        let mut b = Board::default();
        b.add(at("box 1 1 9 9 @k keep", 0.0)).unwrap();
        for n in 0..MAX_ON_SCREEN {
            b.add(at(&format!("line 0 0 9 9 @n{n}"), n as f64)).unwrap();
        }
        assert_eq!(b.items().len(), MAX_ON_SCREEN);
        let ids: Vec<_> = b.items().iter().map(|i| i.spec.id.clone().unwrap()).collect();
        assert_eq!(ids[..2], ["k", "n1"]);
    }

    #[test]
    fn eight_are_kept_and_the_ninth_is_refused() {
        let mut b = Board::default();
        for n in 0..MAX_KEPT {
            b.add(at(&format!("box 1 1 9 9 @k{n} keep"), 0.0)).unwrap();
        }
        assert!(
            b.add(at("box 1 1 9 9 keep", 0.0))
                .unwrap_err()
                .starts_with("draw_limit")
        );
        assert!(b.add(at("answer \"text\"", 0.0)).unwrap_err().starts_with("draw_limit"));
        // One that fades still fits, and a kept one can be drawn again.
        b.add(at("box 1 1 9 9 @f", 0.0)).unwrap();
        b.add(at("circle 50 50 9 @k0 keep", 0.0)).unwrap();
        // Keeping the faded one would be a ninth.
        assert!(b.add(at("box 1 1 9 9 @f keep", 0.0)).is_err());
        assert_eq!(b.items().len(), 9);
        b.erase_id("k3");
        b.add(at("box 1 1 9 9 keep", 0.0)).unwrap();
    }

    #[test]
    fn the_same_id_replaces_and_so_does_the_next_answer() {
        let mut b = Board::default();
        b.add(at("box 1 1 9 9 @a", 0.0)).unwrap();
        b.add(at("line 0 0 9 9", 0.0)).unwrap();
        b.add(at("line 0 0 9 9", 0.0)).unwrap();
        b.add(at("circle 50 50 9 @a", 0.0)).unwrap();
        assert_eq!(b.items().len(), 3);
        assert_eq!(b.items()[0].spec.shape, crate::draw::Shape::Circle);
        b.add(at("answer \"one\"", 0.0)).unwrap();
        b.add(at("answer \"two\"", 0.0)).unwrap();
        b.add(at("answer 500 500 \"three\"", 0.0)).unwrap();
        b.add(at("answer \"four\" @x", 0.0)).unwrap();
        let answers: Vec<_> = b.items()[3..].iter().map(|i| i.spec.text.as_str()).collect();
        assert_eq!(answers, ["two", "three", "four"]);
    }

    #[test]
    fn erase_clear_and_time_remove() {
        let mut b = Board::default();
        b.add(at("box 100 100 50 50", 0.0)).unwrap();
        b.add(at("box 500 500 50 50 keep", 0.0)).unwrap();
        b.erase(&crate::geometry::rect(-3840.0 + 220.0, 20.0, 10.0, 10.0));
        assert_eq!(b.items().len(), 1);
        b.add(at("line 0 0 9 9", 0.0)).unwrap();
        b.expire(7.0);
        assert_eq!(b.items().len(), 2);
        b.expire(7.3);
        assert_eq!(b.items().len(), 1);
        assert!(b.clear());
        assert!(!b.clear());
    }

    #[test]
    fn drawings_on_a_display_that_left_go() {
        let mut b = Board::default();
        b.add(at("box 100 100 50 50 keep", 0.0)).unwrap();
        b.keep_on(&two_screens());
        assert_eq!(b.items().len(), 1);
        b.keep_on(&two_screens()[..1]);
        assert!(b.items().is_empty());
    }
}

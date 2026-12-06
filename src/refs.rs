//! Short numbers for the elements on screen, so an agent can name one it saw in a listing.
//!
//! An element keeps its number for as long as the accessibility session that read it. Numbers are never
//! reused while the server runs, so a number from an earlier session can't come to mean another element; it
//! just matches nothing.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU32, Ordering},
};

use crate::ax::{ElementId, Screen};

static NEXT: AtomicU32 = AtomicU32::new(1);

/// The numbers given out in one accessibility session.
#[derive(Default)]
pub struct Refs(HashMap<ElementId, u32>);

impl Refs {
    /// Numbers the elements on `screen` that an agent sees listed. Those numbered before keep their numbers.
    pub fn number(&mut self, screen: &mut Screen) {
        for element in screen.elements.iter_mut().filter(|e| e.is_interesting()) {
            if let Some(id) = element.id {
                let number =
                    self.0.entry(id).or_insert_with(|| NEXT.fetch_add(1, Ordering::Relaxed));
                element.number = Some(*number);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax::Element;

    fn screen(ids: &[u64]) -> Screen {
        let element = |&id: &u64| Element {
            id: Some(ElementId { pid: 1, id, is_app: false }),
            label: format!("element {id}"),
            visible: true,
            ..Element::default()
        };
        Screen::from_elements(ids.iter().map(element).collect())
    }

    fn numbers(screen: &Screen) -> Vec<u32> {
        screen.elements.iter().filter_map(|e| e.number).collect()
    }

    #[test]
    fn elements_keep_their_numbers_and_new_ones_get_unused_numbers() {
        let mut refs = Refs::default();
        let mut first = screen(&[10, 11]);
        refs.number(&mut first);
        let mut second = screen(&[11, 12]);
        refs.number(&mut second);
        let (first, second) = (numbers(&first), numbers(&second));
        assert_eq!(second[0], first[1], "element 11 keeps its number");
        assert!(!first.contains(&second[1]), "element 12 gets a number no one had");

        let mut later_session = screen(&[10]);
        Refs::default().number(&mut later_session);
        assert!(!first.contains(&numbers(&later_session)[0]), "numbers aren't reused");
    }
}

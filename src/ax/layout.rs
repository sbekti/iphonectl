//! Putting walked elements in reading order, and on screen.

use std::collections::{HashMap, HashSet};

use super::{
    archive::Obj,
    element::{Element, ElementId},
};

/// Deeper than this, a tree is malformed.
const MAX_DEPTH: usize = 50;

pub struct Screen {
    /// Elements in reading order, each with its depth in the tree.
    pub elements: Vec<Element>,
    /// Elements of other processes whose position is unknown: they're relative to something we can't see.
    /// Web pages are the exception, since they report screen positions; see [`Screen::forget_positions`].
    unplaced: Vec<usize>,
    /// False when the walk stopped at its element or time limit.
    pub complete: bool,
}

impl Screen {
    /// The listed elements' kinds, labels and values, without their places or states, to tell whether the
    /// screen shows something else.
    pub fn contents(&self) -> Vec<(&'static str, String, String)> {
        self.elements
            .iter()
            .filter(|e| e.is_interesting())
            .map(|e| (e.kind, e.label.clone(), e.value.clone()))
            .collect()
    }

    /// The listed elements with their places, to tell whether the screen changed between two looks.
    pub fn listed(&self) -> Vec<String> {
        self.elements.iter().filter(|e| e.is_interesting()).map(Element::describe).collect()
    }

    #[cfg(test)]
    pub fn from_elements(elements: Vec<Element>) -> Self {
        Self { elements, unplaced: Vec::new(), complete: true }
    }

    pub fn lay_out(root: ElementId, attributes: &HashMap<ElementId, Obj>, complete: bool) -> Self {
        let (elements, unplaced) = in_reading_order(root, attributes);
        Self { elements, unplaced, complete }
    }

    /// Whether some elements belong to another process and have no known position. They may be a web page,
    /// whose positions are fine, or something like a widget, whose positions are relative to itself.
    pub fn has_unplaced(&self) -> bool {
        !self.unplaced.is_empty()
    }

    /// Forgets the positions of the unplaced elements, except those of `web_pages` processes.
    pub fn forget_positions(&mut self, web_pages: &HashSet<i64>) {
        for &i in &self.unplaced {
            if !web_pages.contains(&self.elements[i].pid) {
                self.elements[i].unplace();
            }
        }
    }
}

/// Lays the walked elements out depth-first from `root`, children in the order the phone gives them. Also
/// returns which elements belong to another process and couldn't be placed on screen.
///
/// Another process's elements report positions relative to the view hosting them. When that view is marked
/// as a remote host, they're moved by its position.
fn in_reading_order(
    root: ElementId,
    attributes: &HashMap<ElementId, Obj>,
) -> (Vec<Element>, Vec<usize>) {
    let mut out = Vec::new();
    let mut unplaced = Vec::new();
    let mut visited = HashSet::new();
    // Each entry carries the position of the nearest remote host above it, if any.
    let mut stack = vec![(root, 0, None)];
    while let Some((id, depth, host)) = stack.pop() {
        // An element can be listed under two parents, and a malformed tree can loop.
        let Some(attrs) = attributes.get(&id) else { continue };
        if depth > MAX_DEPTH || !visited.insert(id) {
            continue;
        }
        let (mut element, children) = Element::from_attributes(attrs, depth);
        element.pid = id.pid;
        element.id = Some(id);
        if id.pid != root.pid {
            match host {
                Some((dx, dy)) => element.shift(dx, dy),
                None => unplaced.push(out.len()),
            }
        }
        let host = match element.frame {
            Some((x, y, _, _)) if element.remote_host => Some((x, y)),
            _ => host,
        };
        out.push(element);
        stack.extend(children.into_iter().rev().map(|c| (c, depth + 1, host)));
    }
    (out, unplaced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax::element::attr;

    fn id(n: u64) -> ElementId {
        ElementId { pid: 1, id: n, is_app: n == 0 }
    }

    fn attrs(label: &str, children: &[u64]) -> Obj {
        let child = |n: &u64| Obj::Object {
            class: "AXPTranslationObject".into(),
            fields: vec![("pid".into(), Obj::Int(1)), ("objectID".into(), Obj::Int((*n).into()))],
        };
        Obj::Dict(vec![
            (Obj::Int(attr::LABEL.into()), Obj::Str(label.into())),
            (Obj::Int(attr::CHILDREN.into()), Obj::Array(children.iter().map(child).collect())),
        ])
    }

    #[test]
    fn lays_out_elements_in_reading_order() {
        // 0 has children 1 and 2; 1 has child 3; 2 lists 1 again, which mustn't appear twice.
        let attributes = HashMap::from([
            (id(0), attrs("app", &[1, 2])),
            (id(1), attrs("one", &[3])),
            (id(2), attrs("two", &[1])),
            (id(3), attrs("three", &[])),
        ]);
        let order: Vec<_> = in_reading_order(id(0), &attributes)
            .0
            .into_iter()
            .map(|e| (e.label, e.depth))
            .collect();
        let expected =
            [("app", 0), ("one", 1), ("three", 2), ("two", 1)].map(|(l, d)| (l.to_owned(), d));
        assert_eq!(order, expected);
    }

    /// An element at `(x, y)`, with children given as (process, ID) pairs.
    fn placed(x: f64, y: f64, remote_host: bool, children: &[(i64, u64)]) -> Obj {
        let child = |&(pid, n): &(i64, u64)| Obj::Object {
            class: "AXPTranslationObject".into(),
            fields: vec![
                ("pid".into(), Obj::Int(pid.into())),
                ("objectID".into(), Obj::Int(n.into())),
            ],
        };
        let traits = if remote_host { 1i128 << 34 } else { 0 };
        Obj::Dict(vec![
            (Obj::Int(attr::FRAME.into()), Obj::Rect(x, y, 10.0, 10.0)),
            (Obj::Int(attr::TRAITS.into()), Obj::Int(traits)),
            (Obj::Int(attr::CHILDREN.into()), Obj::Array(children.iter().map(child).collect())),
        ])
    }

    #[test]
    fn places_other_processes_by_their_host() {
        let el = |pid, id| ElementId { pid, id, is_app: false };
        // App 1 shows a host at (100, 200) holding an element of process 2, and a widget of process 3 with no
        // host.
        let attributes = HashMap::from([
            (el(1, 0), placed(0.0, 0.0, false, &[(1, 1), (3, 3)])),
            (el(1, 1), placed(100.0, 200.0, true, &[(2, 2)])),
            (el(2, 2), placed(5.0, 6.0, false, &[])),
            (el(3, 3), placed(7.0, 8.0, false, &[])),
        ]);
        let (elements, unplaced) = in_reading_order(el(1, 0), &attributes);
        let frames: Vec<_> = elements.iter().map(|e| e.frame.map(|f| (f.0, f.1))).collect();
        assert_eq!(
            frames,
            [Some((0.0, 0.0)), Some((100.0, 200.0)), Some((105.0, 206.0)), Some((7.0, 8.0))]
        );
        assert_eq!(unplaced, [3], "the widget has no host, so its position is unknown");
    }
}

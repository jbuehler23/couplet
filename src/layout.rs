use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};

pub type PaneId = u32;

const MIN_W: u16 = 8;
const MIN_H: u16 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    /// Children sit side by side.
    Row,
    /// Children are stacked.
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub fn axis(self) -> Axis {
        match self {
            Dir::Left | Dir::Right => Axis::Row,
            Dir::Up | Dir::Down => Axis::Column,
        }
    }

    pub fn is_before(self) -> bool {
        matches!(self, Dir::Left | Dir::Up)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Leaf(PaneId),
    Split {
        axis: Axis,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

/// The line between the two children of one split.
#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    pub path: Vec<bool>,
    pub axis: Axis,
    pub area: Rect,
    pub hit: Rect,
}

fn cut(axis: Axis, ratio: f32, area: Rect) -> (Rect, Rect) {
    let (len, min) = match axis {
        Axis::Row => (area.width, MIN_W),
        Axis::Column => (area.height, MIN_H),
    };
    let mut first = (len as f32 * ratio).round() as u16;
    if len >= min * 2 {
        first = first.clamp(min, len - min);
    } else {
        first = len / 2;
    }
    match axis {
        Axis::Row => (
            Rect::new(area.x, area.y, first, area.height),
            Rect::new(area.x + first, area.y, len - first, area.height),
        ),
        Axis::Column => (
            Rect::new(area.x, area.y, area.width, first),
            Rect::new(area.x, area.y + first, area.width, len - first),
        ),
    }
}

impl Node {
    pub fn leaves(&self) -> Vec<PaneId> {
        match self {
            Node::Leaf(id) => vec![*id],
            Node::Split { a, b, .. } => {
                let mut out = a.leaves();
                out.extend(b.leaves());
                out
            }
        }
    }

    pub fn contains(&self, id: PaneId) -> bool {
        match self {
            Node::Leaf(leaf) => *leaf == id,
            Node::Split { a, b, .. } => a.contains(id) || b.contains(id),
        }
    }

    pub fn rects(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        match self {
            Node::Leaf(id) => vec![(*id, area)],
            Node::Split { axis, ratio, a, b } => {
                let (first, second) = cut(*axis, *ratio, area);
                let mut out = a.rects(first);
                out.extend(b.rects(second));
                out
            }
        }
    }

    pub fn dividers(&self, area: Rect) -> Vec<Divider> {
        let mut out = Vec::new();
        self.collect_dividers(area, &mut Vec::new(), &mut out);
        out
    }

    fn collect_dividers(&self, area: Rect, path: &mut Vec<bool>, out: &mut Vec<Divider>) {
        let Node::Split { axis, ratio, a, b } = self else {
            return;
        };
        let (first, second) = cut(*axis, *ratio, area);
        let hit = match axis {
            Axis::Row => Rect::new(second.x.saturating_sub(1), area.y, 1, area.height),
            Axis::Column => Rect::new(area.x, second.y, area.width, 1),
        };
        out.push(Divider {
            path: path.clone(),
            axis: *axis,
            area,
            hit,
        });
        for (side, node, rect) in [(false, a, first), (true, b, second)] {
            path.push(side);
            node.collect_dividers(rect, path, out);
            path.pop();
        }
    }

    pub fn split(&mut self, target: PaneId, new: PaneId, dir: Dir) -> bool {
        match self {
            Node::Leaf(id) if *id == target => {
                let old = Box::new(Node::Leaf(target));
                let new = Box::new(Node::Leaf(new));
                let (a, b) = if dir.is_before() {
                    (new, old)
                } else {
                    (old, new)
                };
                *self = Node::Split {
                    axis: dir.axis(),
                    ratio: 0.5,
                    a,
                    b,
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => a.split(target, new, dir) || b.split(target, new, dir),
        }
    }

    /// Returns the tree without `target`, or `None` when it was the only pane.
    pub fn without(self, target: PaneId) -> Option<Node> {
        match self {
            Node::Leaf(id) => (id != target).then_some(Node::Leaf(id)),
            Node::Split { axis, ratio, a, b } => match (a.without(target), b.without(target)) {
                (Some(a), Some(b)) => Some(Node::Split {
                    axis,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (only, None) | (None, only) => only,
            },
        }
    }

    pub fn swap(&mut self, x: PaneId, y: PaneId) {
        match self {
            Node::Leaf(id) if *id == x => *id = y,
            Node::Leaf(id) if *id == y => *id = x,
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => {
                a.swap(x, y);
                b.swap(x, y);
            }
        }
    }

    pub fn set_ratio(&mut self, path: &[bool], value: f32) {
        if let Node::Split { ratio, a, b, .. } = self {
            match path.split_first() {
                None => *ratio = value.clamp(0.05, 0.95),
                Some((false, rest)) => a.set_ratio(rest, value),
                Some((true, rest)) => b.set_ratio(rest, value),
            }
        }
    }

    /// Changes the share `target` has of the innermost split around it.
    pub fn grow(&mut self, target: PaneId, delta: f32) -> bool {
        let Node::Split { ratio, a, b, .. } = self else {
            return false;
        };
        if a.grow(target, delta) || b.grow(target, delta) {
            return true;
        }
        if a.contains(target) {
            *ratio = (*ratio + delta).clamp(0.1, 0.9);
            true
        } else if b.contains(target) {
            *ratio = (*ratio - delta).clamp(0.1, 0.9);
            true
        } else {
            false
        }
    }
}

pub fn neighbor(rects: &[(PaneId, Rect)], from: PaneId, dir: Dir) -> Option<PaneId> {
    let me = rects.iter().find(|(id, _)| *id == from)?.1;
    let overlap = |a0: u16, a1: u16, b0: u16, b1: u16| a1.min(b1).saturating_sub(a0.max(b0));
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, r)| {
            let (gap, shared) = match dir {
                Dir::Left => (me.x.checked_sub(r.right())?, true),
                Dir::Right => (r.x.checked_sub(me.right())?, true),
                Dir::Up => (me.y.checked_sub(r.bottom())?, false),
                Dir::Down => (r.y.checked_sub(me.bottom())?, false),
            };
            let shared = if shared {
                overlap(me.y, me.bottom(), r.y, r.bottom())
            } else {
                overlap(me.x, me.right(), r.x, r.right())
            };
            (shared > 0).then_some((gap, u16::MAX - shared, *id))
        })
        .min()
        .map(|(_, _, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 100, 40);

    fn three() -> Node {
        let mut n = Node::Leaf(1);
        assert!(n.split(1, 2, Dir::Right));
        assert!(n.split(2, 3, Dir::Down));
        n
    }

    #[test]
    fn panes_cover_the_area_without_overlap() {
        let rects = three().rects(AREA);
        let cells: u32 = rects.iter().map(|(_, r)| r.area()).sum();
        assert_eq!(cells, AREA.area());
        assert_eq!(rects[0].1, Rect::new(0, 0, 50, 40));
        assert_eq!(rects[2].1, Rect::new(50, 20, 50, 20));
    }

    #[test]
    fn split_left_puts_the_new_pane_first() {
        let mut n = Node::Leaf(1);
        n.split(1, 2, Dir::Left);
        assert_eq!(n.leaves(), [2, 1]);
    }

    #[test]
    fn removing_a_pane_gives_its_space_to_its_sibling() {
        let n = three().without(2).unwrap();
        assert_eq!(n.rects(AREA)[1], (3, Rect::new(50, 0, 50, 40)));
        assert_eq!(Node::Leaf(1).without(1), None);
    }

    #[test]
    fn focus_moves_to_the_adjacent_pane() {
        let rects = three().rects(AREA);
        assert_eq!(neighbor(&rects, 1, Dir::Right), Some(2));
        assert_eq!(neighbor(&rects, 2, Dir::Down), Some(3));
        assert_eq!(neighbor(&rects, 3, Dir::Left), Some(1));
        assert_eq!(neighbor(&rects, 1, Dir::Up), None);
    }

    #[test]
    fn growing_changes_the_innermost_split() {
        let mut n = three();
        assert!(n.grow(3, 0.1));
        let rects = n.rects(AREA);
        assert_eq!(rects[2].1.height, 24);
        assert_eq!(rects[0].1.width, 50);
    }

    #[test]
    fn dragging_a_divider_sets_that_split() {
        let mut n = three();
        let d = n.dividers(AREA);
        assert_eq!(d.len(), 2);
        assert_eq!(d[1].path, [true]);
        n.set_ratio(&d[1].path, 0.25);
        assert_eq!(n.rects(AREA)[1].1.height, 10);
    }

    #[test]
    fn tiny_areas_do_not_panic() {
        for w in 0..12 {
            for h in 0..12 {
                three().rects(Rect::new(0, 0, w, h));
                three().dividers(Rect::new(0, 0, w, h));
            }
        }
    }
}

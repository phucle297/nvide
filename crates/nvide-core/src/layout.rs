//! How windows share the screen.

pub type WindowId = usize;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Rect {
    pub row: usize,
    pub column: usize,
    pub rows: usize,
    pub columns: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Left,
    Down,
    Up,
    Right,
}

/// Splits hold at least two children and divide their space equally.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Layout {
    Window(WindowId),
    Split {
        vertical: bool,
        children: Vec<Layout>,
    },
}

impl Layout {
    /// Every window with its rectangle, in reading order. Side-by-side windows leave a one-cell gap.
    pub fn place(&self, area: Rect) -> Vec<(WindowId, Rect)> {
        let (vertical, children) = match self {
            Self::Window(id) => return vec![(*id, area)],
            Self::Split { vertical, children } => (*vertical, children),
        };
        let gap = usize::from(vertical);
        let length = if vertical { area.columns } else { area.rows };
        let usable = length.saturating_sub(gap * (children.len() - 1));
        let mut placed = Vec::new();
        for (index, child) in children.iter().enumerate() {
            let start = usable * index / children.len();
            let size = usable * (index + 1) / children.len() - start;
            let offset = start + gap * index;
            placed.extend(child.place(if vertical {
                Rect {
                    column: area.column + offset,
                    columns: size,
                    ..area
                }
            } else {
                Rect {
                    row: area.row + offset,
                    rows: size,
                    ..area
                }
            }));
        }
        placed
    }

    /// Every window in reading order.
    pub fn windows(&self) -> Vec<WindowId> {
        match self {
            Self::Window(id) => vec![*id],
            Self::Split { children, .. } => children.iter().flat_map(Self::windows).collect(),
        }
    }

    /// Puts `new` after `window`, joining an existing split in the same direction.
    pub fn split(&mut self, window: WindowId, new: WindowId, along: bool) {
        match self {
            Self::Window(id) if *id == window => {
                *self = Self::Split {
                    vertical: along,
                    children: vec![Self::Window(window), Self::Window(new)],
                };
            }
            Self::Window(_) => {}
            Self::Split { vertical, children } => {
                let at = children.iter().position(|c| *c == Self::Window(window));
                match at {
                    Some(at) if *vertical == along => children.insert(at + 1, Self::Window(new)),
                    _ => {
                        for child in children {
                            child.split(window, new, along);
                        }
                    }
                }
            }
        }
    }

    /// Removes a window. Returns `None` when nothing is left.
    pub fn without(self, window: WindowId) -> Option<Self> {
        match self {
            Self::Window(id) => (id != window).then_some(Self::Window(id)),
            Self::Split { vertical, children } => {
                let mut children: Vec<_> = children
                    .into_iter()
                    .filter_map(|child| child.without(window))
                    .collect();
                match children.len() {
                    0 | 1 => children.pop(),
                    _ => Some(Self::Split { vertical, children }),
                }
            }
        }
    }
}

/// The nearest window in a direction from `from`, preferring one level with its top or left edge.
pub fn neighbour(
    placed: &[(WindowId, Rect)],
    from: WindowId,
    direction: Direction,
) -> Option<WindowId> {
    let here = placed.iter().find(|(id, _)| *id == from)?.1;
    let overlaps = |a: usize, a_len: usize, b: usize, b_len: usize| a < b + b_len && b < a + a_len;
    placed
        .iter()
        .filter_map(|&(id, there)| {
            let distance = match direction {
                Direction::Left => here.column.checked_sub(there.column + there.columns),
                Direction::Right => there.column.checked_sub(here.column + here.columns),
                Direction::Up => here.row.checked_sub(there.row + there.rows),
                Direction::Down => there.row.checked_sub(here.row + here.rows),
            }?;
            let (aligned, edge) = match direction {
                Direction::Left | Direction::Right => (
                    overlaps(here.row, here.rows, there.row, there.rows),
                    there.row,
                ),
                Direction::Up | Direction::Down => (
                    overlaps(here.column, here.columns, there.column, there.columns),
                    there.column,
                ),
            };
            (id != from && aligned).then_some((distance, edge, id))
        })
        .min()
        .map(|(_, _, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_fill_the_area_and_find_their_neighbours() {
        let mut layout = Layout::Window(0);
        layout.split(0, 1, true);
        layout.split(1, 2, false);
        layout.split(0, 3, true);
        let area = Rect {
            row: 0,
            column: 5,
            rows: 11,
            columns: 32,
        };
        let placed = layout.place(area);
        let rect = |row, column, rows, columns| Rect {
            row,
            column,
            rows,
            columns,
        };
        assert_eq!(
            placed,
            [
                (0, rect(0, 5, 11, 10)),
                (3, rect(0, 16, 11, 10)),
                (1, rect(0, 27, 5, 10)),
                (2, rect(5, 27, 6, 10)),
            ]
        );
        assert_eq!(neighbour(&placed, 0, Direction::Right), Some(3));
        assert_eq!(neighbour(&placed, 3, Direction::Right), Some(1));
        assert_eq!(neighbour(&placed, 1, Direction::Down), Some(2));
        assert_eq!(neighbour(&placed, 2, Direction::Left), Some(3));
        assert_eq!(neighbour(&placed, 0, Direction::Up), None);

        let layout = layout.without(1).and_then(|layout| layout.without(3));
        assert_eq!(
            layout,
            Some(Layout::Split {
                vertical: true,
                children: vec![Layout::Window(0), Layout::Window(2)],
            })
        );
        let layout = layout.and_then(|layout| layout.without(0));
        assert_eq!(layout, Some(Layout::Window(2)));
        assert_eq!(layout.and_then(|layout| layout.without(2)), None);
        // A tiny area still places every window.
        assert_eq!(placed.len(), 4);
    }
}

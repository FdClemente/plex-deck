//! Explicit focus. In immediate UI there is no retained widget tree to walk,
//! so the focused index is our state — which also makes it testable without a screen.

use input::Action;

/// Grid of N items with `cols` columns. Serves lists (`cols = 1`) and poster
/// grids. Moves by index, never by coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub index: usize,
    pub len: usize,
    pub cols: usize,
}

impl Grid {
    pub fn new(len: usize, cols: usize) -> Self {
        Self {
            index: 0,
            len,
            cols: cols.max(1),
        }
    }

    pub fn list(len: usize) -> Self {
        Self::new(len, 1)
    }

    /// Readjusts when the data arrives or changes, keeping the focus valid.
    pub fn resize(&mut self, len: usize, cols: usize) {
        self.len = len;
        self.cols = cols.max(1);
        if self.index >= len {
            self.index = len.saturating_sub(1);
        }
    }

    /// True if it consumed the action. `false` lets the screen handle it (e.g. Back).
    pub fn handle(&mut self, action: Action) -> bool {
        if self.len == 0 {
            return false;
        }
        let i = self.index;
        let c = self.cols;
        let last = self.len - 1;

        self.index = match action {
            // End of row does not jump to the next row: in a grid that is
            // disorienting. Stops at the edge.
            Action::Left => {
                if i.is_multiple_of(c) {
                    return true;
                }
                i - 1
            }
            Action::Right => {
                if i % c == c - 1 || i == last {
                    return true;
                }
                i + 1
            }
            Action::Up => {
                if i < c {
                    return true;
                }
                i - c
            }
            Action::Down => {
                let next = i + c;
                if next > last {
                    // Incomplete last row: goes to the last item instead of
                    // doing nothing — that is what the user expects.
                    if i / c < last / c {
                        last
                    } else {
                        return true;
                    }
                } else {
                    next
                }
            }
            _ => return false,
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_moves_up_and_down_and_stops_at_edges() {
        let mut g = Grid::list(3);
        assert!(!g.handle(Action::Confirm)); // not navigation
        g.handle(Action::Up);
        assert_eq!(g.index, 0, "does not go past the top");
        g.handle(Action::Down);
        g.handle(Action::Down);
        assert_eq!(g.index, 2);
        g.handle(Action::Down);
        assert_eq!(g.index, 2, "does not go past the end");
    }

    #[test]
    fn grid_rows_and_columns() {
        // 7 items, 3 columns: [0 1 2 / 3 4 5 / 6]
        let mut g = Grid::new(7, 3);
        g.handle(Action::Right);
        g.handle(Action::Right);
        assert_eq!(g.index, 2);
        g.handle(Action::Right);
        assert_eq!(g.index, 2, "stops at the right edge, does not wrap");
        g.handle(Action::Down);
        assert_eq!(g.index, 5);
        g.handle(Action::Up);
        assert_eq!(g.index, 2);
    }

    #[test]
    fn down_from_partial_last_row_lands_on_last_item() {
        let mut g = Grid::new(7, 3);
        g.index = 4; // middle of the second row; below only 6 exists
        g.handle(Action::Down);
        assert_eq!(g.index, 6);
    }

    #[test]
    fn empty_grid_consumes_nothing() {
        let mut g = Grid::new(0, 3);
        assert!(!g.handle(Action::Down));
        assert_eq!(g.index, 0);
    }

    #[test]
    fn resize_keeps_focus_valid() {
        let mut g = Grid::new(10, 3);
        g.index = 9;
        g.resize(4, 2);
        assert_eq!(g.index, 3);
        g.resize(0, 2);
        assert_eq!(g.index, 0);
    }
}

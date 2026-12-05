//! Bounded cell placement shared by native table views and CPU exports.
//! This is a table grid, not a browser/CSS layout engine.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellSpan {
    pub columns: usize,
    /// Zero extends to the end of this row group.
    pub rows: usize,
}
impl Default for CellSpan {
    fn default() -> Self {
        Self {
            columns: 1,
            rows: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub row: usize,
    pub cell: usize,
    pub column: usize,
    pub row_span: usize,
    pub col_span: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableGrid {
    pub rows: usize,
    pub columns: usize,
    pub cells: Vec<GridCell>,
}

pub fn table_grid(rows: &[Vec<CellSpan>], group_ends: &[usize]) -> Result<TableGrid, String> {
    const MAX_ROWS: usize = 4096;
    const MAX_COLS: usize = 256;
    const MAX_SLOTS: usize = 20_000;
    let limit = || "This table exceeds the native grid limits.".to_owned();
    if rows.len() > MAX_ROWS || group_ends.len() != rows.len() {
        return Err(limit());
    }
    let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); rows.len()];
    let mut grid = TableGrid {
        rows: rows.len(),
        columns: 0,
        cells: Vec::new(),
    };
    for (row, cells) in rows.iter().enumerate() {
        let end = group_ends[row];
        if end <= row || end > rows.len() {
            return Err("Invalid native table row group.".into());
        }
        let mut column = 0;
        for (cell, span) in cells.iter().enumerate() {
            if !(1..=1000).contains(&span.columns) || span.rows > 1000 {
                return Err(limit());
            }
            while occupied[row].get(column) == Some(&true) {
                column += 1;
            }
            let right = column.checked_add(span.columns).ok_or_else(limit)?;
            let row_span = if span.rows == 0 {
                end - row
            } else {
                span.rows.min(end - row)
            };
            let columns = grid.columns.max(right);
            if columns > MAX_COLS
                || columns * rows.len() > MAX_SLOTS
                || grid.cells.len() >= MAX_SLOTS
            {
                return Err(limit());
            }
            for slots in &mut occupied[row..row + row_span] {
                slots.resize(slots.len().max(right), false);
                if slots[column..right].iter().any(|used| *used) {
                    return Err("Overlapping cells cannot be laid out as a native table.".into());
                }
                slots[column..right].fill(true);
            }
            grid.columns = columns;
            grid.cells.push(GridCell {
                row,
                cell,
                column,
                row_span,
                col_span: span.columns,
            });
            column = right;
        }
    }
    Ok(grid)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(columns: usize, rows: usize) -> CellSpan {
        CellSpan { columns, rows }
    }

    #[test]
    fn native_table_grid_keeps_merged_headers_rowspans_and_empty_rows() {
        let grid = table_grid(
            &[
                vec![span(1, 2), span(2, 1)],
                vec![span(1, 1), span(1, 1)],
                vec![],
                vec![span(3, 1)],
            ],
            &[2, 2, 4, 4],
        )
        .unwrap();
        assert_eq!((grid.rows, grid.columns), (4, 3));
        assert_eq!(
            grid.cells
                .iter()
                .map(|c| (c.row, c.column, c.row_span, c.col_span))
                .collect::<Vec<_>>(),
            [
                (0, 0, 2, 1),
                (0, 1, 1, 2),
                (1, 1, 1, 1),
                (1, 2, 1, 1),
                (3, 0, 1, 3)
            ]
        );
    }

    #[test]
    fn native_table_grid_respects_row_groups_and_zero_to_end() {
        let grid = table_grid(
            &[
                vec![span(1, 0)],
                vec![span(1, 1)],
                vec![span(1, 999)],
                vec![span(1, 1)],
            ],
            &[2, 2, 4, 4],
        )
        .unwrap();
        assert_eq!(
            grid.cells
                .iter()
                .map(|c| (c.row, c.column, c.row_span))
                .collect::<Vec<_>>(),
            [(0, 0, 2), (1, 1, 1), (2, 0, 2), (3, 1, 1)]
        );
    }

    #[test]
    fn native_table_grid_refuses_overlap_and_bounded_expansion() {
        assert!(
            table_grid(&[vec![span(1, 1), span(1, 2)], vec![span(2, 1)]], &[2, 2])
                .unwrap_err()
                .contains("Overlapping")
        );
        assert!(table_grid(&[vec![span(257, 1)]], &[1]).is_err());
        assert!(table_grid(&vec![vec![span(200, 1)]; 101], &vec![101; 101]).is_err());
        assert!(table_grid(&vec![vec![]; 4097], &vec![4097; 4097]).is_err());
        assert!(table_grid(&[vec![span(0, 1)]], &[1]).is_err());
        assert!(table_grid(&[vec![]], &[0]).is_err());
    }
}

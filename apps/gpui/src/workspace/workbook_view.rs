//! Read-only sheet navigation and cell inspection; no spreadsheet engine.
use super::surfaces;
use crate::i18n::{fill, tr};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
};
use std::{ops::Range, rc::Rc, sync::Arc};
use wisp_dto::workbook_preview::{Cell, Region, Sheet, Workbook};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GridKind {
    Workbook,
    Table,
}

#[derive(Clone, Default)]
struct Selection {
    sheet: usize,
    cell: Option<(u32, u32)>,
    anchor: Option<(u32, u32)>,
}

/// Retain rectangles, never a dense row/column ownership map. Even a merge
/// covering the entire preview costs one entry. Rebuilt only on sheet changes.
#[derive(Clone, Default)]
struct MergeLayout {
    rows: u32,
    columns: u32,
    regions: Vec<Region>,
    adjusted: bool,
}

impl MergeLayout {
    fn new(sheet: Option<&Sheet>) -> Self {
        let Some(sheet) = sheet else {
            return Self::default();
        };
        let mut layout = Self {
            rows: sheet.rows,
            columns: sheet.columns,
            ..Self::default()
        };
        for original in &sheet.merges {
            if original.first_row > original.last_row
                || original.first_column > original.last_column
                || original.first_row >= sheet.rows
                || original.first_column >= sheet.columns
            {
                layout.adjusted = true;
                continue;
            }
            let region = Region {
                last_row: original.last_row.min(sheet.rows - 1),
                last_column: original.last_column.min(sheet.columns - 1),
                ..*original
            };
            layout.adjusted |= region != *original;
            if layout.regions.iter().any(|previous| {
                previous.first_row <= region.last_row
                    && region.first_row <= previous.last_row
                    && previous.first_column <= region.last_column
                    && region.first_column <= previous.last_column
            }) {
                // Malformed overlapping ranges must have one consistent owner
                // for painting, selection, copy and links. First range wins.
                layout.adjusted = true;
                continue;
            }
            layout.regions.push(region);
        }
        layout
    }

    fn region(&self, row: u32, column: u32) -> Option<Region> {
        self.regions
            .iter()
            .find(|region| region.contains(row, column))
            .copied()
    }

    fn row(&self, row: u32) -> Vec<Region> {
        if row >= self.rows {
            return Vec::new();
        }
        let mut merges = self
            .regions
            .iter()
            .copied()
            .filter(|region| region.first_row <= row && row <= region.last_row)
            .collect::<Vec<_>>();
        merges.sort_unstable_by_key(|region| region.first_column);
        let mut merges = merges.into_iter().peekable();
        let mut column = 0;
        let mut spans = Vec::new();
        while column < self.columns {
            let region = if merges
                .peek()
                .is_some_and(|merge| merge.first_column == column)
            {
                merges.next().unwrap()
            } else {
                Region {
                    first_row: row,
                    last_row: row,
                    first_column: column,
                    last_column: column,
                }
            };
            column = region.last_column + 1;
            spans.push(region);
        }
        spans
    }
}

impl Selection {
    fn sheet<'a>(&self, book: &'a Workbook) -> Option<&'a Sheet> {
        book.sheets.get(self.sheet)
    }
    fn choose_sheet(&mut self, book: &Workbook, index: usize) -> bool {
        if index >= book.sheets.len() || index == self.sheet {
            return false;
        }
        self.sheet = index;
        self.cell = None;
        self.anchor = None;
        true
    }
    fn choose_cell(&mut self, book: &Workbook, row: u32, column: u32) {
        if self
            .sheet(book)
            .is_some_and(|sheet| row < sheet.rows && column < sheet.columns)
        {
            self.cell = Some((row, column));
            self.anchor = self.cell;
        }
    }
    fn extend(&mut self, book: &Workbook, row: u32, column: u32) {
        let anchor = self.anchor;
        self.choose_cell(book, row, column);
        if anchor.is_some() {
            self.anchor = anchor;
        }
    }
    fn region(&self, book: &Workbook, layout: &MergeLayout) -> Option<Region> {
        self.sheet(book)?;
        let (row, column) = self.cell?;
        let (ar, ac) = self.anchor.unwrap_or((row, column));
        let mut range = Region {
            first_row: row.min(ar),
            last_row: row.max(ar),
            first_column: column.min(ac),
            last_column: column.max(ac),
        };
        // Include whole merged cells, including merges reached by expanding a boundary.
        loop {
            let before = range;
            for merge in &layout.regions {
                if intersects(range, *merge) {
                    range.first_row = range.first_row.min(merge.first_row);
                    range.last_row = range.last_row.max(merge.last_row);
                    range.first_column = range.first_column.min(merge.first_column);
                    range.last_column = range.last_column.max(merge.last_column);
                }
            }
            if before == range {
                return Some(range);
            }
        }
    }
    fn detail<'a>(
        &self,
        book: &'a Workbook,
        layout: &MergeLayout,
    ) -> Option<(String, Option<&'a Cell>, Option<Region>, Option<&'a str>)> {
        let sheet = self.sheet(book)?;
        let (row, column) = self.cell?;
        let merge = layout.region(row, column);
        let (anchor_row, anchor_column) = merge
            .map(|region| (region.first_row, region.first_column))
            .unwrap_or((row, column));
        let link = sheet
            .links
            .iter()
            .find(|link| link.region.contains(anchor_row, anchor_column))
            .map(|link| link.target.as_str());
        Some((
            address(row, column),
            sheet.cell(anchor_row, anchor_column),
            merge,
            link,
        ))
    }
}

fn intersects(a: Region, b: Region) -> bool {
    a.first_row <= b.last_row
        && b.first_row <= a.last_row
        && a.first_column <= b.last_column
        && b.first_column <= a.last_column
}
fn range_name(range: Region) -> String {
    let first = address(range.first_row, range.first_column);
    if range.first_row == range.last_row && range.first_column == range.last_column {
        first
    } else {
        format!("{first}:{}", address(range.last_row, range.last_column))
    }
}

// Larger than the host's entire 4 MiB text budget plus its maximum sparse grid
// delimiters/escaping. The extra cap also bounds malformed imported DTOs.
const SELECTION_BYTES: usize = 16 * 1024 * 1024;
fn selection_tsv(
    book: &Workbook,
    selection: &Selection,
    layout: &MergeLayout,
) -> Result<String, String> {
    let Some(sheet) = selection.sheet(book) else {
        return Ok(String::new());
    };
    let Some(range) = selection.region(book, layout) else {
        return Ok(String::new());
    };
    if u64::from(range.last_row - range.first_row + 1)
        * u64::from(range.last_column - range.first_column + 1)
        > 3_000_000
    {
        return Err("The selected cells are too large; select a smaller range.".into());
    }
    let mut text = String::new();
    let mut push = |value: &str| -> Result<(), String> {
        if text.len().saturating_add(value.len()) > SELECTION_BYTES {
            return Err("The selected cells are too large; select a smaller range.".into());
        }
        text.push_str(value);
        Ok(())
    };
    for row in range.first_row..=range.last_row {
        if row > range.first_row {
            push("\n")?;
        }
        let spans = layout.row(row);
        let mut spans = spans.iter().peekable();
        for column in range.first_column..=range.last_column {
            if column > range.first_column {
                push("\t")?;
            }
            while spans.peek().is_some_and(|span| span.last_column < column) {
                spans.next();
            }
            let covered = spans
                .peek()
                .is_some_and(|span| row != span.first_row || column != span.first_column);
            let value = if covered {
                ""
            } else {
                sheet
                    .cell(row, column)
                    .map_or("", |cell| cell.text.as_str())
            };
            // TSV quoting keeps tabs/newlines inside a cell and preserves empty columns.
            if value.contains(['\t', '\n', '\r', '"']) {
                push("\"")?;
                for part in value.split_inclusive('"') {
                    push(part)?;
                    if part.ends_with('"') {
                        push("\"")?;
                    }
                }
                push("\"")?;
            } else {
                push(value)?;
            }
        }
    }
    Ok(text)
}
fn selection_evidence(kind: GridKind, sheet: &str, range: Region, text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    format!(
        "{} {} · {}:\n{text}",
        if kind == GridKind::Table {
            "Table"
        } else {
            "Sheet"
        },
        serde_json::to_string(sheet).unwrap_or_default(),
        range_name(range)
    )
}

fn table_cell_label(text: &str) -> String {
    let mut chars = text.lines().next().unwrap_or_default().chars();
    let mut label: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

fn column_offset(offset: f32, width: f32, column: u32) -> f32 {
    if width <= 0. {
        return offset;
    }
    let left = if column == 0 {
        0.
    } else {
        52. + column as f32 * 140.
    };
    let right = 52. + (column + 1) as f32 * 140.;
    if left < -offset {
        -left
    } else if right > -offset + width {
        -(right - width).max(0.)
    } else {
        offset
    }
}

fn column_name(mut column: u32) -> String {
    let mut name = Vec::new();
    loop {
        name.push((b'A' + (column % 26) as u8) as char);
        if column < 26 {
            break;
        }
        column = column / 26 - 1;
    }
    name.into_iter().rev().collect()
}
fn address(row: u32, column: u32) -> String {
    format!("{}{row}", column_name(column), row = row + 1)
}
fn formula_value(cell: Option<&Cell>) -> String {
    match cell {
        Some(Cell {
            formula: Some(formula),
            ..
        }) if formula.split_once(":=").is_some_and(|(prefix, _)| {
            !prefix.is_empty()
                && prefix.chars().enumerate().all(|(at, ch)| {
                    ch.is_alphabetic()
                        || ch == '_'
                        || (at > 0 && (ch.is_ascii_digit() || ch == '-' || ch == '.'))
                })
        }) =>
        {
            formula.clone()
        }
        Some(Cell {
            formula: Some(formula),
            ..
        }) => format!("={}", formula.trim_start_matches('=')),
        Some(cell) => cell.text.clone(),
        None => String::new(),
    }
}

pub(super) struct Reader {
    book: Result<Arc<Workbook>, String>,
    kind: GridKind,
    notice: Option<String>,
    selection: Selection,
    owner: Option<crate::document_selection::Owner>,
    selection_callback: Option<Rc<dyn Fn(&str, &mut Window, &mut App)>>,
    selection_revision: u64,
    selected_text: Option<Result<Arc<str>, String>>,
    partial_selection: bool,
    dragging: bool,
    focus: FocusHandle,
    merges: MergeLayout,
    scroll: UniformListScrollHandle,
    horizontal: ScrollHandle,
}

impl Reader {
    pub(super) fn new(book: Result<Workbook, String>, cx: &mut App) -> Entity<Self> {
        Self::with_kind(book, GridKind::Workbook, None, cx)
    }

    pub(super) fn from_table(
        name: &str,
        table: crate::files::Table,
        source_truncated: bool,
        cx: &mut App,
    ) -> Entity<Self> {
        let mut notices = crate::files::table_note(&table)
            .into_iter()
            .collect::<Vec<_>>();
        if source_truncated {
            notices.push(
                tr("The source was cut at the preview limit; only complete records are shown.")
                    .to_owned(),
            );
        }
        let notice = (!notices.is_empty()).then(|| notices.join(" "));
        Self::with_kind(
            Ok(table.workbook(name, source_truncated)),
            GridKind::Table,
            notice,
            cx,
        )
    }

    fn with_kind(
        book: Result<Workbook, String>,
        kind: GridKind,
        notice: Option<String>,
        cx: &mut App,
    ) -> Entity<Self> {
        let merges = MergeLayout::new(book.as_ref().ok().and_then(|book| book.sheets.first()));
        cx.new(|cx| Self {
            book: book.map(Arc::new),
            kind,
            notice,
            selection: Selection::default(),
            owner: None,
            selection_callback: None,
            selection_revision: 0,
            selected_text: None,
            partial_selection: false,
            dragging: false,
            focus: cx.focus_handle(),
            merges,
            scroll: UniformListScrollHandle::new(),
            horizontal: ScrollHandle::new(),
        })
    }

    pub(super) fn on_selection(
        &mut self,
        owner: crate::document_selection::Owner,
        callback: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) {
        if self.owner.as_ref() != Some(&owner) {
            self.selection_revision = self.selection_revision.wrapping_add(1);
            self.selection.cell = None;
            self.selection.anchor = None;
            self.selected_text = None;
            self.partial_selection = false;
            self.dragging = false;
            self.owner = Some(owner);
        }
        self.selection_callback = Some(Rc::new(callback));
    }

    fn clear_evidence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.selected_text = None;
        self.partial_selection = false;
        if let Some(callback) = &self.selection_callback {
            callback("", window, cx);
        }
    }

    fn prepare_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_evidence(window, cx);
        let Ok(book) = self.book.clone() else {
            return;
        };
        let Some(range) = self.selection.region(&book, &self.merges) else {
            return;
        };
        let selection = self.selection.clone();
        let layout = self.merges.clone();
        let sheet = book.sheets[selection.sheet].name.clone();
        let revision = self.selection_revision;
        let task = cx.background_spawn(async move {
            selection_tsv(&book, &selection, &layout).map(Arc::<str>::from)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.selection_revision != revision {
                    return;
                }
                if let (Ok(text), Some(callback)) = (&result, &this.selection_callback)
                    && !this.partial_selection
                {
                    callback(
                        &selection_evidence(this.kind, &sheet, range, text),
                        window,
                        cx,
                    );
                }
                this.selected_text = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.dragging = false;
            self.prepare_selection(window, cx);
        }
    }

    fn grid_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let command = if cfg!(target_os = "macos") {
            stroke.modifiers.platform
        } else {
            stroke.modifiers.control
        };
        if command && stroke.key == "c" {
            if let Some(Ok(text)) = &self.selected_text {
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            }
            cx.stop_propagation();
            return;
        }
        let Ok(book) = &self.book else {
            return;
        };
        let Some(sheet) = self.selection.sheet(book) else {
            return;
        };
        if sheet.rows == 0 || sheet.columns == 0 {
            return;
        }
        if command && stroke.key == "a" {
            self.selection.choose_cell(book, 0, 0);
            self.selection
                .extend(book, sheet.rows - 1, sheet.columns - 1);
        } else {
            if command || stroke.modifiers.alt {
                return;
            }
            let (row, column) = self.selection.cell.unwrap_or((0, 0));
            let merged = self.merges.region(row, column);
            let (row, column) = match stroke.key.as_str() {
                "left" => (
                    row,
                    merged.map_or(column, |r| r.first_column).saturating_sub(1),
                ),
                "right" => (
                    row,
                    (merged.map_or(column, |r| r.last_column) + 1).min(sheet.columns - 1),
                ),
                "up" => (
                    merged.map_or(row, |r| r.first_row).saturating_sub(1),
                    column,
                ),
                "down" => (
                    (merged.map_or(row, |r| r.last_row) + 1).min(sheet.rows - 1),
                    column,
                ),
                _ => return,
            };
            if stroke.modifiers.shift {
                self.selection.extend(book, row, column);
            } else {
                self.selection.choose_cell(book, row, column);
            }
            self.scroll
                .scroll_to_item(row as usize, ScrollStrategy::Top);
        }
        if let Some((_, column)) = self.selection.cell {
            let mut offset = self.horizontal.offset();
            offset.x = px(column_offset(
                f32::from(offset.x),
                f32::from(self.horizontal.bounds().size.width),
                column,
            ));
            self.horizontal.set_offset(offset);
        }
        self.prepare_selection(window, cx);
        cx.stop_propagation();
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let sheet = self
            .book
            .as_ref()
            .ok()
            .and_then(|book| self.selection.sheet(book))
            .unwrap();
        let row = index as u32;
        let mut line = div().h_flex().h(px(28.)).flex_shrink_0().child(
            div()
                .w(px(52.))
                .h_full()
                .flex_shrink_0()
                .px_2()
                .text_xs()
                .bg(cx.theme().muted)
                .child((index + 1).to_string()),
        );
        // Each virtual row paints one seamless slice of a vertical merge. Its
        // lower slices remain interactive when the anchor scrolls off screen.
        // Internal borders/covered values are omitted; the final slice closes
        // the rectangle. No off-screen row needs an allocated element.
        let selected_region = self
            .book
            .as_ref()
            .ok()
            .and_then(|book| self.selection.region(book, &self.merges));
        for span in self.merges.row(row) {
            let text = (row == span.first_row)
                .then(|| sheet.cell(span.first_row, span.first_column))
                .flatten()
                .map(|cell| cell.text.as_str())
                .unwrap_or_default();
            let selected = selected_region.is_some_and(|range| intersects(range, span));
            line = line.child(
                div()
                    .id(("cell", index * 256 + span.first_column as usize))
                    .w(px(140. * (span.last_column - span.first_column + 1) as f32))
                    .h_full()
                    .flex_shrink_0()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .truncate()
                    .when(row == span.last_row, |cell| cell.border_b_1())
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .when(selected, |cell| cell.bg(cx.theme().muted))
                    .child(if self.kind == GridKind::Table {
                        table_cell_label(text)
                    } else {
                        text.lines().next().unwrap_or_default().to_owned()
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.clear_evidence(window, cx);
                            if let Ok(book) = &this.book {
                                if event.modifiers.shift {
                                    this.selection
                                        .extend(book, span.first_row, span.first_column);
                                } else {
                                    this.selection.choose_cell(
                                        book,
                                        span.first_row,
                                        span.first_column,
                                    );
                                }
                            }
                            this.dragging = true;
                            this.focus.focus(window);
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if this.dragging && event.pressed_button == Some(MouseButton::Left) {
                            if let Ok(book) = &this.book {
                                this.selection
                                    .extend(book, span.first_row, span.first_column);
                            }
                            cx.notify();
                        }
                    })),
            );
        }
        line
    }
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let Ok(book) = &self.book else {
            return div()
                .p_3()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(crate::i18n::host(self.book.as_ref().unwrap_err()));
        };
        let mut root = div()
            .v_flex()
            .flex_1()
            .size_full()
            .min_h_0()
            .min_w_0()
            .gap_1();
        let mut tabs = div()
            .id("workbook-sheets")
            .h_flex()
            .flex_shrink_0()
            .overflow_x_scroll()
            .gap_1()
            .px_2();
        for (index, sheet) in book.sheets.iter().enumerate() {
            tabs = tabs.child(
                Button::new(("workbook-sheet", index))
                    .label(sheet.name.clone())
                    .small()
                    .ghost()
                    .selected(self.selection.sheet == index)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let mut changed = false;
                        if let Ok(book) = &this.book {
                            if this.selection.choose_sheet(book, index) {
                                changed = true;
                                this.scroll = UniformListScrollHandle::new();
                                this.horizontal = ScrollHandle::new();
                                this.merges = MergeLayout::new(this.selection.sheet(book));
                            }
                        }
                        if changed {
                            this.clear_evidence(window, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        root = root.child(tabs);
        let Some(sheet) = self.selection.sheet(book) else {
            return root;
        };
        root = root.child(div().px_3().text_xs().text_color(muted).child(tr(
            if self.kind == GridKind::Table {
                "Source cell values, including whitespace; formula-like text remains literal."
            } else {
                "Saved cell values; formulas are shown without recalculation."
            },
        )));
        if let Some(notice) = &self.notice {
            root = root.child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(muted)
                    .child(notice.clone()),
            );
        }
        if book.truncated || sheet.truncated {
            root = root.child(div().px_3().text_xs().text_color(muted).child(tr(
                if self.kind == GridKind::Table {
                    "Large table: only a bounded preview is shown."
                } else {
                    "Large workbook: only a bounded preview is shown."
                },
            )));
        }
        if self.merges.adjusted {
            root = root.child(div().px_3().text_xs().text_color(muted).child(tr(
                "Invalid or overlapping merged ranges were adjusted for this preview.",
            )));
        }
        root = root.child(div().px_3().text_xs().text_color(muted).child(fill(
            tr(if self.kind == GridKind::Table {
                "Read {} rows × {} columns"
            } else {
                "{} rows × {} columns"
            }),
            &[&sheet.original_rows, &sheet.original_columns],
        )));
        if let Some(error) = &sheet.error {
            return root.child(div().p_3().text_sm().child(crate::i18n::host(error)));
        }
        root = root.child(div().px_3().text_xs().text_color(muted).child(tr("Drag or Shift-click to select cells; Shift+arrows extends, Ctrl/Cmd+A selects the preview.")));
        if let Some(range) = self.selection.region(book, &self.merges) {
            let copied = self
                .selected_text
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .cloned();
            root = root.child(
                div()
                    .h_flex()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().child(range_name(range)))
                    .child(
                        Button::new("workbook-copy-range")
                            .label(tr("Copy selected cells"))
                            .xsmall()
                            .ghost()
                            .disabled(copied.is_none())
                            .on_click(move |_, _, cx| {
                                if let Some(text) = &copied {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        text.to_string(),
                                    ));
                                }
                            }),
                    ),
            );
            if let Some(Err(error)) = &self.selected_text {
                root = root.child(
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(crate::i18n::host(error)),
                );
            }
        }
        if let Some((cell_address, cell, merge, link)) = self.selection.detail(book, &self.merges) {
            let selected = formula_value(cell);
            let copied = selected.clone();
            let formula_revision = self.selection_revision;
            let formula_sheet = sheet.name.clone();
            let selected_range = self.selection.region(book, &self.merges).unwrap();
            let (row, column) = self.selection.cell.unwrap();
            let formula_range = merge.unwrap_or(Region {
                first_row: row,
                last_row: row,
                first_column: column,
                last_column: column,
            });
            let mut bar = div()
                .h_flex()
                .px_3()
                .gap_2()
                .flex_shrink_0()
                .child(div().text_xs().child(cell_address))
                .child(
                    Button::new("workbook-copy-cell")
                        .label(tr(if self.kind == GridKind::Table {
                            "Copy cell value"
                        } else {
                            "Copy cell value or formula"
                        }))
                        .xsmall()
                        .ghost()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                        }),
                );
            if let Some(merge) = merge {
                bar = bar.child(div().text_xs().text_color(muted).child(fill(
                    tr("Merged range: {}"),
                    &[&format!(
                        "{}:{}",
                        address(merge.first_row, merge.first_column),
                        address(merge.last_row, merge.last_column)
                    )],
                )));
            }
            if let Some(link) = link.and_then(wisp_app::workbook::safe_link) {
                bar = bar.child(
                    Button::new("workbook-link")
                        .label(tr("Open link"))
                        .xsmall()
                        .ghost()
                        .on_click(move |_, _, cx| cx.open_url(&link)),
                );
            }
            root = root.child(bar).child(
                div()
                    .id("workbook-formula")
                    .max_h(px(100.))
                    .overflow_y_scroll()
                    .px_3()
                    .child(
                        surfaces::markdown(
                            "workbook-formula-text",
                            crate::present::fenced(&selected, "text"),
                            window,
                            cx,
                        )
                        .selectable(true)
                        .on_selection(cx.listener(
                            move |this, text: &str, window, cx| {
                                if this.selection_revision != formula_revision {
                                    return;
                                }
                                this.partial_selection = !text.trim().is_empty();
                                if let Some(callback) = &this.selection_callback {
                                    let range = if this.partial_selection {
                                        formula_range
                                    } else {
                                        selected_range
                                    };
                                    let text = if text.trim().is_empty() {
                                        this.selected_text
                                            .as_ref()
                                            .and_then(|r| r.as_ref().ok())
                                            .map(AsRef::as_ref)
                                            .unwrap_or("")
                                    } else {
                                        text
                                    };
                                    callback(
                                        &selection_evidence(this.kind, &formula_sheet, range, text),
                                        window,
                                        cx,
                                    );
                                }
                            },
                        )),
                    ),
            );
        } else {
            root = root.child(div().px_3().py_1().text_xs().text_color(muted).child(tr(
                if self.kind == GridKind::Table {
                    "Select a cell to inspect its full value."
                } else {
                    "Select a cell to inspect its value or formula."
                },
            )));
        }
        let width = 52. + sheet.columns as f32 * 140.;
        let mut header = div()
            .h_flex()
            .h(px(28.))
            .flex_shrink_0()
            .bg(cx.theme().muted)
            .child(div().w(px(52.)).flex_shrink_0());
        for column in 0..sheet.columns {
            header = header.child(
                div()
                    .w(px(140.))
                    .flex_shrink_0()
                    .px_2()
                    .text_xs()
                    .child(column_name(column)),
            );
        }
        let count = sheet.rows as usize;
        let list = uniform_list(
            "workbook-rows",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.scroll.clone())
        .flex_1()
        .min_h_0();
        root.child(
            div()
                .id("workbook-grid")
                .track_scroll(&self.horizontal)
                .track_focus(&self.focus)
                .on_key_down(
                    cx.listener(|this, event, window, cx| this.grid_key(event, window, cx)),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.finish_drag(window, cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.finish_drag(window, cx)),
                )
                .flex_1()
                .min_h_0()
                .overflow_x_scroll()
                .child(
                    div()
                        .w(px(width))
                        .h_full()
                        .v_flex()
                        .child(header)
                        .child(list),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{MergeLayout, Selection, address, formula_value};
    use wisp_dto::workbook_preview::{Cell, Link, Region, Sheet, Workbook};
    fn book() -> Workbook {
        let sheet = Sheet {
            name: "A".into(),
            rows: 3,
            columns: 3,
            original_rows: 3,
            original_columns: 3,
            cells: vec![Cell {
                row: 0,
                column: 0,
                text: "cached".into(),
                formula: Some("SUM(B1:C1)".into()),
            }],
            merges: vec![Region {
                first_row: 0,
                first_column: 0,
                last_row: 1,
                last_column: 1,
            }],
            links: vec![],
            truncated: false,
            error: None,
        };
        Workbook {
            sheets: vec![
                sheet.clone(),
                Sheet {
                    name: "空表".into(),
                    cells: vec![],
                    merges: vec![],
                    ..sheet
                },
            ],
            truncated: false,
        }
    }
    #[test]
    fn workbook_keyboard_selection_scrolls_only_when_its_column_leaves_the_view() {
        assert_eq!(super::column_offset(0., 400., 0), 0.);
        assert_eq!(super::column_offset(0., 400., 1), 0.);
        assert_eq!(super::column_offset(0., 400., 3), -212.);
        assert_eq!(super::column_offset(-212., 400., 3), -212.);
        assert_eq!(super::column_offset(-212., 400., 0), 0.);
        assert_eq!(super::column_offset(-212., 0., 0), -212.);
    }

    #[test]
    fn workbook_range_selection_expands_merges_and_preserves_the_anchor() {
        let book = book();
        let layout = MergeLayout::new(book.sheets.first());
        let mut selection = Selection::default();
        selection.choose_cell(&book, 2, 2);
        selection.extend(&book, 1, 1);
        let range = selection.region(&book, &layout).unwrap();
        assert_eq!(super::range_name(range), "A1:C3");
        assert_eq!(selection.anchor, Some((2, 2)));
        selection.extend(&book, 2, 1);
        assert_eq!(
            super::range_name(selection.region(&book, &layout).unwrap()),
            "B3:C3"
        );
        selection.choose_cell(&book, 0, 0);
        assert_eq!(
            super::range_name(selection.region(&book, &layout).unwrap()),
            "A1:B2"
        );
        selection.choose_sheet(&book, 1);
        assert!(selection.anchor.is_none());
        assert!(selection.region(&book, &layout).is_none());
    }

    #[test]
    fn workbook_range_tsv_keeps_saved_values_unicode_quotes_and_empty_cells() {
        let mut book = book();
        book.sheets[0].cells.extend([
            Cell {
                row: 0,
                column: 2,
                text: "中文\t\"note\"\n🧪".into(),
                formula: None,
            },
            Cell {
                row: 1,
                column: 1,
                text: "hidden".into(),
                formula: None,
            },
            Cell {
                row: 2,
                column: 2,
                text: "0.05%".into(),
                formula: Some("1/2000".into()),
            },
        ]);
        book.sheets[0]
            .cells
            .sort_by_key(|cell| (cell.row, cell.column));
        let layout = MergeLayout::new(book.sheets.first());
        let mut selection = Selection::default();
        selection.choose_cell(&book, 0, 0);
        selection.extend(&book, 2, 2);
        let tsv = super::selection_tsv(&book, &selection, &layout).unwrap();
        assert_eq!(tsv, "cached\t\t\"中文\t\"\"note\"\"\n🧪\"\n\t\t\n\t\t0.05%");
        assert!(!tsv.contains("SUM") && !tsv.contains("hidden"));
        let evidence = super::selection_evidence(
            super::GridKind::Workbook,
            "研究\"组",
            selection.region(&book, &layout).unwrap(),
            &tsv,
        );
        assert!(evidence.starts_with("Sheet \"研究\\\"组\" · A1:C3:\n"));
        assert!(evidence.ends_with(&tsv));
        assert!(
            super::selection_evidence(
                super::GridKind::Workbook,
                "Empty",
                selection.region(&book, &layout).unwrap(),
                "\t\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn workbook_range_selection_is_bounded_before_expanding_a_huge_sparse_grid() {
        let mut book = book();
        book.sheets[0].rows = 2_000_000;
        book.sheets[0].columns = 256;
        let layout = MergeLayout::new(book.sheets.first());
        let mut selection = Selection::default();
        selection.choose_cell(&book, 0, 0);
        selection.extend(&book, 1_999_999, 255);
        assert!(
            super::selection_tsv(&book, &selection, &layout)
                .unwrap_err()
                .contains("smaller range")
        );
        selection.choose_cell(&book, 2, 2);
        assert_eq!(
            super::selection_tsv(&book, &selection, &layout).unwrap(),
            ""
        );
    }

    #[test]
    fn workbook_selection_follows_merged_anchors_and_sheet_switches_clear_it() {
        let book = book();
        let layout = MergeLayout::new(book.sheets.first());
        let mut selected = Selection::default();
        selected.choose_cell(&book, 1, 1);
        let (at, cell, merge, _) = selected.detail(&book, &layout).unwrap();
        assert_eq!(at, "B2");
        assert!(merge.is_some());
        assert_eq!(formula_value(cell), "=SUM(B1:C1)");
        assert!(!selected.choose_sheet(&book, 0));
        assert!(selected.cell.is_some());
        assert!(selected.choose_sheet(&book, 1));
        assert!(selected.cell.is_none());
        selected.choose_cell(&book, 0, 0);
        let layout = MergeLayout::new(selected.sheet(&book));
        assert_eq!(
            formula_value(selected.detail(&book, &layout).unwrap().1),
            ""
        );
        assert!(!selected.choose_sheet(&book, 2));
        assert_eq!(selected.sheet, 1);
        selected.choose_cell(&book, 4, 0);
        assert_eq!(selected.cell, Some((0, 0)));
    }

    #[test]
    fn workbook_merge_rows_cover_columns_once_and_hide_covered_values() {
        let mut book = book();
        book.sheets[0].cells.push(Cell {
            row: 1,
            column: 1,
            text: "hidden covered value".into(),
            formula: None,
        });
        let layout = MergeLayout::new(book.sheets.first());
        assert!(!layout.adjusted);
        let merged = book.sheets[0].merges[0];
        for row in 0..3 {
            let spans = layout.row(row);
            let columns = spans
                .iter()
                .flat_map(|span| span.first_column..=span.last_column)
                .collect::<Vec<_>>();
            assert_eq!(columns, [0, 1, 2]);
            if row < 2 {
                assert_eq!(spans.len(), 2);
                assert_eq!(spans[0], merged);
            } else {
                assert_eq!(spans.len(), 3);
            }
        }
        // The first slice owns the content; the continuation owns only hit
        // testing/background and the bottom border, never the covered value.
        assert_eq!(layout.row(0)[0].first_row, 0);
        assert_ne!(layout.row(1)[0].first_row, 1);
        assert_eq!(layout.row(1)[0].last_row, 1);
        assert!(layout.row(3).is_empty());
    }

    #[test]
    fn workbook_merge_clicks_share_anchor_formula_and_link_after_scrolling() {
        let mut book = book();
        let target = "https://example.org/result";
        book.sheets[0].links.push(Link {
            region: Region {
                first_row: 0,
                first_column: 0,
                last_row: 0,
                last_column: 0,
            },
            target: target.into(),
        });
        let layout = MergeLayout::new(book.sheets.first());
        // Only row 2 is rendered. The anchor is above the viewport.
        let slice = layout.row(1)[0];
        let mut selected = Selection::default();
        selected.choose_cell(&book, slice.first_row, slice.first_column);
        let (at, cell, region, link) = selected.detail(&book, &layout).unwrap();
        assert_eq!(at, "A1");
        assert_eq!(formula_value(cell), "=SUM(B1:C1)");
        assert_eq!(link, Some(target));
        assert_eq!(region, Some(slice));
        for row in 0..2 {
            let span = layout.row(row)[0];
            assert!(span.contains(selected.cell.unwrap().0, selected.cell.unwrap().1));
        }
        selected.choose_sheet(&book, 1);
        let next = MergeLayout::new(selected.sheet(&book));
        assert!(next.regions.is_empty());
        assert_eq!(next.row(0).len(), 3);
    }

    #[test]
    fn workbook_merge_normalization_keeps_display_and_inspection_consistent() {
        let mut book = book();
        let sheet = &mut book.sheets[0];
        let first = sheet.merges[0];
        sheet.merges.extend([
            first,
            Region {
                first_row: 1,
                first_column: 1,
                last_row: 2,
                last_column: 2,
            },
            Region {
                first_row: 3,
                first_column: 0,
                last_row: u32::MAX,
                last_column: 0,
            },
            Region {
                first_row: 2,
                first_column: 2,
                last_row: 1,
                last_column: 2,
            },
            Region {
                first_row: 2,
                first_column: 2,
                last_row: 2,
                last_column: 1,
            },
            Region {
                first_row: 2,
                first_column: 0,
                last_row: u32::MAX,
                last_column: u32::MAX,
            },
        ]);
        let layout = MergeLayout::new(Some(sheet));
        assert!(layout.adjusted);
        assert_eq!(layout.regions.len(), 2);
        assert_eq!(layout.region(1, 1), Some(first));
        assert_eq!(layout.region(1, 2), None);
        let last = Region {
            first_row: 2,
            first_column: 0,
            last_row: 2,
            last_column: 2,
        };
        assert_eq!(layout.region(2, 2), Some(last));
        assert_eq!(layout.row(2), [last]);
        let mut selected = Selection::default();
        selected.choose_cell(&book, 1, 2);
        assert!(selected.detail(&book, &layout).unwrap().2.is_none());
    }

    #[test]
    fn workbook_merge_storage_is_independent_of_covered_cell_count() {
        let mut book = book();
        let sheet = &mut book.sheets[0];
        sheet.rows = 10_000;
        sheet.columns = 256;
        let whole = Region {
            first_row: 0,
            first_column: 0,
            last_row: 9_999,
            last_column: 255,
        };
        sheet.merges = vec![whole];
        let layout = MergeLayout::new(Some(sheet));
        assert_eq!(layout.regions, [whole]);
        // A newly visible row needs a single slice, not 2,560,000 cell entries.
        assert_eq!(layout.row(9_998), [whole]);
        assert_eq!(layout.row(9_999), [whole]);
        assert!(layout.row(10_000).is_empty());
        sheet.rows = 0;
        let empty = MergeLayout::new(Some(sheet));
        assert!(empty.regions.is_empty());
        assert!(empty.row(0).is_empty());
        assert!(MergeLayout::new(None).row(0).is_empty());
    }

    #[test]
    fn workbook_adjacent_merges_and_single_cells_partition_every_row() {
        let mut book = book();
        let sheet = &mut book.sheets[0];
        sheet.rows = 7;
        sheet.columns = 8;
        sheet.merges = vec![
            Region {
                first_row: 4,
                first_column: 5,
                last_row: 6,
                last_column: 7,
            },
            Region {
                first_row: 0,
                first_column: 2,
                last_row: 2,
                last_column: 3,
            },
            Region {
                first_row: 0,
                first_column: 0,
                last_row: 0,
                last_column: 1,
            },
            Region {
                first_row: 0,
                first_column: 4,
                last_row: 2,
                last_column: 4,
            },
            Region {
                first_row: 3,
                first_column: 2,
                last_row: 3,
                last_column: 4,
            },
        ];
        let layout = MergeLayout::new(Some(sheet));
        assert!(!layout.adjusted);
        for row in 0..7 {
            let spans = layout.row(row);
            let columns = spans
                .iter()
                .flat_map(|span| span.first_column..=span.last_column)
                .collect::<Vec<_>>();
            assert_eq!(columns, (0..8).collect::<Vec<_>>());
            for span in spans {
                for column in span.first_column..=span.last_column {
                    let owner = layout.region(row, column).unwrap_or(Region {
                        first_row: row,
                        last_row: row,
                        first_column: column,
                        last_column: column,
                    });
                    assert_eq!(span, owner);
                }
            }
        }
    }
    #[test]
    fn workbook_addresses_and_literal_formulas_are_copyable_without_evaluation() {
        assert_eq!(address(0, 0), "A1");
        assert_eq!(address(9, 25), "Z10");
        assert_eq!(address(0, 26), "AA1");
        assert_eq!(address(9999, 255), "IV10000");
        let cell = Cell {
            row: 0,
            column: 0,
            text: "<b>literal</b>".into(),
            formula: None,
        };
        assert_eq!(formula_value(Some(&cell)), "<b>literal</b>");
        let formula = Cell {
            formula: Some("=WEBSERVICE(\"https://example.invalid\")".into()),
            ..cell
        };
        assert_eq!(
            formula_value(Some(&formula)),
            "=WEBSERVICE(\"https://example.invalid\")"
        );
        let ods = Cell {
            formula: Some("of:=SUM([.A1:.A2])".into()),
            ..formula
        };
        assert_eq!(formula_value(Some(&ods)), "of:=SUM([.A1:.A2])");
        let xlsx = Cell {
            formula: Some("CONCAT(\"of:=literal\")".into()),
            ..ods
        };
        assert_eq!(formula_value(Some(&xlsx)), "=CONCAT(\"of:=literal\")");
    }

    #[test]
    fn delimited_ranges_reuse_grid_selection_without_shortening_or_evaluating_cells() {
        let long = format!("  中文🧪{}\nnext\t\"quote\"  ", "x".repeat(100));
        let source = format!(
            "id,value,empty\n0001,\"{}\",\n0002,=1+2,\n",
            long.replace('"', "\"\"")
        );
        let table = crate::files::table_preview("table.csv", &source, false).unwrap();
        let book = table.workbook("table.csv", false);
        let layout = MergeLayout::new(book.sheets.first());
        let mut selected = Selection::default();
        selected.choose_cell(&book, 0, 0);
        selected.extend(&book, 2, 2);
        let tsv = super::selection_tsv(&book, &selected, &layout).unwrap();
        assert_eq!(
            tsv,
            format!(
                "id\tvalue\tempty\n0001\t\"{}\"\t\n0002\t=1+2\t",
                long.replace('"', "\"\"")
            )
        );
        let evidence = super::selection_evidence(
            super::GridKind::Table,
            "table.csv",
            selected.region(&book, &layout).unwrap(),
            &tsv,
        );
        assert!(evidence.starts_with("Table \"table.csv\" · A1:C3:\n"));
        assert!(evidence.ends_with(&tsv));
        selected.choose_cell(&book, 1, 1);
        let (_, cell, _, _) = selected.detail(&book, &layout).unwrap();
        assert_eq!(super::formula_value(cell), long);
        assert_eq!(super::table_cell_label(&long).chars().count(), 81);
        assert!(super::table_cell_label(&long).ends_with('…'));
        assert_eq!(super::table_cell_label("  first  \nsecond"), "  first  ");
        selected.choose_cell(&book, 2, 1);
        let (_, cell, _, _) = selected.detail(&book, &layout).unwrap();
        assert_eq!(super::formula_value(cell), "=1+2");
        assert!(cell.unwrap().formula.is_none());
    }
}

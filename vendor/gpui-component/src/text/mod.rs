mod excerpts;
mod export_ast;
mod format;
mod image;
mod inline;
mod math;
mod math_delimiters;
mod node;
mod style;
mod table_grid;
mod text_view;
mod utils;

pub use excerpts::ExcerptMarks;
pub use export_ast::{ExportCell, ExportImageSize, ExportNode, ExportTable, html_for_export};
pub use export_ast::{html_to_mdast, html_to_mdast_with_images};
pub use image::ImageSizing;
pub use math::{MathSvg, math_svg};
pub use table_grid::{CellSpan, GridCell, TableGrid, table_grid};

/// Use the same TeX delimiter rules for native views and offline exports.
pub fn normalize_math_delimiters(source: &str) -> std::borrow::Cow<'_, str> {
    math_delimiters::normalize(source)
}

pub use format::markdown::plain_text as markdown_plain_text;
use gpui::App;
pub use style::*;
pub use text_view::*;

pub(crate) fn init(cx: &mut App) {
    text_view::init(cx);
}

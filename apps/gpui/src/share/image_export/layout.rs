//! Bounded Markdown layout independent of a window. Atoms are complete text
//! lines, formula boxes or table-row fragments; the pager never cuts an atom.
use super::super::assets::Raster;
use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, LayoutGlyph, Metrics, Shaping, Style, Weight, Wrap,
};
use gpui::{px, size};
use gpui_component::text::{ExportImageSize, ExportNode, ImageSizing};
use markdown::mdast::{AlignKind, Node};
use std::{collections::HashMap, sync::Arc};

const CODE: usize = 1;
const STRIKE: usize = 2;
const LINK: usize = 4;
use super::super::markup::{self, MAX_NODES};
const MAX_GLYPHS: usize = 500_000;
const MAX_FORMULAS: usize = 512;
const MAX_FORMULA_PIXELS: usize = 8 * 1024 * 1024;

pub(super) fn too_large() -> String {
    crate::i18n::tr("Select fewer messages to fit the PNG image.").into()
}

#[derive(Clone)]
pub(super) enum Paint {
    Glyph {
        glyph: LayoutGlyph,
        x: f32,
        baseline: f32,
    },
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
    },
    Image {
        image: Arc<Raster>,
        width: usize,
        height: usize,
        x: f32,
        y: f32,
    },
}
impl Paint {
    fn move_by(&mut self, dx: f32, dy: f32) {
        match self {
            Self::Glyph { x, baseline, .. } => {
                *x += dx;
                *baseline += dy;
            }
            Self::Rect { x, y, .. } | Self::Image { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Atom {
    pub height: f32,
    pub width: f32,
    pub ascent: f32,
    pub paint: Vec<Paint>,
    // Retain the logical text of each atom for layout diagnostics. This is
    // already redacted input; it is never read from the live conversation.
    pub text: String,
}
impl Atom {
    pub fn move_x(&mut self, x: f32) {
        for op in &mut self.paint {
            op.move_by(x, 0.);
        }
    }
    fn rect(&mut self, x: f32, y: f32, width: f32, height: f32, color: Color) {
        self.paint.insert(
            0,
            Paint::Rect {
                x,
                y,
                width,
                height,
                color,
            },
        );
    }
}

pub(super) fn height(atoms: &[Atom]) -> f32 {
    atoms.iter().map(|a| a.height).sum()
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Mark {
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
    link: bool,
}
impl Mark {
    fn attrs(self, ink: Color, accent: Color) -> Attrs<'static> {
        Attrs::new()
            .weight(if self.bold {
                Weight::BOLD
            } else {
                Weight::NORMAL
            })
            .style(if self.italic {
                Style::Italic
            } else {
                Style::Normal
            })
            .family(if self.code {
                Family::Monospace
            } else {
                Family::SansSerif
            })
            .color(if self.link { accent } else { ink })
            .metadata(
                usize::from(self.code) * CODE
                    | usize::from(self.strike) * STRIKE
                    | usize::from(self.link) * LINK,
            )
    }
}
#[derive(Clone)]
struct Span {
    text: String,
    mark: Mark,
}
#[derive(Clone)]
enum Inline {
    Text(Span),
    Math(String, Mark),
    Image(String, String, Option<ExportImageSize>),
}
fn span(text: impl Into<String>, mark: Mark) -> Span {
    Span {
        text: text.into(),
        mark,
    }
}

fn image_size(
    image: &Raster,
    placement: Option<&ExportImageSize>,
    width: f32,
    height: f32,
) -> (usize, usize) {
    let fitted = ImageSizing::new(
        placement.copied().unwrap_or_default(),
        size(px(image.width as f32), px(image.height as f32)),
    )
    .fit_width(px(width));
    let (w, h) = (f32::from(fitted.width), f32::from(fitted.height));
    // Keep the complete requested rectangle inside the current page/cell.
    // Explicit sizes may enlarge an image; unspecified images never upscale.
    let scale = (height / h).min(1.);
    (
        (w * scale).floor().max(1.) as usize,
        (h * scale).floor().max(1.) as usize,
    )
}

pub(super) struct Layout {
    pub fonts: FontSystem,
    pub ink: Color,
    pub paper: u8,
    shade: Color,
    border: Color,
    accent: Color,
    max_height: f32,
    atom_height: f32,
    glyphs: usize,
    formulas: HashMap<(String, bool, u32, u32, u32), Atom>,
    formula_pixels: usize,
    pub images: HashMap<String, Arc<Raster>>,
}
impl Layout {
    pub fn new(dark: bool, max_height: f32, atom_height: f32) -> Self {
        let gray = |v| Color::rgb(v, v, v);
        Self {
            fonts: FontSystem::new(),
            ink: gray(if dark { 233 } else { 34 }),
            paper: if dark { 32 } else { 250 },
            shade: gray(if dark { 46 } else { 239 }),
            border: gray(if dark { 100 } else { 184 }),
            accent: if dark {
                Color::rgb(100, 195, 220)
            } else {
                Color::rgb(20, 100, 145)
            },
            max_height,
            atom_height,
            glyphs: 0,
            formulas: HashMap::new(),
            formula_pixels: 0,
            images: HashMap::new(),
        }
    }

    pub fn limits(&mut self, total: f32, atom: f32) {
        self.max_height = total;
        self.atom_height = atom;
    }

    pub fn plain(
        &mut self,
        text: &str,
        width: f32,
        size: f32,
        bold: bool,
    ) -> Result<Vec<Atom>, String> {
        self.text(
            &[span(
                text,
                Mark {
                    bold,
                    ..Mark::default()
                },
            )],
            width,
            size,
        )
    }

    fn text(&mut self, spans: &[Span], width: f32, size: f32) -> Result<Vec<Atom>, String> {
        if width < size || !width.is_finite() {
            return Err(too_large());
        }
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, (size * 1.45).ceil()));
        // One extra line makes an over-limit result observable, rather than
        // truncating its tail at the shaping viewport.
        buffer.set_size(
            &mut self.fonts,
            Some(width),
            Some(self.max_height + 2. * size),
        );
        buffer.set_wrap(&mut self.fonts, Wrap::WordOrGlyph);
        let base = Attrs::new().color(self.ink);
        buffer.set_rich_text(
            &mut self.fonts,
            spans
                .iter()
                .map(|s| (s.text.as_str(), s.mark.attrs(self.ink, self.accent))),
            &base,
            Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(&mut self.fonts, false);
        // Cosmic's word-or-glyph wrapper can overrun the width at a CJK/RTL
        // boundary. Reflow that paragraph at glyph boundaries, retaining its
        // bidi shaping, instead of clipping the trailing word or shrinking it.
        if buffer.layout_runs().any(|line| line.line_w > width + 0.5) {
            buffer.set_wrap(&mut self.fonts, Wrap::Glyph);
            buffer.shape_until_scroll(&mut self.fonts, false);
        }
        let mut atoms = Vec::new();
        let mut previous_line = usize::MAX;
        let mut wrapped_line = 0;
        let mut total_height = 0.;
        for line in buffer.layout_runs() {
            if line.line_top + line.line_height > self.max_height || line.line_w > width + 0.5 {
                return Err(too_large());
            }
            self.glyphs += line.glyphs.len();
            if self.glyphs > MAX_GLYPHS {
                return Err(too_large());
            }
            if line.line_i != previous_line {
                previous_line = line.line_i;
                wrapped_line = 0;
            }
            let metrics = buffer.lines[line.line_i]
                .layout_opt()
                .and_then(|lines| lines.get(wrapped_line));
            wrapped_line += 1;
            // Fallback fonts can be taller than the requested line spacing.
            // Include their full ascent/descent in the indivisible page atom.
            let (line_height, baseline) =
                metrics.map_or((line.line_height, line.line_y - line.line_top), |metrics| {
                    let glyph_height = metrics.max_ascent + metrics.max_descent;
                    let height = line.line_height.max(glyph_height).ceil();
                    (height, (height - glyph_height) / 2. + metrics.max_ascent)
                });
            total_height += line_height;
            if total_height > self.max_height {
                return Err(too_large());
            }
            let mut atom = Atom {
                height: line_height,
                width: line.line_w,
                ascent: baseline,
                ..Atom::default()
            };
            // Keep source indices in logical order (also for RTL); a wrapped
            // line must carry only its own clusters, not the entire paragraph.
            if let (Some(start), Some(end)) = (
                line.glyphs.iter().map(|g| g.start).min(),
                line.glyphs.iter().map(|g| g.end).max(),
            ) {
                atom.text = line.text.get(start..end).unwrap_or("").to_owned();
            }
            for glyph in line.glyphs {
                if glyph.metadata & CODE != 0 {
                    atom.rect(glyph.x, 1., glyph.w, line_height - 2., self.shade);
                }
                let color = glyph.color_opt.unwrap_or(self.ink);
                if glyph.metadata & STRIKE != 0 {
                    atom.paint.push(Paint::Rect {
                        x: glyph.x,
                        y: baseline - size * 0.3,
                        width: glyph.w,
                        height: 1.,
                        color,
                    });
                }
                if glyph.metadata & LINK != 0 {
                    atom.paint.push(Paint::Rect {
                        x: glyph.x,
                        y: baseline + 2.,
                        width: glyph.w,
                        height: 1.,
                        color,
                    });
                }
            }
            atom.paint
                .extend(line.glyphs.iter().cloned().map(|glyph| Paint::Glyph {
                    glyph,
                    x: 0.,
                    baseline,
                }));
            atoms.push(atom);
        }
        Ok(atoms)
    }

    fn formula(
        &mut self,
        source: &str,
        display: bool,
        width: f32,
        size: f32,
        mark: Mark,
    ) -> Result<Atom, String> {
        let color = if mark.link { self.accent } else { self.ink };
        let key = (
            source.to_owned(),
            display,
            width.to_bits(),
            color.0,
            size.to_bits(),
        );
        if let Some(atom) = self.formulas.get(&key) {
            return Ok(atom.clone());
        }
        if self.formulas.len() >= MAX_FORMULAS {
            return Err(too_large());
        }
        let [r, g, b, _] = color.as_rgba();
        let formula = gpui_component::text::math_svg(source, display, [r, g, b])?;
        let scale = size
            .min(width / formula.width)
            .min((self.atom_height - 64.).max(16.) / (formula.ascent + formula.descent));
        let w = (formula.width * scale).ceil().max(1.) as u32;
        let h = ((formula.ascent + formula.descent) * scale).ceil().max(1.) as u32;
        let pixels = w as usize * h as usize;
        if self.formula_pixels + pixels > MAX_FORMULA_PIXELS {
            return Err(too_large());
        }
        let svg =
            wisp_app::svg::Document::parse(formula.svg.as_bytes()).map_err(|e| e.to_string())?;
        let png = svg.render(w, h).map_err(|e| e.to_string())?;
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .map_err(|e| e.to_string())?;
        let mut rgba = vec![0; reader.output_buffer_size().ok_or_else(too_large)?];
        let info = reader.next_frame(&mut rgba).map_err(|e| e.to_string())?;
        if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
            return Err("Native formula did not produce RGBA pixels".into());
        }
        rgba.truncate(info.buffer_size());
        let atom = Atom {
            height: h as f32,
            width: w as f32,
            ascent: formula.ascent * scale,
            paint: vec![Paint::Image {
                width: w as usize,
                height: h as usize,
                image: Arc::new(Raster {
                    width: w as usize,
                    height: h as usize,
                    rgba,
                }),
                x: 0.,
                y: 0.,
            }],
            text: source.to_owned(),
        };
        self.formula_pixels += pixels;
        self.formulas.insert(key, atom.clone());
        Ok(atom)
    }

    fn inline(&mut self, content: &[Inline], width: f32, size: f32) -> Result<Vec<Atom>, String> {
        if content.iter().all(|part| matches!(part, Inline::Text(_))) {
            let spans = content
                .iter()
                .filter_map(|part| match part {
                    Inline::Text(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            return self.text(&spans, width, size);
        }
        // Preserve adjacent styles through Unicode line-break opportunities.
        // Only paragraphs containing formula boxes need this mixed flow path;
        // ordinary paragraphs are shaped together, including bidi and ligatures.
        let mut boxes = Vec::<(Atom, bool)>::new();
        let mut pending = Vec::new();
        for part in content {
            match part {
                Inline::Text(s) => pending.push(s.clone()),
                Inline::Image(uri, alt, placement) => {
                    if let Some(image) = self.images.get(uri).cloned() {
                        let (w, h) = image_size(
                            &image,
                            placement.as_ref(),
                            width,
                            (self.atom_height - 64.).max(1.),
                        );
                        self.text_boxes(&mut pending, width, size, &mut boxes)?;
                        // Pictures are indivisible and fit inside a page/table
                        // cell. Scale down, preserving the whole image and ratio.
                        boxes.push((
                            Atom {
                                height: h as f32,
                                width: w as f32,
                                ascent: h as f32,
                                paint: vec![Paint::Image {
                                    image: image.clone(),
                                    width: w,
                                    height: h,
                                    x: 0.,
                                    y: 0.,
                                }],
                                text: format!("[{alt}]"),
                            },
                            false,
                        ));
                    } else {
                        pending.push(span(format!("[{alt}]"), Mark::default()));
                    }
                }
                Inline::Math(source, mark) => {
                    self.text_boxes(&mut pending, width, size, &mut boxes)?;
                    match self.formula(source, false, width, size, *mark) {
                        Ok(atom) => boxes.push((atom, false)),
                        Err(_) => {
                            pending.push(span(
                                format!("${source}$"),
                                Mark {
                                    code: true,
                                    ..*mark
                                },
                            ));
                            self.text_boxes(&mut pending, width, size, &mut boxes)?;
                        }
                    }
                }
            }
        }
        self.text_boxes(&mut pending, width, size, &mut boxes)?;
        let mut lines = Vec::new();
        let mut line = Vec::new();
        let mut used = 0.;
        for (atom, hard_break) in boxes {
            if !line.is_empty() && used + atom.width > width + 0.1 {
                lines.push(join_line(std::mem::take(&mut line), size));
                used = 0.;
            }
            used += atom.width;
            line.push(atom);
            if hard_break {
                lines.push(join_line(std::mem::take(&mut line), size));
                used = 0.;
            }
        }
        if !line.is_empty() {
            lines.push(join_line(line, size));
        }
        if height(&lines) > self.max_height {
            return Err(too_large());
        }
        Ok(lines)
    }

    fn text_boxes(
        &mut self,
        pending: &mut Vec<Span>,
        width: f32,
        size: f32,
        boxes: &mut Vec<(Atom, bool)>,
    ) -> Result<(), String> {
        let text: String = pending.iter().map(|s| s.text.as_str()).collect();
        let mut start = 0;
        for (end, _) in unicode_linebreak::linebreaks(&text) {
            if end == start {
                continue;
            }
            let token = &text[start..end];
            let hard = token.ends_with('\n');
            let content_end = end - usize::from(hard);
            let mut offset = 0;
            let mut spans = Vec::new();
            for s in pending.iter() {
                let a = start.max(offset);
                let b = content_end.min(offset + s.text.len());
                if a < b {
                    spans.push(span(&s.text[a - offset..b - offset], s.mark));
                }
                offset += s.text.len();
                if offset >= content_end {
                    break;
                }
            }
            let mut atoms = self.text(&spans, width, size)?;
            if atoms.is_empty() {
                atoms.push(Atom {
                    height: (size * 1.45).ceil(),
                    ascent: size,
                    ..Atom::default()
                });
            }
            let last = atoms.len() - 1;
            boxes.extend(
                atoms
                    .into_iter()
                    .enumerate()
                    .map(|(i, atom)| (atom, i != last || hard)),
            );
            start = end;
        }
        pending.clear();
        Ok(())
    }

    pub fn markdown(&mut self, source: &str, width: f32) -> Result<Vec<Atom>, String> {
        let root = markup::for_export(source)?;
        let mut atoms = Vec::new();
        self.block(&root, width, 0., &mut atoms)?;
        self.check(&atoms)?;
        Ok(atoms)
    }

    fn check(&self, atoms: &[Atom]) -> Result<(), String> {
        if atoms.len() > MAX_NODES || height(atoms) > self.max_height {
            return Err(too_large());
        }
        Ok(())
    }

    fn block(
        &mut self,
        node: &ExportNode,
        width: f32,
        indent: f32,
        out: &mut Vec<Atom>,
    ) -> Result<(), String> {
        let available = width - indent;
        if available < 22. || !available.is_finite() {
            return Err(too_large());
        }
        let start = out.len();
        match &node.node {
            Node::Paragraph(_) => {
                let mut content = Vec::new();
                inlines(&node.children, Mark::default(), &mut content);
                out.extend(self.inline(&content, available, 22.)?);
                gap(out, 10.);
            }
            Node::Heading(h) => {
                let mut content = Vec::new();
                inlines(
                    &node.children,
                    Mark {
                        bold: true,
                        ..Mark::default()
                    },
                    &mut content,
                );
                let size =
                    [32., 29., 26., 24., 22., 22.][usize::from(h.depth.saturating_sub(1)).min(5)];
                out.extend(self.inline(&content, available, size)?);
                gap(out, 12.);
            }
            Node::Code(code) => {
                let mut atoms = self.text(
                    &[span(
                        &code.value,
                        Mark {
                            code: true,
                            ..Mark::default()
                        },
                    )],
                    available - 16.,
                    20.,
                )?;
                for atom in &mut atoms {
                    atom.move_x(8.);
                    atom.rect(0., 0., available, atom.height, self.shade);
                }
                out.extend(atoms);
                gap(out, 12.);
            }
            Node::Math(math) => {
                match self.formula(&math.value, true, available, 24., Mark::default()) {
                    Ok(mut atom) => {
                        atom.move_x((available - atom.width) / 2.);
                        out.push(atom);
                    }
                    Err(_) => out.extend(self.text(
                        &[span(
                            format!("$$\n{}\n$$", math.value),
                            Mark {
                                code: true,
                                ..Mark::default()
                            },
                        )],
                        available,
                        20.,
                    )?),
                }
                gap(out, 12.);
            }
            Node::ThematicBreak(_) => {
                let mut atom = Atom {
                    height: 20.,
                    ..Atom::default()
                };
                atom.rect(0., 9., available, 1., self.border);
                out.push(atom);
            }
            Node::Blockquote(_) => {
                for child in &node.children {
                    self.block(child, width, indent + 18., out)?;
                }
                for atom in &mut out[start..] {
                    atom.rect(indent, 0., 3., atom.height, self.border);
                }
                self.check(out)?;
                return Ok(());
            }
            Node::List(list) => {
                for (i, child) in node.children.iter().enumerate() {
                    let marker = match &child.node {
                        Node::ListItem(item) if item.checked.is_some() => {
                            if item.checked == Some(true) {
                                "[x]".into()
                            } else {
                                "[ ]".into()
                            }
                        }
                        _ if list.ordered => {
                            let ordinal = child
                                .ordinal
                                .unwrap_or(i128::from(list.start.unwrap_or(1)) + i as i128);
                            format!("{ordinal}.")
                        }
                        _ => "•".into(),
                    };
                    let markers = self.plain(&marker, available, 20., false)?;
                    if markers.len() != 1 {
                        return Err(too_large());
                    }
                    let marker_width = markers.iter().map(|a| a.width).fold(0., f32::max) + 10.;
                    let item_start = out.len();
                    self.block(child, width, indent + marker_width, out)?;
                    if out.len() == item_start {
                        out.push(Atom {
                            height: 32.,
                            ascent: 22.,
                            ..Atom::default()
                        });
                    }
                    if let Some(mut marker) = markers.into_iter().next() {
                        let first = &mut out[item_start];
                        let dy = (first.ascent - marker.ascent).max(0.);
                        for op in &mut marker.paint {
                            op.move_by(indent, dy);
                        }
                        first.paint.extend(marker.paint);
                        first
                            .text
                            .insert_str(0, &format!("{marker} ", marker = marker.text));
                    }
                }
                self.check(out)?;
                return Ok(());
            }
            Node::Table(table) => {
                if let Some(metadata) = &node.table {
                    out.extend(self.html_table(&node.children, metadata, available)?);
                } else {
                    out.extend(self.table(table, &node.children, available)?);
                }
            }
            Node::Definition(_) => return Ok(()),
            Node::FootnoteDefinition(note) => {
                out.extend(self.plain(&format!("[{}]", note.identifier), available, 18., true)?);
                for child in &node.children {
                    self.block(child, available, 0., out)?;
                }
            }
            _ => {
                if let Some(children) = node.children() {
                    for child in children {
                        self.block(child, width, indent, out)?;
                    }
                    self.check(out)?;
                    return Ok(());
                }
                out.extend(self.plain(&node.node.to_string(), available, 22., false)?);
            }
        }
        for atom in &mut out[start..] {
            atom.move_x(indent);
        }
        self.check(out)
    }

    fn table(
        &mut self,
        table: &markdown::mdast::Table,
        rows: &[ExportNode],
        width: f32,
    ) -> Result<Vec<Atom>, String> {
        let columns = rows
            .iter()
            .filter_map(ExportNode::children)
            .map(Vec::len)
            .max()
            .unwrap_or(0);
        if columns == 0 {
            return Ok(Vec::new());
        }
        let col_width = width / columns as f32;
        if col_width < 30. {
            return Err(crate::i18n::tr(
                "This table needs a wider PNG. Increase the width or export HTML.",
            )
            .into());
        }
        let size = 20_f32.min(col_width - 16.);
        let mut result = Vec::new();
        for (row_index, row) in rows.iter().enumerate() {
            let Some(cells) = row.children() else {
                continue;
            };
            let mut laid_out = Vec::new();
            for cell in cells {
                let mut content = Vec::new();
                if let Some(children) = cell.children() {
                    inlines(
                        children,
                        Mark {
                            bold: row_index == 0,
                            ..Mark::default()
                        },
                        &mut content,
                    );
                }
                laid_out.push(self.inline(&content, col_width - 16., size)?);
            }
            let lines = laid_out.iter().map(Vec::len).max().unwrap_or(1).max(1);
            let mut fragments = Vec::new();
            for line in 0..lines {
                let h = laid_out
                    .iter()
                    .filter_map(|c| c.get(line))
                    .map(|a| a.height)
                    .fold(size * 1.45, f32::max)
                    + 8.;
                let mut atom = Atom {
                    height: h,
                    ..Atom::default()
                };
                if row_index == 0 {
                    atom.rect(0., 0., width, h, self.shade);
                }
                for (column, cell) in laid_out.iter().enumerate() {
                    if let Some(content) = cell.get(line) {
                        let mut content = content.clone();
                        let remaining = (col_width - 16. - content.width).max(0.);
                        let align = match table.align.get(column) {
                            Some(AlignKind::Right) => remaining,
                            Some(AlignKind::Center) => remaining / 2.,
                            _ => 0.,
                        };
                        let x = column as f32 * col_width + 8. + align;
                        for op in &mut content.paint {
                            op.move_by(x, 4.);
                        }
                        atom.paint.extend(content.paint);
                        atom.text.push_str(&content.text);
                        atom.text.push('\t');
                    }
                }
                for column in 0..=columns {
                    atom.paint.push(Paint::Rect {
                        x: (column as f32 * col_width).min(width - 1.),
                        y: 0.,
                        width: 1.,
                        height: h,
                        color: self.border,
                    });
                }
                if line == 0 {
                    atom.paint.push(Paint::Rect {
                        x: 0.,
                        y: 0.,
                        width,
                        height: 1.,
                        color: self.border,
                    });
                }
                if line + 1 == lines {
                    atom.paint.push(Paint::Rect {
                        x: 0.,
                        y: h - 1.,
                        width,
                        height: 1.,
                        color: self.border,
                    });
                }
                fragments.push(atom);
            }
            // Ordinary rows stay together. Very tall rows split only between
            // complete lines/formulas in every column, with no hard crop.
            if height(&fragments) <= self.atom_height {
                result.push(stack(fragments));
            } else {
                result.extend(fragments);
            }
            self.check(&result)?;
        }
        gap(&mut result, 12.);
        Ok(result)
    }
    fn html_table(
        &mut self,
        rows: &[ExportNode],
        metadata: &gpui_component::text::ExportTable,
        width: f32,
    ) -> Result<Vec<Atom>, String> {
        use gpui_component::text::table_grid;
        if rows.len() != metadata.cells.len()
            || rows
                .iter()
                .zip(&metadata.cells)
                .any(|(row, cells)| row.children.len() != cells.len())
        {
            return Err("Native table metadata does not match its cells.".into());
        }
        let grid = table_grid(
            &metadata
                .cells
                .iter()
                .map(|row| row.iter().map(|cell| cell.span).collect())
                .collect::<Vec<_>>(),
            &metadata.group_ends,
        )?;
        if grid.columns == 0 {
            return Ok(Vec::new());
        }
        let col_width = width / grid.columns as f32;
        if col_width < 30. {
            return Err(crate::i18n::tr(
                "This table needs a wider PNG. Increase the width or export HTML.",
            )
            .into());
        }
        let size = 20_f32.min(col_width - 16.);
        let mut laid_out = Vec::new();
        let mut row_bands = vec![1_usize; grid.rows];
        let mut total_lines = 0_usize;
        for placed in &grid.cells {
            let cell = &metadata.cells[placed.row][placed.cell];
            let mut content = Vec::new();
            inlines(
                &rows[placed.row].children[placed.cell].children,
                Mark {
                    bold: cell.header,
                    ..Mark::default()
                },
                &mut content,
            );
            let lines = self.inline(&content, col_width * placed.col_span as f32 - 16., size)?;
            total_lines += lines.len();
            if total_lines > MAX_NODES {
                return Err(too_large());
            }
            if placed.row_span == 1 {
                row_bands[placed.row] = row_bands[placed.row].max(lines.len());
            }
            laid_out.push(lines);
        }
        // Every content line belongs to a common vertical band. A tall image
        // expands that whole band, so pagination never cuts text in a neighbour.
        for (placed, lines) in grid.cells.iter().zip(&laid_out) {
            let range = placed.row..placed.row + placed.row_span;
            let available: usize = row_bands[range.clone()].iter().sum();
            if lines.len() > available {
                row_bands[range.end - 1] += lines.len() - available;
            }
        }
        let mut offsets = vec![0_usize];
        for count in &row_bands {
            offsets.push(offsets.last().unwrap() + count);
        }
        let count = *offsets.last().unwrap();
        if count > MAX_NODES {
            return Err(too_large());
        }
        let mut bands = vec![
            Atom {
                height: size * 1.45 + 8.,
                ..Atom::default()
            };
            count
        ];
        for (placed, lines) in grid.cells.iter().zip(&laid_out) {
            for (index, line) in lines.iter().enumerate() {
                bands[offsets[placed.row] + index].height = bands[offsets[placed.row] + index]
                    .height
                    .max(line.height + 8.);
            }
        }
        if height(&bands) > self.max_height
            || bands.iter().any(|band| band.height > self.atom_height)
        {
            return Err(too_large());
        }
        let mut occupied = vec![false; grid.rows * grid.columns];
        let mut connected_end = (1..=grid.rows).collect::<Vec<_>>();
        for (placed, lines) in grid.cells.iter().zip(laid_out) {
            let cell = &metadata.cells[placed.row][placed.cell];
            let start = offsets[placed.row];
            let end = offsets[placed.row + placed.row_span];
            connected_end[placed.row] = connected_end[placed.row].max(placed.row + placed.row_span);
            for row in placed.row..placed.row + placed.row_span {
                occupied[row * grid.columns + placed.column
                    ..row * grid.columns + placed.column + placed.col_span]
                    .fill(true);
            }
            let x = placed.column as f32 * col_width;
            let w = placed.col_span as f32 * col_width;
            for (offset, band) in bands[start..end].iter_mut().enumerate() {
                if cell.header {
                    band.rect(x, 0., w, band.height, self.shade);
                }
                table_edges(
                    band,
                    x,
                    w,
                    offset == 0,
                    start + offset + 1 == end,
                    self.border,
                );
            }
            for (index, mut line) in lines.into_iter().enumerate() {
                let remaining = (w - 16. - line.width).max(0.);
                let dx = match cell.align {
                    Some(AlignKind::Right) => remaining,
                    Some(AlignKind::Center) => remaining / 2.,
                    _ => 0.,
                };
                for op in &mut line.paint {
                    op.move_by(x + 8. + dx, 4.);
                }
                let band = &mut bands[start + index];
                band.paint.extend(line.paint);
                band.text.push_str(&line.text);
                band.text.push('\t');
            }
        }
        for (slot, used) in occupied.into_iter().enumerate() {
            if used {
                continue;
            }
            let row = slot / grid.columns;
            let x = (slot % grid.columns) as f32 * col_width;
            for index in offsets[row]..offsets[row + 1] {
                table_edges(
                    &mut bands[index],
                    x,
                    col_width,
                    index == offsets[row],
                    index + 1 == offsets[row + 1],
                    self.border,
                );
            }
        }
        // Keep connected merged-row groups whole when they fit. Larger groups
        // split only at the shared bands computed above, including through a
        // rowspan; the cell's content appears exactly once.
        let mut out = Vec::new();
        let mut row = 0;
        while row < grid.rows {
            let mut end = connected_end[row];
            let mut cursor = row + 1;
            while cursor < end {
                end = end.max(connected_end[cursor]);
                cursor += 1;
            }
            let fragments = (offsets[row]..offsets[end])
                .map(|i| std::mem::take(&mut bands[i]))
                .collect::<Vec<_>>();
            if height(&fragments) <= self.atom_height {
                out.push(stack(fragments));
            } else {
                out.extend(fragments);
            }
            row = end;
        }
        gap(&mut out, 12.);
        self.check(&out)?;
        Ok(out)
    }
}

fn table_edges(atom: &mut Atom, x: f32, width: f32, top: bool, bottom: bool, color: Color) {
    for edge in [
        Some((x, 0., 1., atom.height)),
        Some((x + width - 1., 0., 1., atom.height)),
        top.then_some((x, 0., width, 1.)),
        bottom.then_some((x, atom.height - 1., width, 1.)),
    ]
    .into_iter()
    .flatten()
    {
        atom.paint.push(Paint::Rect {
            x: edge.0,
            y: edge.1,
            width: edge.2,
            height: edge.3,
            color,
        });
    }
}

fn gap(atoms: &mut [Atom], amount: f32) {
    if let Some(atom) = atoms.last_mut() {
        atom.height += amount;
    }
}
pub(super) fn stack(atoms: Vec<Atom>) -> Atom {
    let mut result = Atom::default();
    for mut atom in atoms {
        for op in &mut atom.paint {
            op.move_by(0., result.height);
        }
        result.paint.extend(atom.paint);
        result.height += atom.height;
        result.width = result.width.max(atom.width);
        result.text.push_str(&atom.text);
        result.text.push('\n');
    }
    result
}
fn join_line(atoms: Vec<Atom>, size: f32) -> Atom {
    let ascent = atoms.iter().map(|a| a.ascent).fold(size, f32::max);
    let descent = atoms
        .iter()
        .map(|a| a.height - a.ascent)
        .fold(size * 0.45, f32::max);
    let mut result = Atom {
        height: (ascent + descent).ceil(),
        ascent,
        ..Atom::default()
    };
    for mut atom in atoms {
        for op in &mut atom.paint {
            op.move_by(result.width, ascent - atom.ascent);
        }
        result.paint.extend(atom.paint);
        result.width += atom.width;
        result.text.push_str(&atom.text);
    }
    result
}
fn inlines(nodes: &[ExportNode], mark: Mark, out: &mut Vec<Inline>) {
    for node in nodes {
        let next = match &node.node {
            Node::Strong(_) => Mark { bold: true, ..mark },
            Node::Emphasis(_) => Mark {
                italic: true,
                ..mark
            },
            Node::Delete(_) => Mark {
                strike: true,
                ..mark
            },
            Node::Link(_) | Node::LinkReference(_) => Mark { link: true, ..mark },
            _ => mark,
        };
        if let Some(children) = node.children() {
            inlines(children, next, out);
            continue;
        }
        let text = match &node.node {
            Node::InlineMath(math) => {
                out.push(Inline::Math(math.value.clone(), mark));
                continue;
            }
            Node::Text(t) => t.value.replace('\n', " "),
            Node::Break(_) => "\n".into(),
            Node::InlineCode(c) => {
                out.push(Inline::Text(span(&c.value, Mark { code: true, ..mark })));
                continue;
            }
            Node::Image(image) => {
                out.push(Inline::Image(
                    image.url.clone(),
                    image.alt.clone(),
                    node.image,
                ));
                continue;
            }
            Node::ImageReference(image) => format!("[{}]", image.alt),
            Node::FootnoteReference(note) => format!("[{}]", note.identifier),
            _ => node.node.to_string(),
        };
        out.push(Inline::Text(span(text, mark)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout() -> Layout {
        Layout::new(false, 20_000., 800.)
    }
    fn text(atoms: &[Atom]) -> String {
        atoms
            .iter()
            .map(|a| a.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn image_count(atoms: &[Atom]) -> usize {
        atoms
            .iter()
            .flat_map(|a| &a.paint)
            .filter(|p| matches!(p, Paint::Image { .. }))
            .count()
    }

    fn figure_layout() -> Layout {
        let mut layout = layout();
        layout.images.insert(
            "wisp-notebook-attachment:figure".into(),
            Arc::new(Raster {
                width: 80,
                height: 40,
                rgba: [255, 0, 0, 255].repeat(80 * 40),
            }),
        );
        layout
    }

    fn figure_sizes(atoms: &[Atom]) -> Vec<(usize, usize)> {
        atoms
            .iter()
            .flat_map(|a| &a.paint)
            .filter_map(|paint| match paint {
                Paint::Image { width, height, .. } => Some((*width, *height)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn share_html_image_sizes_keep_each_occurrence_and_infer_the_other_axis() {
        let mut layout = figure_layout();
        let src = "wisp-notebook-attachment:figure";
        let source = format!(
            "<div><p><img src='{src}' width='40'></p><p><img src='{src}' height='30'></p><p><img src='{src}' width='50' height='60'></p><p><img src='{src}' width='25%'></p><p><img src='{src}'></p></div>"
        );
        let atoms = layout.markdown(&source, 400.).unwrap();
        assert_eq!(
            figure_sizes(&atoms),
            [(40, 20), (60, 30), (50, 60), (100, 50), (80, 40)]
        );
        assert_eq!(layout.images.len(), 1);
        assert!(!text(&atoms).contains("wisp-share-layout:"));
    }

    #[test]
    fn share_html_image_sizes_resolve_percentages_against_the_current_container() {
        let src = "wisp-notebook-attachment:figure";
        for (width, expected) in [(400., (100, 50)), (160., (40, 20))] {
            let source =
                format!("Before <strong><img src='{src}' width='25%' height='50%'></strong> after");
            let atoms = figure_layout().markdown(&source, width).unwrap();
            assert_eq!(figure_sizes(&atoms), [expected]);
            assert!(text(&atoms).contains("Before") && text(&atoms).contains("after"));
        }
        let table =
            format!("<table><tr><td><img src='{src}' width='50%'></td><td>Text</td></tr></table>");
        let atoms = figure_layout().markdown(&table, 400.).unwrap();
        // Two 200px columns, each with 16px horizontal content padding.
        assert_eq!(figure_sizes(&atoms), [(92, 46)]);
        let list = format!("<ol start='7'><li><img src='{src}' width='100%'></li></ol>");
        let atoms = figure_layout().markdown(&list, 200.).unwrap();
        let (w, h) = figure_sizes(&atoms)[0];
        assert!(w < 200 && w > 140 && w.abs_diff(h * 2) <= 1);
    }

    #[test]
    fn share_html_image_sizes_keep_complete_images_inside_page_and_width_limits() {
        let src = "wisp-notebook-attachment:figure";
        let source = format!("<img src='{src}' width='1000' height='2000'>");
        let mut layout = figure_layout();
        layout.limits(2000., 184.);
        assert_eq!(
            figure_sizes(&layout.markdown(&source, 400.).unwrap()),
            [(60, 120)]
        );
        let source = format!("<img src='{src}' width='1000' height='100'>");
        assert_eq!(
            figure_sizes(&layout.markdown(&source, 200.).unwrap()),
            [(200, 20)]
        );
        let source = format!("<img src='{src}' width='160'>");
        assert_eq!(
            figure_sizes(&layout.markdown(&source, 400.).unwrap()),
            [(160, 80)]
        );
    }

    #[test]
    fn share_html_image_sizes_reject_bad_attributes_and_do_not_leak_between_messages() {
        let src = "wisp-notebook-attachment:figure";
        let mut layout = figure_layout();
        for attr in [
            "width='0'",
            "width='NaN'",
            "width='Infinity'",
            "width='-1'",
            "width='16385'",
            "width='101%'",
            "width='40px'",
            "style='width:4px;height:2px'",
            "height='50%'",
        ] {
            let atoms = layout
                .markdown(&format!("<img src='{src}' {attr}>"), 400.)
                .unwrap();
            assert_eq!(figure_sizes(&atoms), [(80, 40)], "{attr}");
        }
        let source = format!("<img src='{src}' width='10'>");
        assert!(layout.markdown(&source, 10.).is_err());
        assert_eq!(
            figure_sizes(&layout.markdown(&format!("![normal]({src})"), 400.).unwrap()),
            [(80, 40)]
        );
        let missing = layout
            .markdown(
                "<img src='wisp-notebook-attachment:missing' width='100' alt='Missing'>",
                400.,
            )
            .unwrap();
        assert!(figure_sizes(&missing).is_empty() && text(&missing).contains("[Missing]"));
        assert!(!text(&missing).contains("wisp-share-layout:"));
    }

    #[test]
    fn markdown_keeps_heading_styles_lists_tasks_quotes_and_literal_code() {
        let atoms = layout().markdown("# Research heading\n\n**bold** *italic* ~~removed~~ [source](https://example.com) `code`\n\n3. First result\n4. Second result\n\n- [x] Done\n- [ ] Pending\n\n> Quoted evidence\n\n```rust\n# literal **code**\n```", 600.).unwrap();
        let visible = text(&atoms);
        for expected in [
            "Research heading",
            "bold italic removed source code",
            "3. First result",
            "4. Second result",
            "[x] Done",
            "[ ] Pending",
            "Quoted evidence",
            "# literal **code**",
        ] {
            assert!(visible.contains(expected), "missing {expected}: {visible}");
        }
        assert!(!visible.contains("https://") && !visible.contains("```"));
        let glyphs: Vec<_> = atoms
            .iter()
            .flat_map(|a| &a.paint)
            .filter_map(|p| match p {
                Paint::Glyph { glyph, .. } => Some(glyph),
                _ => None,
            })
            .collect();
        assert!(glyphs.iter().any(|g| g.font_size == 32.));
        assert!(glyphs.iter().any(|g| g.metadata & STRIKE != 0));
        assert!(glyphs.iter().any(|g| g.metadata & LINK != 0));
        assert!(glyphs.iter().any(|g| g.metadata & CODE != 0));
        assert!(
            atoms
                .iter()
                .flat_map(|a| &a.paint)
                .any(|p| matches!(p, Paint::Rect { width, .. } if *width == 3.))
        );
    }

    #[test]
    fn native_inline_and_display_formulas_are_pixels_with_a_shared_baseline() {
        let atoms = layout()
            .markdown(
                "Before $\\frac{x^2}{y}$ after.\n\n$$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n$$",
                600.,
            )
            .unwrap();
        assert_eq!(image_count(&atoms), 2);
        let mixed = atoms.iter().find(|a| a.text.contains("Before")).unwrap();
        assert!(mixed.text.contains("after."));
        assert!(mixed.paint.iter().any(|p| matches!(p, Paint::Glyph { .. })));
        assert!(mixed.paint.iter().any(|p| matches!(p, Paint::Image { .. })));
        for atom in &atoms {
            for op in &atom.paint {
                if let Paint::Image { image, y, .. } = op {
                    assert!(*y >= 0. && *y + image.height as f32 <= atom.height + 0.1);
                    assert!(image.rgba.chunks_exact(4).any(|p| p[3] > 0));
                }
            }
        }
    }

    #[test]
    fn tex_delimiters_skip_code_and_invalid_math_stays_readable() {
        let atoms = layout()
            .markdown(
                r"Inline \(x^2\), `\(literal\)`, $\unsupportedcommand{x}$.",
                650.,
            )
            .unwrap();
        assert_eq!(image_count(&atoms), 1);
        let visible = text(&atoms);
        assert!(
            visible.contains(r"\(literal\)") && visible.contains(r"$\unsupportedcommand{x}$"),
            "{visible}"
        );
        let fenced = layout().markdown("```\n\\[not math\\]\n```", 400.).unwrap();
        assert_eq!(image_count(&fenced), 0);
        assert!(text(&fenced).contains(r"\[not math\]"));
    }

    #[test]
    fn narrow_tables_keep_every_cell_and_split_tall_rows_at_complete_lines() {
        let value = "long cell words ".repeat(35) + "FINAL_CELL";
        let source = format!(
            "| Left | Right |\n| :--- | ---: |\n| {value} | $x^2$ |\n| END_LEFT | END_RIGHT |"
        );
        let mut engine = Layout::new(false, 20_000., 200.);
        let atoms = engine.markdown(&source, 320.).unwrap();
        let visible = text(&atoms);
        for expected in ["Left", "Right", "FINAL_CELL", "END_LEFT", "END_RIGHT"] {
            assert!(visible.contains(expected), "{visible}");
        }
        assert_eq!(image_count(&atoms), 1);
        assert!(atoms.len() > 5);
        assert!(atoms.iter().all(|a| a.height <= 200.));
        assert!(
            atoms
                .iter()
                .flat_map(|a| &a.paint)
                .any(|p| matches!(p, Paint::Rect { x, width, .. } if *width == 1. && *x == 160.))
        );
    }

    #[test]
    fn too_many_table_columns_and_deep_markup_fail_explicitly() {
        let table = "|a|b|c|d|e|f|g|h|i|\n|-|-|-|-|-|-|-|-|-|\n|1|2|3|4|5|6|7|8|9|";
        let err = layout().markdown(table, 240.).err().unwrap();
        assert_eq!(
            err,
            crate::i18n::tr("This table needs a wider PNG. Increase the width or export HTML.")
        );
        assert!(
            layout()
                .markdown(&("> ".repeat(140) + "nested"), 700.)
                .is_err()
        );
    }

    #[test]
    fn tables_and_math_keep_their_content_in_dark_theme() {
        let mut engine = Layout::new(true, 20_000., 800.);
        let atoms = engine
            .markdown(
                "| value | result |\n|---|---|\n| $\\sqrt{x}$ | **positive** |",
                500.,
            )
            .unwrap();
        assert!(text(&atoms).contains("positive"));
        let image = atoms
            .iter()
            .flat_map(|a| &a.paint)
            .find_map(|p| match p {
                Paint::Image { image, .. } => Some(image),
                _ => None,
            })
            .unwrap();
        assert!(
            image
                .rgba
                .chunks_exact(4)
                .any(|p| p[0] > 200 && p[1] > 200 && p[2] > 200 && p[3] > 200)
        );
    }

    #[test]
    fn ordinary_cjk_and_rtl_are_shaped_as_paragraphs_with_the_tail_intact() {
        let input = "中文结果，下一项。 שלום עולם مرحبا بالعالم ".repeat(20) + "FINAL_TAIL";
        let atoms = layout().plain(&input, 240., 22., false).unwrap();
        assert!(text(&atoms).contains("FINAL_TAIL"));
        assert!(atoms.len() > 10);
        assert!(atoms.iter().all(|a| a.width <= 240.5));
        assert!(
            atoms
                .iter()
                .flat_map(|a| &a.paint)
                .any(|p| matches!(p, Paint::Glyph { glyph, .. } if glyph.level.is_rtl()))
        );
    }

    #[test]
    fn shaped_lines_reserve_the_ink_of_fallback_fonts_and_combining_marks() {
        let mut engine = layout();
        let atoms = engine
            .plain("Ág A\u{0308}\u{0301} 中文 🧬\nשלום مرحبا", 300., 22., false)
            .unwrap();
        let mut cache = cosmic_text::SwashCache::new();
        let mut pixels = 0;
        for atom in &atoms {
            for op in &atom.paint {
                if let Paint::Glyph { glyph, x, baseline } = op {
                    let physical = glyph.physical((*x, *baseline), 1.);
                    cache.with_pixels(
                        &mut engine.fonts,
                        physical.cache_key,
                        engine.ink,
                        |_, y, color| {
                            if color.a() > 0 {
                                pixels += 1;
                                let y = physical.y + y;
                                assert!(
                                    y >= 0 && (y as f32) < atom.height,
                                    "glyph outside its page atom: {y} / {}",
                                    atom.height
                                );
                            }
                        },
                    );
                }
            }
        }
        assert!(pixels > 0);
    }

    #[test]
    fn deeply_indented_formulas_fail_before_drawing_outside_the_content_width() {
        let source = "> ".repeat(20) + "$$\nx^2\n$$";
        assert!(layout().markdown(&source, 240.).is_err());
        let source = "> ".repeat(20) + "---";
        assert!(layout().markdown(&source, 240.).is_err());
    }

    #[test]
    fn share_html_table_keeps_each_cell_alignment_and_merged_image_width() {
        let src = "wisp-notebook-attachment:figure";
        let source = format!(
            "<table><tbody align='center'><tr><td align='left'><img src='{src}' width='20' height='10'></td><td><img src='{src}' width='20' height='10'></td><td align='right'><img src='{src}' width='20' height='10'></td></tr><tr><td colspan='2'><img src='{src}' width='50%'></td><td>End</td></tr></tbody></table>"
        );
        let atoms = figure_layout().markdown(&source, 300.).unwrap();
        let pictures = atoms
            .iter()
            .flat_map(|a| &a.paint)
            .filter_map(|op| match op {
                Paint::Image {
                    x, width, height, ..
                } => Some((*x, *width, *height)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            pictures,
            [(8., 20, 10), (140., 20, 10), (272., 20, 10), (54., 92, 46)]
        );
    }

    #[test]
    fn share_html_table_merged_cells_keep_contents_and_no_false_internal_borders() {
        let atoms = layout().markdown("<table><tr><td rowspan='2'>AnchorA</td><td colspan='2'>WideB</td></tr><tr><td>LowerC</td><td>LowerD</td></tr></table>", 600.).unwrap();
        assert_eq!(atoms.len(), 1);
        let visible = text(&atoms);
        for value in ["AnchorA", "WideB", "LowerC", "LowerD"] {
            assert_eq!(visible.matches(value).count(), 1);
        }
        let left_edges = atoms
            .iter()
            .flat_map(|a| &a.paint)
            .filter_map(|op| match op {
                Paint::Rect {
                    x,
                    y,
                    width,
                    height,
                    ..
                } if *x == 0. && *width == 200. && *height == 1. => Some(*y),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(left_edges.len(), 2); // Only top/bottom; no rule through rowspan.
        assert_eq!(left_edges[0], 0.);
        assert!(left_edges[1] > 60.);
    }

    #[test]
    fn share_html_table_spanned_rows_split_only_between_complete_lines() {
        let lines = (0..18).map(|i| format!("LINE{i:02}")).collect::<Vec<_>>();
        let source = format!(
            "<table><tr><td rowspan='2'>{}</td><td>First</td></tr><tr><td>Last</td></tr></table>",
            lines.join("<br>")
        );
        let mut engine = layout();
        engine.limits(20_000., 160.);
        let atoms = engine.markdown(&source, 400.).unwrap();
        assert!(atoms.len() > 10 && atoms.iter().all(|a| a.height <= 160.));
        let visible = text(&atoms);
        for line in lines {
            assert_eq!(visible.matches(&line).count(), 1, "{line}");
        }
        assert_eq!(visible.matches("First").count(), 1);
        assert_eq!(visible.matches("Last").count(), 1);
    }

    #[test]
    fn share_html_table_rejects_overlap_expansion_and_unusable_widths() {
        for source in [
            "<table><tr><td colspan='257'>Keep</td></tr></table>",
            "<table><tr><td>A</td><td rowspan='2'>B</td></tr><tr><td colspan='2'>C</td></tr></table>",
            "<table><tr><td rowspan='1001'>Keep</td></tr></table>",
        ] {
            assert!(layout().markdown(source, 600.).is_err());
        }
        assert!(
            layout()
                .markdown("<table><tr><td>A</td><td>B</td></tr></table>", 40.)
                .is_err()
        );
    }
}

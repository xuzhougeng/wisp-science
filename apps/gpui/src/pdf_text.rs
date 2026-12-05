//! A bounded text layer from the same interpreter and page transform as the
//! native raster. No browser, OCR, network fonts, or second file read.
use hayro::hayro_interpret::{
    self as pdf, Device, DrawMode, DrawProps, TransformExt,
    font::{Glyph, GlyphRun},
    hayro_cmap::{BfString, WritingMode},
    kurbo::{BezPath, Point, Rect, Shape},
};
use std::ops::Range;

const MAX_GLYPHS: usize = 100_000;
const MAX_TEXT: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Letter {
    pub text: String,
    /// Fractions of the cropped, rotated page, with top-left origin.
    pub bounds: [f64; 4],
    origin: Point,
    advance: Point,
    axis: (f64, f64),
    em: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub letters: Vec<Letter>,
    pub incomplete: bool,
    aspect: f64,
}
impl Default for Page {
    fn default() -> Self {
        Self {
            letters: Vec::new(),
            incomplete: false,
            aspect: 1.,
        }
    }
}
impl Page {
    pub fn hit(&self, x: f64, y: f64, nearest: bool) -> Option<usize> {
        self.letters
            .iter()
            .enumerate()
            .filter_map(|(index, letter)| {
                let [left, top, right, bottom] = letter.bounds;
                let dx = (left - x).max(0.).max(x - right);
                let dy = (top - y).max(0.).max(y - bottom) * self.aspect;
                (nearest || (dx == 0. && dy == 0.)).then_some((index, dx * dx + dy * dy))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    pub fn text(&self, range: Range<usize>) -> String {
        let mut text = String::new();
        let mut previous: Option<&Letter> = None;
        for letter in self.letters.get(range).unwrap_or_default() {
            if let Some(before) = previous {
                let delta = letter.origin - before.advance;
                let (ax, ay) = before.axis;
                let across = delta.x * -ay + delta.y * ax;
                let along = delta.x * ax + delta.y * ay;
                let em = before.em.max(letter.em).max(0.001);
                if across.abs() > em * 0.55
                    || along < -em * 0.65
                    || ax * letter.axis.0 + ay * letter.axis.1 < 0.5
                {
                    if !text.ends_with('\n') {
                        text.push('\n');
                    }
                } else if along > em * 0.18
                    && !text.ends_with(char::is_whitespace)
                    && !letter.text.starts_with(char::is_whitespace)
                {
                    text.push(' ');
                }
            }
            text.push_str(&letter.text);
            previous = Some(letter);
        }
        text.trim().to_owned()
    }
}

/// Caret endpoints are glyph indices; a ToUnicode ligature stays intact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub page: usize,
    pub letter: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Mark,
    pub head: Mark,
}
impl Selection {
    pub fn range(self, page: usize, len: usize) -> Range<usize> {
        let (a, b) = if (self.anchor.page, self.anchor.letter) <= (self.head.page, self.head.letter)
        {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        };
        if page < a.page || page > b.page {
            return 0..0;
        }
        let start = if page == a.page { a.letter.min(len) } else { 0 };
        let end = if page == b.page {
            b.letter.saturating_add(1).min(len)
        } else {
            len
        };
        start..end
    }
}

pub fn extract<'a>(
    page: &'a pdf::hayro_syntax::page::Page<'a>,
    cache: &pdf::InterpreterCache<'a>,
    settings: &pdf::InterpreterSettings,
) -> Page {
    let (width, height) = page.render_dimensions();
    let target = Rect::new(0., 0., width as f64, height as f64);
    let mut context = pdf::Context::new(
        page.initial_transform(true).to_kurbo(),
        target,
        cache,
        page.xref(),
        settings.clone(),
    );
    let mut device = Collector {
        page: Page {
            aspect: height as f64 / width.max(1.) as f64,
            ..Page::default()
        },
        width: width as f64,
        height: height as f64,
        clips: vec![target],
        bytes: 0,
    };
    pdf::interpret_page(page, &mut context, &mut device);
    device.page
}

struct Collector {
    page: Page,
    width: f64,
    height: f64,
    clips: Vec<Rect>,
    bytes: usize,
}
impl Collector {
    fn append(&mut self, letters: Vec<Letter>) {
        // Fill-and-stroke PDF text is emitted twice by the interpreter.
        if !letters.is_empty() && self.page.letters.ends_with(&letters) {
            return;
        }
        for letter in letters {
            if self.page.letters.len() >= MAX_GLYPHS || self.bytes + letter.text.len() > MAX_TEXT {
                self.page.incomplete = true;
                break;
            }
            self.bytes += letter.text.len();
            self.page.letters.push(letter);
        }
    }
}
impl<'a> Device<'a> for Collector {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, clip: &pdf::ClipPath) {
        // Bounding boxes are conservative for non-rectangular clipping paths.
        let bounds = clip.path.bounding_box();
        self.clips
            .push(self.clips.last().unwrap().intersect(bounds));
    }
    fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }
    fn push_transparency_group(&mut self, _: f32, _: Option<pdf::SoftMask<'a>>, _: pdf::BlendMode) {
    }
    fn pop_transparency_group(&mut self) {}
    fn draw_image(&mut self, _: pdf::Image<'a, '_>, _: pdf::ImageDrawProps<'a>) {}
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        let mut letters = Vec::new();
        let mut bytes = 0;
        for glyph in run.glyphs() {
            if letters.len() >= MAX_GLYPHS || bytes >= MAX_TEXT {
                self.page.incomplete = true;
                break;
            }
            let text = match glyph.as_unicode() {
                Some(BfString::Char(ch)) => ch.to_string(),
                Some(BfString::String(text)) => text,
                None => {
                    self.page.incomplete = true;
                    "\u{fffd}".into()
                }
            };
            if text.is_empty() {
                continue;
            }
            if bytes + text.len() > MAX_TEXT {
                self.page.incomplete = true;
                break;
            }
            let (advance, outline) = match &**glyph {
                Glyph::Outline(g) => (g.advance_width(), Some(g.outline().bounding_box())),
                Glyph::Type3(g) => (g.advance_width(), None),
            };
            let advance = advance.filter(|w| w.is_finite() && *w > 0.).unwrap_or(500.) as f64;
            let vertical = matches!(run.writing_mode(), WritingMode::Vertical);
            let cell = if vertical {
                Rect::new(-500., -1000., 500., 0.)
            } else {
                Rect::new(0., -200., advance, 800.)
            };
            let cell = outline
                .filter(|r| r.area() > 0.)
                .map_or(cell, |r| cell.union(r));
            let transform = props.transform * glyph.transform();
            let bounds = transform
                .transform_rect_bbox(cell)
                .intersect(*self.clips.last().unwrap());
            if ![bounds.x0, bounds.y0, bounds.x1, bounds.y1]
                .iter()
                .all(|v| v.is_finite())
                || bounds.width() <= 0.
                || bounds.height() <= 0.
            {
                continue;
            }
            let origin = transform * Point::ORIGIN;
            let end = transform
                * if vertical {
                    Point::new(0., -1000.)
                } else {
                    Point::new(advance, 0.)
                };
            let direction = transform
                * if vertical {
                    Point::new(0., -1000.)
                } else {
                    Point::new(1000., 0.)
                };
            let direction = direction - origin;
            let em = direction.hypot();
            if !em.is_finite() || em < 0.001 {
                continue;
            }
            bytes += text.len();
            letters.push(Letter {
                text,
                bounds: [
                    bounds.x0 / self.width,
                    bounds.y0 / self.height,
                    bounds.x1 / self.width,
                    bounds.y1 / self.height,
                ],
                origin,
                advance: end,
                axis: (direction.x / em, direction.y / em),
                em,
            });
        }
        self.append(letters);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn document(content: &str, extra: &str, unicode: bool) -> Arc<Vec<u8>> {
        let cmap = "begincmap 1 begincodespacerange <00> <FF> endcodespacerange 4 beginbfchar <41> <03B1> <42> <00660069> <43> <D83DDE00> <44> <4E2D> endbfchar endcmap";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] {extra} /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            ),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding {} >>",
                if unicode { "/ToUnicode 6 0 R" } else { "" }
            ),
            format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        ];
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
        }
        let xref = bytes.len();
        bytes.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            bytes.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        bytes.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        Arc::new(bytes)
    }

    fn layer(content: &str, extra: &str, unicode: bool) -> Page {
        let pdf = pdf::hayro_syntax::Pdf::new(document(content, extra, unicode)).unwrap();
        extract(
            &pdf.pages()[0],
            &pdf::InterpreterCache::new(),
            &pdf::InterpreterSettings::default(),
        )
    }

    #[test]
    fn unicode_ligatures_and_invisible_ocr_text_use_the_raster_coordinates() {
        let bytes = document("BT /F1 14 Tf 3 Tr 1 0 0 1 20 140 Tm (ABCD) Tj ET", "", true);
        let drawn = crate::pdf_pages::draw(bytes, 0, 1, 1.5).unwrap();
        assert_eq!(
            crate::pdf_pages::png_size(&drawn.pages[0]),
            Some((300, 300))
        );
        let page = &drawn.text[0];
        assert!(!page.incomplete);
        assert_eq!(page.letters.len(), 4);
        assert_eq!(page.text(0..4), "αfi😀中");
        assert_eq!(page.text(1..2), "fi");
        let first = &page.letters[0];
        assert!((first.bounds[0] - 0.1).abs() < 0.001);
        assert!(first.bounds[1] > 0.2 && first.bounds[1] < 0.3);
        assert_eq!(page.hit(0.11, 0.28, false), Some(0));
        assert_eq!(page.hit(0.95, 0.95, false), None);
        assert_eq!(page.hit(0.95, 0.95, true), Some(3));
    }

    #[test]
    fn fill_and_stroke_do_not_duplicate_text_and_positioned_words_get_separators() {
        let page = layer(
            "BT /F1 14 Tf 2 Tr 20 140 Td (Hello) Tj 45 0 Td (world) Tj -45 -24 Td (Next) Tj ET",
            "",
            false,
        );
        assert_eq!(page.text(0..page.letters.len()), "Hello world\nNext");
        assert_eq!(page.letters.len(), 14);
    }

    #[test]
    fn crop_rotation_and_explicit_clips_exclude_off_page_text() {
        let content = "BT /F1 14 Tf 20 140 Td (A) Tj 140 0 Td (B) Tj ET";
        let unrotated = layer(content, "/CropBox [10 100 100 180]", true);
        let rotated = layer(content, "/CropBox [10 100 100 180] /Rotate 90", true);
        assert_eq!(unrotated.text(0..unrotated.letters.len()), "α");
        assert_eq!(rotated.text(0..rotated.letters.len()), "α");
        let a = unrotated.letters[0].bounds;
        let b = rotated.letters[0].bounds;
        assert!((b[0] - (1. - a[3])).abs() < 0.001);
        assert!((b[1] - a[0]).abs() < 0.001);
        let clipped = layer(&format!("q 10 100 90 80 re W n {content} Q"), "", true);
        assert_eq!(clipped.text(0..clipped.letters.len()), "α");
        assert!(layer("0 0 10 10 re f", "", false).letters.is_empty());
    }

    #[test]
    fn text_bounds_and_unicode_sizes_are_bounded_and_duplicates_do_not_use_the_budget() {
        let page = layer("BT /F1 14 Tf 20 140 Td (A) Tj ET", "", true);
        let mut collector = Collector {
            page: page.clone(),
            width: 200.,
            height: 200.,
            clips: vec![Rect::new(0., 0., 200., 200.)],
            bytes: MAX_TEXT,
        };
        collector.append(page.letters.clone());
        assert!(!collector.page.incomplete);
        let mut different = page.letters[0].clone();
        different.text = "中".into();
        collector.append(vec![different]);
        assert!(collector.page.incomplete);
        assert_eq!(collector.page.letters.len(), 1);
        let mut collector = Collector {
            page: Page {
                letters: vec![page.letters[0].clone(); MAX_GLYPHS],
                incomplete: false,
                ..Page::default()
            },
            width: 200.,
            height: 200.,
            clips: vec![],
            bytes: 0,
        };
        let mut different = page.letters[0].clone();
        different.text = "B".into();
        collector.append(vec![different]);
        assert!(collector.page.incomplete);
        assert_eq!(collector.page.letters.len(), MAX_GLYPHS);
    }

    #[test]
    fn nearest_glyph_uses_the_page_aspect_ratio_after_resize() {
        let mut page = layer("BT /F1 14 Tf 20 140 Td (AB) Tj ET", "", true);
        page.aspect = 5.;
        page.letters[0].bounds = [0.1, 0.1, 0.2, 0.11];
        page.letters[1].bounds = [0.3, 0.12, 0.4, 0.13];
        // In a tall page, the second glyph is closer in display pixels even
        // though it is further away if normalized x/y fractions are compared.
        assert_eq!(page.hit(0.21, 0.13, true), Some(1));
        assert_eq!(page.hit(0.21, 0.13, false), None);
    }

    #[test]
    fn reversed_multi_page_selections_preserve_partial_endpoints_and_ligatures() {
        let page = layer("BT /F1 14 Tf 20 140 Td (ABCD) Tj ET", "", true);
        let forward = Selection {
            anchor: Mark { page: 1, letter: 1 },
            head: Mark { page: 3, letter: 2 },
        };
        let backward = Selection {
            anchor: forward.head,
            head: forward.anchor,
        };
        for selection in [forward, backward] {
            assert_eq!(selection.range(0, 4), 0..0);
            assert_eq!(selection.range(1, 4), 1..4);
            assert_eq!(selection.range(2, 4), 0..4);
            assert_eq!(selection.range(3, 4), 0..3);
            assert_eq!(selection.range(4, 4), 0..0);
            assert_eq!(page.text(selection.range(1, 4)), "fi😀中");
        }
        assert_eq!(forward.range(2, 0), 0..0);
        assert_eq!(
            Selection {
                anchor: Mark {
                    page: 0,
                    letter: usize::MAX
                },
                head: Mark {
                    page: 0,
                    letter: usize::MAX
                }
            }
            .range(0, 4),
            4..4
        );
    }
}

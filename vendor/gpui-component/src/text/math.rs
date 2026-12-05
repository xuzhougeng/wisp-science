//! Native LaTeX boxes and baseline-aligned text flow. No HTML, scripts or WebView.
use super::{
    inline::{InlineState, point_in_text_selection},
    node::{ImageNode, InlineNode, LinkMark, NodeContext, Paragraph, TextMark},
    text_view::LinkHandler,
};
use crate::{ActiveTheme, global_state::GlobalState};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, Hsla, Image,
    ImageFormat, InspectorElementId, LayoutId, Pixels, Point, Rgba, SharedString, Size, Style,
    Window, div, fill, img, point, prelude::*, px, size,
};
use ratex_types::{color::Color, math_style::MathStyle};
use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

const EM: f64 = 64.;
const PAD: f64 = 2.;
// Identifies inherited foreground in the SVG template, keeping explicit TeX
// colours intact when the window theme changes.
const FOREGROUND: Color = Color::new(1. / 255., 2. / 255., 3. / 255., 1.);

#[derive(Debug)]
pub(super) struct Formula {
    pub source: SharedString,
    pub display: bool,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    svg: String,
    image: Mutex<Option<(u32, Arc<Image>)>>,
}

/// An outlined, self-contained formula for native CPU export. Geometry is in
/// em units, including the same padding as the on-screen formula. No App or
/// Window is required and unsupported expressions use the same validation.
pub struct MathSvg {
    pub svg: String,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
}

pub fn math_svg(source: &str, display: bool, ink: [u8; 3]) -> Result<MathSvg, String> {
    let formula = Formula::parse(source, display)?;
    let [r, g, b] = ink;
    Ok(MathSvg {
        svg: formula
            .svg
            .replace("rgb(1,2,3)", &format!("rgb({r},{g},{b})")),
        width: formula.width,
        ascent: formula.ascent,
        descent: formula.descent,
    })
}

impl PartialEq for Formula {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.display == other.display
    }
}

impl Formula {
    pub fn parse(source: &str, display: bool) -> Result<Arc<Self>, String> {
        if source.len() > 16_384 {
            return Err("Formula exceeds the native rendering limit".into());
        }
        let ast = ratex_parser::parser::parse(source).map_err(|e| e.to_string())?;
        let options = ratex_layout::LayoutOptions::default()
            .with_style(if display {
                MathStyle::Display
            } else {
                MathStyle::Text
            })
            .with_color(FOREGROUND);
        let layout = ratex_layout::layout(&ast, &options);
        ratex_layout::validate_layout(&layout)?;
        let width = layout.width * EM + 2. * PAD;
        let height = (layout.height + layout.depth) * EM + 2. * PAD;
        if !width.is_finite()
            || !height.is_finite()
            || width <= 0.
            || height <= 0.
            || width > 16_384.
            || height > 16_384.
            || width * height > 16_777_216.
        {
            return Err("Formula exceeds the native rendering limit".into());
        }
        let svg = ratex_svg::render_to_svg_with_color_syntax(
            &ratex_layout::to_display_list(&layout),
            &ratex_svg::SvgOptions {
                font_size: EM,
                padding: PAD,
                stroke_width: 1.5,
                embed_glyphs: true,
                font_dir: String::new(),
            },
            ratex_svg::SvgColorSyntax::Rgb,
        );
        // Every glyph must be contained in the image. Never fall back to a
        // browser font, external image URL, or an executable SVG resource.
        if [
            "<text",
            "<script",
            "<foreignObject",
            "<image",
            "href=",
            "url(",
        ]
        .iter()
        .any(|marker| svg.contains(marker))
        {
            return Err("Formula contains a glyph unavailable to the native renderer".into());
        }
        Ok(Arc::new(Self {
            source: source.to_owned().into(),
            display,
            width: (width / EM) as f32,
            ascent: (layout.height + PAD / EM) as f32,
            descent: (layout.depth + PAD / EM) as f32,
            svg,
            image: Mutex::new(None),
        }))
    }

    fn image(&self, color: Hsla) -> Arc<Image> {
        let rgba: Rgba = color.into();
        let key = u32::from(rgba);
        let mut cached = self.image.lock().unwrap();
        if let Some((old, image)) = &*cached
            && *old == key
        {
            return image.clone();
        }
        let color = format!(
            "rgba({},{},{},{})",
            (rgba.r * 255.).round() as u8,
            (rgba.g * 255.).round() as u8,
            (rgba.b * 255.).round() as u8,
            rgba.a
        );
        let svg = self.svg.replace("rgb(1,2,3)", &color);
        let image = Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()));
        *cached = Some((key, image.clone()));
        image
    }
}

#[derive(Debug, Clone)]
pub(super) struct FlowRun {
    pub text: SharedString,
    marks: Vec<(Range<usize>, TextMark)>,
    pub formula: Option<Arc<Formula>>,
    pub image: Option<ImageNode>,
    pub state: Arc<Mutex<InlineState>>,
    pub hard_break: bool,
}

/// Preserve styles across line-break opportunities, including CJK and text
/// split by Markdown emphasis. Formula boxes remain indivisible.
pub(super) fn flow_runs(children: &[InlineNode]) -> Vec<FlowRun> {
    let mut result = Vec::new();
    let mut text = String::new();
    let mut marks = Vec::new();
    let flush = |text: &mut String,
                 marks: &mut Vec<(Range<usize>, TextMark)>,
                 result: &mut Vec<FlowRun>| {
        let mut start = 0;
        for (end, _) in unicode_linebreak::linebreaks(text) {
            if end == start {
                continue;
            }
            let token = &text[start..end];
            let marks = marks
                .iter()
                .filter_map(|(range, mark)| {
                    let from = range.start.max(start);
                    let to = range.end.min(end);
                    (from < to).then(|| ((from - start)..(to - start), mark.clone()))
                })
                .collect();
            result.push(FlowRun {
                text: token.to_owned().into(),
                marks,
                formula: None,
                image: None,
                state: Arc::new(Mutex::new(InlineState::default())),
                hard_break: token.ends_with('\n'),
            });
            start = end;
        }
        text.clear();
        marks.clear();
    };
    for child in children {
        if child.formula.is_some() || child.image.is_some() {
            flush(&mut text, &mut marks, &mut result);
            result.push(FlowRun {
                text: child.text.clone(),
                marks: child.marks.clone(),
                formula: child.formula.clone(),
                image: child.image.clone(),
                state: child.state.clone(),
                hard_break: false,
            });
        } else {
            let start = text.len();
            text.push_str(&child.text);
            marks.extend(
                child.marks.iter().map(|(range, mark)| {
                    ((range.start + start)..(range.end + start), mark.clone())
                }),
            );
        }
    }
    flush(&mut text, &mut marks, &mut result);
    result
}

#[derive(Clone, Copy, Debug)]
struct Metrics {
    width: f32,
    ascent: f32,
    descent: f32,
    break_after: bool,
}

/// Lay each line around its tallest ascent and descent. A tall fraction only
/// increases the height of its own line, and narrow widths keep boxes intact.
fn arrange(metrics: &[Metrics], width: f32, centered: bool) -> (Vec<Point<Pixels>>, Size<Pixels>) {
    let mut positions = vec![Point::default(); metrics.len()];
    let mut start = 0;
    let mut y = 0.;
    let mut used: f32 = 0.;
    while start < metrics.len() {
        let mut end = start;
        let mut line_width = 0.;
        let mut ascent: f32 = 0.;
        let mut descent: f32 = 0.;
        while end < metrics.len() {
            let m = metrics[end];
            if end > start && line_width + m.width > width {
                break;
            }
            line_width += m.width;
            ascent = ascent.max(m.ascent);
            descent = descent.max(m.descent);
            end += 1;
            if m.break_after {
                break;
            }
        }
        let mut x = if centered {
            ((width - line_width) / 2.).max(0.)
        } else {
            0.
        };
        for i in start..end {
            positions[i] = point(px(x), px(y + ascent - metrics[i].ascent));
            x += metrics[i].width;
        }
        used = used.max(line_width);
        y += ascent + descent;
        start = end;
    }
    (positions, size(px(used), px(y)))
}

pub(super) struct MathFlow {
    runs: Arc<Vec<FlowRun>>,
    node_cx: NodeContext,
}

impl IntoElement for MathFlow {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl MathFlow {
    pub fn new(runs: Arc<Vec<FlowRun>>, node_cx: &NodeContext) -> Self {
        Self {
            runs,
            node_cx: node_cx.clone(),
        }
    }
}

pub(super) struct FlowLayout {
    children: Vec<AnyElement>,
    metrics: Vec<Metrics>,
    centered: bool,
}

impl Element for MathFlow {
    type RequestLayoutState = FlowLayout;
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        Some("native-math-flow".into())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, FlowLayout) {
        let style = window.text_style();
        let em = style.font_size.to_pixels(window.rem_size());
        let height = window.line_height();
        let shaped = window
            .text_system()
            .shape_line("M".into(), em, &[style.to_run(1)], None);
        let ascent = (height - shaped.ascent - shaped.descent) / 2. + shaped.ascent;
        let mut children = Vec::new();
        let mut metrics = Vec::new();
        for (i, run) in self.runs.iter().enumerate() {
            run.state.lock().unwrap().set_text(run.text.clone());
            let child = if let Some(formula) = &run.formula {
                let link = run
                    .marks
                    .iter()
                    .find_map(|(_, mark)| mark.link.clone())
                    .map(|link| {
                        link.identifier
                            .as_ref()
                            .and_then(|id| self.node_cx.link_refs.get(id))
                            .cloned()
                            .unwrap_or(link)
                    });
                MathAtom {
                    formula: formula.clone(),
                    state: run.state.clone(),
                    link,
                    handler: self.node_cx.link_handler.clone(),
                }
                .into_any_element()
            } else {
                let text = run.text.trim_end_matches('\n');
                let marks = run
                    .marks
                    .iter()
                    .filter_map(|(range, mark)| {
                        let end = range.end.min(text.len());
                        (range.start < end).then(|| (range.start..end, mark.clone()))
                    })
                    .collect();
                Paragraph::flow_text(text.to_owned().into(), marks, run.state.clone()).render(
                    &self.node_cx,
                    window,
                    cx,
                )
            };
            let mut child = div().id(i).child(child).into_any_element();
            let measured = child.layout_as_root(
                size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                window,
                cx,
            );
            let (up, down) = run
                .formula
                .as_ref()
                .map(|f| (em * f.ascent, em * f.descent))
                .unwrap_or((ascent, measured.height.max(height) - ascent));
            metrics.push(Metrics {
                width: measured.width.into(),
                ascent: up.into(),
                descent: down.into(),
                break_after: run.hard_break,
            });
            children.push(child);
        }
        let centered =
            self.runs.len() == 1 && self.runs[0].formula.as_ref().is_some_and(|f| f.display);
        let measure = metrics.clone();
        let mut style = Style::default();
        style.min_size.width = px(metrics.iter().map(|m| m.width).fold(0., f32::max)).into();
        let layout = window.request_measured_layout(style, move |known, available, _, _| {
            let width = known
                .width
                .unwrap_or_else(|| match available.width {
                    AvailableSpace::Definite(width) => width,
                    _ => px(measure.iter().map(|m| m.width).sum()),
                })
                .max(px(measure.iter().map(|m| m.width).fold(0., f32::max)));
            let (_, mut measured) = arrange(&measure, width.into(), centered);
            measured.width = width;
            measured
        });
        (
            layout,
            FlowLayout {
                children,
                metrics,
                centered,
            },
        )
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut FlowLayout,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (positions, _) = arrange(&layout.metrics, bounds.size.width.into(), layout.centered);
        for (child, position) in layout.children.iter_mut().zip(positions) {
            child.prepaint_at(bounds.origin + position, window, cx);
        }
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        layout: &mut FlowLayout,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        for child in &mut layout.children {
            child.paint(window, cx);
        }
    }
}

struct MathAtom {
    formula: Arc<Formula>,
    state: Arc<Mutex<InlineState>>,
    link: Option<LinkMark>,
    handler: LinkHandler,
}

impl IntoElement for MathAtom {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for MathAtom {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        Some("formula".into())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let style = window.text_style();
        let em = style.font_size.to_pixels(window.rem_size());
        let mut child = div()
            .id("formula-image")
            .child(
                img(self.formula.image(style.color))
                    .w(em * self.formula.width)
                    .h(em * (self.formula.ascent + self.formula.descent)),
            )
            .when_some(self.link.clone(), |view, link| {
                let handler = self.handler.clone();
                view.cursor_pointer().on_click(move |_, window, cx| {
                    handler.open(&link.url, window, cx);
                })
            })
            .into_any_element();
        let id = child.request_layout(window, cx);
        (id, child)
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        child.prepaint(window, cx);
        if let Some((_, locator)) = &self.state.lock().unwrap().excerpt_locator {
            locator.record(bounds.origin);
        }
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let selected = GlobalState::global(cx)
            .text_view_state()
            .is_some_and(|view| {
                let view = view.read(cx);
                view.is_selectable()
                    && view.has_selection()
                    && point_in_text_selection(
                        bounds.origin,
                        bounds.size.width,
                        &view.selection_bounds(),
                        bounds.size.height,
                    )
            });
        let mut state = self.state.lock().unwrap();
        state.selection = selected.then(|| (0..state.text.len()).into());
        if selected || !state.excerpt_ranges.is_empty() {
            window.paint_quad(fill(
                bounds,
                if selected {
                    cx.theme().selection
                } else {
                    cx.theme().primary.opacity(0.22)
                },
            ));
        }
        drop(state);
        child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{TextViewStyle, format::markdown, node::Node};
    use gpui::rgb;

    fn parse(source: &str) -> Node {
        let style = TextViewStyle::default();
        markdown::parse(
            source,
            &style,
            &mut NodeContext::default(),
            &style.highlight_theme,
        )
        .unwrap()
    }

    #[gpui::test]
    fn native_math_embeds_glyphs_for_scientific_notation(cx: &mut gpui::TestAppContext) {
        let renderer = cx.update(|cx| cx.svg_renderer());
        for source in [
            r"E=mc^2",
            r"\frac{a_i^2}{\sqrt{b}}",
            r"\sum_{i=1}^{n}x_i",
            r"\int_0^\infty e^{-x}\,dx",
            r"\begin{pmatrix}a & b\\c & d\end{pmatrix}",
        ] {
            let formula = Formula::parse(source, true).unwrap_or_else(|e| panic!("{source}: {e}"));
            assert!(formula.svg.contains("<path"), "{source}");
            assert!(!formula.svg.contains("<text"));
            assert!(!formula.svg.contains("href="));
            assert!(formula.width > 0. && formula.ascent > 0.);
            let image = formula.image(rgb(0x18222f).into());
            let raster = image.to_image_data(renderer.clone()).unwrap();
            let bytes = raster.as_bytes(0).unwrap();
            assert!(
                bytes.chunks_exact(4).any(|pixel| pixel[3] > 100),
                "empty formula: {source}"
            );
            if let Ok(directory) = std::env::var("WISP_MATH_PREVIEW_DIR") {
                std::fs::create_dir_all(&directory).unwrap();
                let path = std::path::Path::new(&directory).join(image.id().to_string());
                std::fs::write(path.with_extension("svg"), &image.bytes).unwrap();
                std::fs::write(path.with_extension("rgba"), bytes).unwrap();
                std::fs::write(
                    path.with_extension("size"),
                    format!("{} {}", raster.size(0).width.0, raster.size(0).height.0),
                )
                .unwrap();
            }
        }
        let fraction = Formula::parse(r"\frac{1}{2}", true).unwrap();
        let plain = Formula::parse("x", false).unwrap();
        assert!(fraction.ascent + fraction.descent > plain.ascent + plain.descent);
    }

    #[test]
    fn native_math_theme_changes_keep_explicit_tex_colors() {
        let formula = Formula::parse(r"x + \color{red}{y}", false).unwrap();
        let first = formula.image(rgb(0x112233).into());
        assert!(Arc::ptr_eq(&first, &formula.image(rgb(0x112233).into())));
        let dark = String::from_utf8(first.bytes.clone()).unwrap();
        assert!(dark.contains("rgba(17,34,51,1)"));
        assert!(dark.contains("rgb(255,0,0)"));
        let second = formula.image(rgb(0xffffff).into());
        assert!(!Arc::ptr_eq(&first, &second));
        let light = String::from_utf8(second.bytes.clone()).unwrap();
        assert!(light.contains("rgba(255,255,255,1)"));
        assert!(light.contains("rgb(255,0,0)"));
    }

    #[test]
    fn native_math_invalid_or_excessive_input_keeps_literal_source() {
        for source in [r"\unsupportedNativeWisp{a}", r"\frac{", &"x".repeat(16_385)] {
            let node = InlineNode::formula(source, false);
            assert!(node.formula.is_none());
            assert_eq!(node.text.as_ref(), source);
            assert!(node.marks.iter().any(|(_, mark)| mark.code));
        }
        assert!(Formula::parse(r"\def\a{\a}\a", false).is_err());
    }

    #[test]
    fn native_math_markdown_preserves_nested_styles_links_and_display_delimiters() {
        let source =
            r"**before $x^2$ after** [$y$](https://example.org) [$z$][ref] \(a_i\) $$b^2$$ \[c^2\]";
        let Node::Root { children } = parse(&format!("{source}\n\n[ref]: https://example.org"))
        else {
            panic!()
        };
        let Node::Paragraph(p) = &children[0] else {
            panic!()
        };
        let formulae: Vec<_> = p.children.iter().filter(|c| c.formula.is_some()).collect();
        assert_eq!(formulae.len(), 6);
        assert!(formulae[0].marks.iter().any(|(_, m)| m.bold));
        assert!(formulae[1].marks.iter().any(|(_, m)| m.link.is_some()));
        assert!(
            formulae[2]
                .marks
                .iter()
                .any(|(_, m)| m.link.as_ref().is_some_and(|l| l.identifier.is_some()))
        );
        assert!(!formulae[3].formula.as_ref().unwrap().display);
        assert!(formulae[4].formula.as_ref().unwrap().display);
        assert!(formulae[5].formula.as_ref().unwrap().display);
        assert!(!markdown::plain_text(source).unwrap().contains('$'));
        let Node::Root { children } = parse("$$\n\\frac{1}{2}\n$$") else {
            panic!()
        };
        let Node::Paragraph(p) = &children[0] else {
            panic!()
        };
        assert!(p.children[0].formula.as_ref().unwrap().display);
        let Node::Root { children } = parse("$$\nx\n$$\n\n$$\ny\n$$") else {
            panic!()
        };
        let spans: Vec<_> = children
            .iter()
            .filter_map(|n| match n {
                Node::Paragraph(p) => p.span,
                _ => None,
            })
            .collect();
        assert_eq!(spans.len(), 2);
        assert_ne!(
            spans[0], spans[1],
            "display formulas must not share native scroll state"
        );
    }

    #[test]
    fn native_math_flow_preserves_utf8_marks_images_and_hard_breaks() {
        let Node::Root { children } = parse("**α 中文** $x$ ![plot](plot.png) tail  \nnext")
        else {
            panic!()
        };
        let Node::Paragraph(p) = &children[0] else {
            panic!()
        };
        let runs = flow_runs(&p.children);
        assert_eq!(
            runs.iter().map(|r| r.text.as_ref()).collect::<String>(),
            "α 中文 x  tail\nnext"
        );
        assert_eq!(runs.iter().filter(|r| r.image.is_some()).count(), 1);
        assert_eq!(runs.iter().filter(|r| r.formula.is_some()).count(), 1);
        assert_eq!(runs.iter().filter(|r| r.hard_break).count(), 1);
        for run in runs.iter().filter(|r| r.formula.is_none()) {
            for (range, _) in &run.marks {
                assert!(run.text.get(range.clone()).is_some());
            }
        }
    }

    #[test]
    fn native_math_lines_align_baselines_and_wrap_at_available_width() {
        let text = Metrics {
            width: 30.,
            ascent: 12.,
            descent: 4.,
            break_after: false,
        };
        let fraction = Metrics {
            width: 35.,
            ascent: 24.,
            descent: 14.,
            break_after: false,
        };
        let (wide, size) = arrange(&[text, fraction, text], 100., false);
        assert_eq!(wide[0].y + px(12.), wide[1].y + px(24.));
        assert_eq!(size.height, px(38.));
        let (narrow, size) = arrange(&[text, fraction, text], 60., false);
        assert_eq!(narrow[1].y, px(16.));
        assert_eq!(narrow[2].y, px(54.));
        assert_eq!(size.height, px(70.));
        let (centered, _) = arrange(&[fraction], 100., true);
        assert_eq!(centered[0].x, px(32.5));
        let (breaks, _) = arrange(
            &[
                Metrics {
                    break_after: true,
                    ..text
                },
                text,
            ],
            100.,
            false,
        );
        assert_eq!(breaks[1].y, px(16.));
        let (_, oversized) = arrange(&[fraction], 10., true);
        assert_eq!(oversized.width, px(35.));
    }

    #[gpui::test]
    fn native_math_wide_formula_has_scrollable_overflow(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::init(cx));
        let cx = cx.add_empty_window();
        let scroll = gpui::ScrollHandle::new();
        let runs = Arc::new(flow_runs(&[InlineNode::formula(
            "x + ".repeat(40).trim_end_matches(" + "),
            true,
        )]));
        let locator = crate::text::excerpts::ExcerptLocator::new("x".into());
        runs[0].state.lock().unwrap().excerpt_locator = Some((0, locator.clone()));
        struct ScrollView {
            runs: Arc<Vec<FlowRun>>,
            scroll: gpui::ScrollHandle,
        }
        impl gpui::Render for ScrollView {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .id("math-scroll-test")
                    .w(px(90.))
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .child(MathFlow::new(self.runs.clone(), &NodeContext::default()))
            }
        }
        let view = cx.update(|_, cx| {
            cx.new(|_| ScrollView {
                runs,
                scroll: scroll.clone(),
            })
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.draw(point(px(20.), px(40.)), size(px(90.), px(100.)), |_, _| {
                gpui::AnyView::from(view.clone()).into_any_element()
            });
        };
        draw(cx);
        assert!(scroll.max_offset().width > px(100.));
        let before = locator.position().unwrap();
        scroll.set_offset(point(px(-80.), px(0.)));
        draw(cx);
        let after = locator.position().unwrap();
        assert_eq!(
            before.x - after.x,
            px(80.),
            "native scroll exposes the rest of the formula"
        );
        assert_eq!(before.y, after.y);
    }
}

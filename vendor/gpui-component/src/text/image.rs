//! Flow image sizing shared by the native reader and CPU exports. GPUI's Img
//! still owns loading, the ancestor image cache, animation, links and painting.
use gpui::{
    AbsoluteLength, App, AvailableSpace, Bounds, DefiniteLength, Element, ElementId,
    GlobalElementId, Img, InspectorElementId, IntoElement, LayoutId, Pixels, Size, Stateful, Style,
    Window, px, relative, size,
};

use super::ExportImageSize;

/// Bounded HTML dimensions in a content-height flow. Percentage heights stay
/// auto; one specified axis uses the intrinsic aspect ratio. Both pixel axes
/// define a rectangle, which shrinks proportionally when the width is limited.
#[derive(Clone, Copy, Debug)]
pub struct ImageSizing {
    width: DefiniteLength,
    ratio: Option<f32>,
    relative_height: Option<f32>,
    intrinsic_width: Pixels,
}

impl ImageSizing {
    pub fn new(dimensions: ExportImageSize, intrinsic: Size<Pixels>) -> Self {
        fn valid(length: Option<DefiniteLength>, percent: bool) -> Option<DefiniteLength> {
            match length? {
                DefiniteLength::Absolute(AbsoluteLength::Pixels(n))
                    if f32::from(n).is_finite() && n > px(0.) && n <= px(16_384.) =>
                {
                    Some(n.into())
                }
                DefiniteLength::Fraction(n) if percent && n.is_finite() && n > 0. && n <= 1. => {
                    Some(relative(n))
                }
                _ => None,
            }
        }
        let width = valid(dimensions.width, true);
        let height = valid(dimensions.height, false).map(|n| match n {
            DefiniteLength::Absolute(AbsoluteLength::Pixels(n)) => f32::from(n),
            _ => unreachable!(),
        });
        let iw = f32::from(intrinsic.width);
        let ih = f32::from(intrinsic.height);
        let intrinsic_ratio = (iw.is_finite() && ih.is_finite() && iw > 0. && ih > 0.)
            .then(|| iw / ih)
            .filter(|n| n.is_finite() && *n > 0.);
        let natural_width = match (height, intrinsic_ratio) {
            (Some(h), Some(ratio)) => h * ratio,
            _ if iw.is_finite() && iw > 0. => iw,
            _ => 0.,
        };
        let intrinsic_width = px(if natural_width.is_finite() {
            natural_width
        } else {
            0.
        });
        let width = width.unwrap_or_else(|| intrinsic_width.into());
        let (ratio, relative_height) = match (width, height) {
            (DefiniteLength::Absolute(AbsoluteLength::Pixels(w)), Some(h)) if w > px(0.) => {
                (Some(f32::from(w) / h), None)
            }
            (DefiniteLength::Fraction(_), Some(h)) => (None, Some(h)),
            _ => (intrinsic_ratio, None),
        };
        Self {
            width,
            ratio,
            relative_height,
            intrinsic_width,
        }
    }

    /// Preferred width for the native layout engine. It resolves percentages
    /// against the actual paragraph, list or table-cell content width.
    pub fn width(self) -> DefiniteLength {
        self.width
    }

    /// Height at the already resolved and width-constrained layout size.
    pub fn height_for_width(self, width: Pixels) -> Pixels {
        let w = f32::from(width);
        if !w.is_finite() || w <= 0. {
            return px(0.);
        }
        let height = self.relative_height.unwrap_or_else(|| {
            self.ratio
                .filter(|n| n.is_finite() && *n > 0.)
                .map_or(0., |ratio| w / ratio)
        });
        px(if height.is_finite() { height } else { 0. })
    }

    /// The complete rectangle fitted to a finite content width, for CPU layout.
    pub fn fit_width(self, available: Pixels) -> Size<Pixels> {
        let available = if f32::from(available).is_finite() {
            available.max(px(0.))
        } else {
            px(0.)
        };
        let width = match self.width {
            DefiniteLength::Absolute(AbsoluteLength::Pixels(w)) => w.min(available),
            DefiniteLength::Fraction(fraction) => available * fraction,
            _ => px(0.),
        };
        size(width, self.height_for_width(width))
    }

    fn measure(self, known: Option<Pixels>, available: AvailableSpace) -> Size<Pixels> {
        // Taffy passes the resolved node width here, including for percentages;
        // applying the fraction again would shrink a 50% picture to 25%.
        let width = known.unwrap_or_else(|| match available {
            AvailableSpace::Definite(width) => width,
            _ => match self.width {
                DefiniteLength::Absolute(AbsoluteLength::Pixels(width)) => width,
                _ => self.intrinsic_width,
            },
        });
        size(width, self.height_for_width(width))
    }
}

pub(super) struct FlowImage {
    image: Stateful<Img>,
    dimensions: ExportImageSize,
}
impl FlowImage {
    pub fn new(image: Stateful<Img>, dimensions: ExportImageSize) -> Self {
        Self { image, dimensions }
    }
}
impl IntoElement for FlowImage {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for FlowImage {
    type RequestLayoutState = <Stateful<Img> as Element>::RequestLayoutState;
    type PrepaintState = <Stateful<Img> as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.image.id()
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.image.source_location()
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // Measure the same Img under the active ancestor cache. Never load a
        // second resource or bypass the notebook's attachment-only resolver.
        let (intrinsic_id, state) = self.image.request_layout(id, inspector, window, cx);
        window.compute_layout(
            intrinsic_id,
            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
            cx,
        );
        let sizing = ImageSizing::new(self.dimensions, window.layout_bounds(intrinsic_id).size);
        let mut style = Style::default();
        style.size.width = sizing.width().into();
        style.min_size.width = px(0.).into();
        style.max_size.width = relative(1.).into();
        // Keep height measured: Img fixes auto height before percentage widths
        // and max-width resolve, leaving a stale intrinsic-height placeholder.
        let layout = window.request_measured_layout(style, move |known, available, _, _| {
            sizing.measure(known.width, available.width)
        });
        (layout, state)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.image
            .prepaint(id, inspector, bounds, state, window, cx)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.image
            .paint(id, inspector, bounds, state, prepaint, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fit(
        width: Option<DefiniteLength>,
        height: Option<DefiniteLength>,
        available: f32,
    ) -> (f32, f32) {
        let sizing = ImageSizing::new(ExportImageSize { width, height }, size(px(200.), px(100.)));
        let result = sizing.fit_width(px(available));
        (result.width.into(), result.height.into())
    }
    #[test]
    fn flow_image_preserves_intrinsic_ratio_for_one_axis_and_fits_narrow_cells() {
        assert_eq!(fit(None, None, 500.), (200., 100.));
        assert_eq!(fit(None, None, 80.), (80., 40.));
        assert_eq!(fit(Some(px(300.).into()), None, 500.), (300., 150.));
        assert_eq!(fit(None, Some(px(150.).into()), 500.), (300., 150.));
        assert_eq!(fit(None, Some(px(150.).into()), 80.), (80., 40.));
    }
    #[test]
    fn flow_image_explicit_rectangle_scales_as_one_unit() {
        assert_eq!(
            fit(Some(px(120.).into()), Some(px(90.).into()), 500.),
            (120., 90.)
        );
        assert_eq!(
            fit(Some(px(120.).into()), Some(px(90.).into()), 60.),
            (60., 45.)
        );
        assert_eq!(
            fit(Some(px(400.).into()), Some(px(100.).into()), 80.),
            (80., 20.)
        );
    }
    #[test]
    fn flow_image_layout_uses_resolved_width_once_and_retains_intrinsic_measurement() {
        let sizing = ImageSizing::new(
            ExportImageSize {
                width: Some(relative(0.5)),
                height: None,
            },
            size(px(200.), px(100.)),
        );
        assert_eq!(
            sizing.measure(Some(px(40.)), AvailableSpace::Definite(px(80.))),
            size(px(40.), px(20.))
        );
        assert_eq!(
            sizing.measure(None, AvailableSpace::Definite(px(40.))),
            size(px(40.), px(20.))
        );
        assert_eq!(
            sizing.measure(None, AvailableSpace::MaxContent),
            size(px(200.), px(100.))
        );
        let rectangle = ImageSizing::new(
            ExportImageSize {
                width: Some(px(120.).into()),
                height: Some(px(90.).into()),
            },
            size(px(200.), px(100.)),
        );
        assert_eq!(
            rectangle.measure(Some(px(60.)), AvailableSpace::Definite(px(500.))),
            size(px(60.), px(45.))
        );
    }
    #[test]
    fn flow_image_percent_width_uses_cell_width_and_percent_height_stays_auto() {
        for (available, expected) in [(500., (125., 62.5)), (80., (20., 10.))] {
            assert_eq!(fit(Some(relative(0.25)), None, available), expected);
            assert_eq!(
                fit(Some(relative(0.25)), Some(relative(0.5)), available),
                expected
            );
        }
        assert_eq!(
            fit(Some(relative(0.5)), Some(px(30.).into()), 80.),
            (40., 30.)
        );
        assert_eq!(
            fit(Some(relative(0.5)), Some(px(30.).into()), 500.),
            (250., 30.)
        );
        assert_eq!(fit(None, Some(relative(1.)), 80.), (80., 40.));
    }
    #[test]
    fn flow_image_invalid_lengths_keep_intrinsic_fallback_and_never_make_nan_bounds() {
        for invalid in [
            px(-1.).into(),
            px(0.).into(),
            px(f32::NAN).into(),
            px(f32::INFINITY).into(),
            px(16_385.).into(),
            relative(1.01),
            relative(-1.),
            relative(f32::NAN),
        ] {
            assert_eq!(fit(Some(invalid), Some(invalid), 80.), (80., 40.));
        }
        assert_eq!(fit(Some(px(16_384.).into()), None, 80.), (80., 40.));
        assert_eq!(fit(None, None, 0.), (0., 0.));
        assert_eq!(fit(None, None, f32::NAN), (0., 0.));
    }
    #[test]
    fn flow_image_loading_has_no_fake_aspect_ratio_and_recovers_on_decode() {
        let empty = size(px(0.), px(0.));
        let dimensions = ExportImageSize {
            width: Some(px(80.).into()),
            height: None,
        };
        assert_eq!(
            ImageSizing::new(dimensions, empty).fit_width(px(200.)),
            size(px(80.), px(0.))
        );
        assert_eq!(
            ImageSizing::new(dimensions, size(px(200.), px(100.))).fit_width(px(200.)),
            size(px(80.), px(40.))
        );
        let both = ExportImageSize {
            height: Some(px(30.).into()),
            ..dimensions
        };
        assert_eq!(
            ImageSizing::new(both, empty).fit_width(px(40.)),
            size(px(40.), px(15.))
        );
        assert_eq!(
            ImageSizing::new(ExportImageSize::default(), empty).fit_width(px(200.)),
            empty
        );
    }
}

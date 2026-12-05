//! Inert native SVG rendering shared by desktop previews and region uploads.
//! No document scripts, browser, network requests or image file references.
use anyhow::{ensure, Context, Result};
use resvg::{tiny_skia, usvg};
use std::sync::{Arc, Mutex, OnceLock};
use wisp_dto::image_pins::ImageRegion;

pub const MAX_SOURCE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PIXELS: u64 = 16 * 1024 * 1024;
pub const MAX_EDGE: u32 = 16_384;

/// Parsed once, then rendered on a worker at the current device-pixel size.
pub struct Document {
    tree: usvg::Tree,
}

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut database = usvg::fontdb::Database::new();
            database.load_system_fonts();
            Arc::new(database)
        })
        .clone()
}

impl Document {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= MAX_SOURCE_BYTES,
            "SVG exceeds the 32 MiB source limit"
        );
        // Only plain SVG is accepted; SVGZ would evade the source byte bound.
        let text = std::str::from_utf8(bytes).context("SVG is not UTF-8 text")?;
        let rejected = Arc::new(Mutex::new(None::<&'static str>));
        let external = rejected.clone();
        let embedded = rejected.clone();
        let default_data = usvg::ImageHrefResolver::default_data_resolver();
        let options = usvg::Options {
            fontdb: fonts(),
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_string: Box::new(move |_, _| {
                    *external.lock().unwrap() = Some("SVG references an external image; embed the image before previewing or cropping");
                    None
                }),
                resolve_data: Box::new(move |mime, data, options| {
                    // Decode dimensions before resvg allocates an embedded bitmap.
                    // Embedded SVG documents are deliberately unsupported here.
                    let dimensions = image::ImageReader::new(std::io::Cursor::new(data.as_slice()))
                        .with_guessed_format()
                        .ok()
                        .and_then(|reader| reader.into_dimensions().ok());
                    if data.len() > MAX_SOURCE_BYTES
                        || !dimensions.is_some_and(|(w, h)| bounded(w, h))
                    {
                        *embedded.lock().unwrap() = Some("SVG contains an unsupported or oversized embedded image; use PNG, JPEG, GIF or WebP within the image limits");
                        return None;
                    }
                    default_data(mime, data, options)
                }),
            },
            ..Default::default()
        };
        let tree = usvg::Tree::from_str(text, &options).context("SVG could not be parsed")?;
        if let Some(reason) = *rejected.lock().unwrap() {
            anyhow::bail!(reason);
        }
        // Keep intrinsic pixel conversion and crop offsets in a useful range.
        let size = tree.size();
        ensure!(
            size.width() <= MAX_EDGE as f32 && size.height() <= MAX_EDGE as f32,
            "SVG intrinsic dimensions exceed 16384 pixels per side"
        );
        Ok(Self { tree })
    }

    pub fn size(&self) -> (f32, f32) {
        (self.tree.size().width(), self.tree.size().height())
    }

    /// The whole SVG at a bounded physical-pixel size. Re-render from paths,
    /// rather than resampling the image rendered at its intrinsic dimensions.
    pub fn render(&self, width: u32, height: u32) -> Result<Vec<u8>> {
        let (natural_width, natural_height) = self.size();
        self.draw(
            width,
            height,
            tiny_skia::Transform::from_scale(
                width as f32 / natural_width,
                height as f32 / natural_height,
            ),
        )
    }

    /// Crop at intrinsic pixel resolution, independent of screen zoom/DPI.
    /// Render just the region, without allocating the entire source bitmap.
    pub fn crop(&self, region: ImageRegion) -> Result<Vec<u8>> {
        ensure!(
            [region.x, region.y, region.w, region.h]
                .iter()
                .all(|v| v.is_finite()),
            "Invalid SVG region"
        );
        let size = self.tree.size().to_int_size();
        let (left, top, width, height) = region.pixels(size.width(), size.height());
        self.draw(
            width,
            height,
            tiny_skia::Transform::from_translate(-(left as f32), -(top as f32)),
        )
    }

    fn draw(&self, width: u32, height: u32, transform: tiny_skia::Transform) -> Result<Vec<u8>> {
        ensure!(
            bounded(width, height),
            "SVG raster exceeds 16 megapixels or 16384 pixels per side"
        );
        let mut pixmap =
            tiny_skia::Pixmap::new(width, height).context("SVG image could not be allocated")?;
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        pixmap
            .encode_png()
            .context("SVG image could not be encoded")
    }
}

fn bounded(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_EDGE
        && height <= MAX_EDGE
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

/// Reduce oversized preview requests proportionally. Crops fail instead of
/// silently losing intrinsic pixels. Called before scheduling a render.
pub fn preview_size(width: f32, height: f32) -> Option<(u32, u32)> {
    if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
        return None;
    }
    let (width, height) = (f64::from(width), f64::from(height));
    let scale = 1.0_f64
        .min(f64::from(MAX_EDGE) / width)
        .min(f64::from(MAX_EDGE) / height)
        .min((MAX_PIXELS as f64 / (width * height)).sqrt());
    let result = (
        (width * scale).floor().max(1.) as u32,
        (height * scale).floor().max(1.) as u32,
    );
    bounded(result.0, result.1).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PICTURE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="60" viewBox="10 20 100 60"><rect x="10" y="20" width="50" height="60" fill="red"/><rect x="60" y="20" width="50" height="60" fill="blue"/></svg>"#;

    #[test]
    fn svg_crop_uses_intrinsic_pixels_viewbox_and_transparency() {
        let svg = Document::parse(PICTURE).unwrap();
        let png = svg
            .crop(ImageRegion {
                x: 0.5,
                y: 0.,
                w: 0.5,
                h: 1.,
            })
            .unwrap();
        let image = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(image.dimensions(), (50, 60));
        assert_eq!(image.get_pixel(25, 30).0, [0, 0, 255, 255]);
        let clear = Document::parse(br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="5" height="10" fill="red" fill-opacity="0.5"/></svg>"#).unwrap();
        let png = clear.render(100, 100).unwrap();
        let image = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(image.get_pixel(75, 50).0[3], 0);
        assert!((127..=128).contains(&image.get_pixel(25, 50).0[3]));
    }

    #[test]
    fn svg_zoom_redraws_paths_at_the_requested_size() {
        let svg = Document::parse(br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><path d="M0 0L10 10" stroke="black" stroke-width="0.1"/></svg>"#).unwrap();
        let small = image::load_from_memory(&svg.render(10, 10).unwrap())
            .unwrap()
            .into_rgba8();
        let large = image::load_from_memory(&svg.render(100, 100).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(large.dimensions(), (100, 100));
        assert_ne!(
            large,
            image::imageops::resize(&small, 100, 100, image::imageops::FilterType::Triangle)
        );
    }

    #[test]
    fn svg_rejects_external_resources_and_bad_inputs_without_reading_them() {
        let folder = tempfile::tempdir().unwrap();
        let image = folder.path().join("private.png");
        image::RgbaImage::new(2, 2).save(&image).unwrap();
        for href in [
            image.to_string_lossy().into_owned(),
            "https://example.invalid/private.png".into(),
            "file:///private.png".into(),
        ] {
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="{href}" width="10" height="10"/></svg>"#
            );
            assert!(Document::parse(source.as_bytes())
                .err()
                .unwrap()
                .to_string()
                .contains("external image"));
        }
        assert!(Document::parse(b"not xml").is_err());
        assert!(Document::parse(&vec![b'x'; MAX_SOURCE_BYTES + 1]).is_err());
        let svg = Document::parse(PICTURE).unwrap();
        assert!(svg.render(MAX_EDGE, MAX_EDGE).is_err());
        assert!(svg.render(0, 1).is_err());
        assert!(svg
            .crop(ImageRegion {
                x: f64::NAN,
                y: 0.,
                w: 1.,
                h: 1.
            })
            .is_err());
    }

    #[test]
    fn svg_embedded_bitmap_is_drawn_and_nested_svg_is_an_explicit_gap() {
        use base64::Engine;
        let mut bitmap = tiny_skia::Pixmap::new(2, 2).unwrap();
        bitmap.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let bitmap = bitmap.encode_png().unwrap();
        let source = |mime: &str, data: &[u8]| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="data:{mime};base64,{}" width="10" height="10"/></svg>"#,
                base64::engine::general_purpose::STANDARD.encode(data)
            )
        };
        let embedded = Document::parse(source("image/png", &bitmap).as_bytes()).unwrap();
        let pixels = image::load_from_memory(&embedded.render(10, 10).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(pixels.get_pixel(5, 5).0, [255, 0, 0, 255]);
        assert!(Document::parse(source("image/svg+xml", PICTURE).as_bytes())
            .err()
            .unwrap()
            .to_string()
            .contains("embedded image"));
    }

    #[test]
    fn svg_preview_size_bounds_device_pixels_without_changing_aspect() {
        assert_eq!(preview_size(100., 60.), Some((100, 60)));
        assert_eq!(preview_size(8000., 4000.), Some((5792, 2896)));
        for size in [(f32::MAX, 1.), (1., f32::MAX), (100000., 100000.)] {
            let (w, h) = preview_size(size.0, size.1).unwrap();
            assert!(bounded(w, h));
        }
        assert_eq!(preview_size(f32::NAN, 10.), None);
        assert_eq!(preview_size(0., 10.), None);
    }
}

use super::{ShareRow, speaker, tr};
use cosmic_text::{Attrs, Buffer, Color, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap};

const WIDTH: usize = 900;
const MARGIN: usize = 40;
const MAX_HEIGHT: usize = 16_000;
const PAGE_LINES: usize = 48;
const MAX_PAGES: usize = 128;
const LINE_HEIGHT: usize = 32;

/// Draw the selected text using system font fallback (including CJK and RTL).
/// The height cap bounds the RGB surface to 44 MB.
pub(super) fn png(
    title: &str,
    rows: &[ShareRow],
    dark: bool,
    paged: bool,
) -> Result<Vec<u8>, String> {
    if rows.is_empty() {
        return Err(tr("This conversation has nothing to share yet.").into());
    }
    let too_long = tr("Select fewer messages to fit the PNG image.");
    if title.len() + rows.iter().map(|row| row.text.len()).sum::<usize>()
        > if paged { 1024 * 1024 } else { 256 * 1024 }
    {
        return Err(too_long.into());
    }
    let mut fonts = FontSystem::new();
    let mut buffer = Buffer::new(&mut fonts, Metrics::new(22., LINE_HEIGHT as f32));
    buffer.set_size(
        &mut fonts,
        Some((WIDTH - 2 * MARGIN) as f32),
        Some(if paged {
            (PAGE_LINES * MAX_PAGES + 2) as f32 * LINE_HEIGHT as f32
        } else {
            MAX_HEIGHT as f32
        }),
    );
    buffer.set_wrap(&mut fonts, Wrap::WordOrGlyph);
    let body = Attrs::new();
    let label = body.clone().weight(Weight::BOLD);
    let mut spans = vec![(
        if title.trim().is_empty() {
            "Wisp Science"
        } else {
            title
        },
        label.clone(),
    )];
    for row in rows
        .iter()
        .filter(|row| matches!(row.role.as_str(), "user" | "assistant" | "reasoning"))
    {
        spans.push(("\n\n", body.clone()));
        spans.push((speaker(row), label.clone()));
        spans.push(("\n", body.clone()));
        spans.push((&row.text, body.clone()));
    }
    spans.push(("\n\n", body.clone()));
    spans.push((tr("Shared from Wisp Science"), body.clone()));
    buffer.set_rich_text(&mut fonts, spans, &body, Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut fonts, false);
    let runs: Vec<_> = buffer.layout_runs().collect();
    let mut cache = SwashCache::new();
    if !paged {
        if runs.last().is_some_and(|line| {
            (line.line_top + line.line_height).ceil() as usize + 2 * MARGIN > MAX_HEIGHT
        }) {
            return Err(too_long.into());
        }
        return render_page(&runs, dark, &mut fonts, &mut cache);
    }
    if runs.len() > MAX_PAGES * PAGE_LINES {
        return Err(too_long.into());
    }
    use std::io::{Cursor, Write};
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut encoded_size = 0;
    for (index, lines) in runs.chunks(PAGE_LINES).enumerate() {
        let image = render_page(lines, dark, &mut fonts, &mut cache)?;
        encoded_size += image.len();
        if encoded_size > 64 * 1024 * 1024 {
            return Err(too_long.into());
        }
        archive
            .start_file(format!("page-{:03}.png", index + 1), options)
            .map_err(|e| e.to_string())?;
        archive.write_all(&image).map_err(|e| e.to_string())?;
    }
    Ok(archive.finish().map_err(|e| e.to_string())?.into_inner())
}

// A page break always falls between shaped lines, including a wrapped
// paragraph. Only the currently encoded page needs an RGB surface.
fn render_page(
    lines: &[cosmic_text::LayoutRun<'_>],
    dark: bool,
    fonts: &mut FontSystem,
    cache: &mut SwashCache,
) -> Result<Vec<u8>, String> {
    let top = lines.first().map_or(0., |line| line.line_top);
    let used = lines
        .last()
        .map_or(0., |line| line.line_top + line.line_height - top);
    let height = used.ceil() as usize + 2 * MARGIN;
    let (paper, ink) = if dark { (32, 233) } else { (250, 34) };
    let ink = Color::rgb(ink, ink, ink);
    let mut pixels = vec![paper; WIDTH * height * 3];
    for line in lines {
        let baseline = (line.line_y - top) as i32 + MARGIN as i32;
        for glyph in line.glyphs {
            let physical = glyph.physical((0., 0.), 1.);
            cache.with_pixels(
                fonts,
                physical.cache_key,
                glyph.color_opt.unwrap_or(ink),
                |x, y, color| {
                    let x = MARGIN as i32 + physical.x + x;
                    let y = baseline + physical.y + y;
                    if !(0..WIDTH as i32).contains(&x) || !(0..height as i32).contains(&y) {
                        return;
                    }
                    let [r, g, b, alpha] = color.as_rgba();
                    let alpha = u16::from(alpha);
                    let start = (y as usize * WIDTH + x as usize) * 3;
                    for (dst, src) in pixels[start..start + 3].iter_mut().zip([r, g, b]) {
                        *dst = ((u16::from(src) * alpha + u16::from(*dst) * (255 - alpha)) / 255)
                            as u8;
                    }
                },
            );
        }
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, WIDTH as u32, height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&pixels)
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(bytes)
}

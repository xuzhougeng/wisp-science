use super::{ImageWidth, ShareRow, speaker, tr};
use cosmic_text::SwashCache;
use layout::{Atom, Layout, Paint, height, too_large};
use std::{
    io::{Cursor, Write},
    ops::Range,
};
mod layout;

const MARGIN: usize = 40;
const MAX_HEIGHT: usize = 16_000;
// Preserve the previous renderer's 43.2 MB RGB surface limit at every width.
const MAX_PIXELS: usize = 900 * MAX_HEIGHT;
const MAX_PAGES: usize = 128;
const MAX_ZIP_BYTES: usize = 64 * 1024 * 1024;

struct Document {
    layout: Layout,
    header: Vec<Atom>,
    footer: Vec<Atom>,
    body: Vec<Atom>,
    ranges: Vec<Range<usize>>,
    width: usize,
    page_height: usize,
    header_height: f32,
    footer_height: f32,
    paged: bool,
}
impl Document {
    #[cfg(test)]
    fn prepare(
        title: &str,
        rows: &[ShareRow],
        dark: bool,
        paged: bool,
        width: ImageWidth,
    ) -> Result<Self, String> {
        Self::prepare_with_images(title, rows, dark, paged, width, None)
    }

    fn prepare_with_images(
        title: &str,
        rows: &[ShareRow],
        dark: bool,
        paged: bool,
        width: ImageWidth,
        images: Option<&wisp_dto::native_conversations::PreparedShare>,
    ) -> Result<Self, String> {
        if rows.is_empty() {
            return Err(tr("This conversation has nothing to share yet.").into());
        }
        if title.len() + rows.iter().map(|row| row.text.len()).sum::<usize>()
            > if paged { 1024 * 1024 } else { 256 * 1024 }
        {
            return Err(too_large());
        }
        let width = width.pixels() as usize;
        let content_width = (width - 2 * MARGIN) as f32;
        let max_height = MAX_HEIGHT.min(MAX_PIXELS / width);
        let page_height = if paged {
            ((width as f32) * 4. / 3.).round() as usize
        } else {
            max_height
        };
        let content_height = (page_height - 2 * MARGIN) as f32;
        let mut layout = Layout::new(dark, content_height, content_height);
        if let Some(images) = images {
            layout.images = super::assets::rasters(images)?;
        }
        let title = if title.trim().is_empty() {
            "Wisp Science"
        } else {
            title.trim()
        };
        let header = layout.plain(title, content_width, 28., true)?;
        let footer = layout.plain(
            tr("Shared from Wisp Science"),
            content_width - if paged { 85. } else { 0. },
            16.,
            false,
        )?;
        let header_height = height(&header) + 16.;
        let footer_height = height(&footer).max(24.) + 16.;
        let body_height = content_height - header_height - footer_height;
        if body_height < 32. {
            return Err(too_large());
        }
        let total_body_height = body_height * if paged { MAX_PAGES as f32 } else { 1. };
        layout.limits(total_body_height, body_height);
        let mut body = Vec::new();
        for row in rows.iter().filter(|row| {
            matches!(
                row.role.as_str(),
                "user" | "assistant" | "reasoning" | "export_notice"
            )
        }) {
            body.extend(layout.plain(speaker(row), content_width, 18., true)?);
            body.extend(if row.role == "assistant" {
                layout.markdown(&row.text, content_width)?
            } else {
                layout.plain(&row.text, content_width, 22., false)?
            });
            if let Some(last) = body.last_mut() {
                last.height += 16.;
            }
            if height(&body) > total_body_height {
                return Err(too_large());
            }
        }
        // No trailing message gap gets a page of its own.
        if let Some(last) = body.last_mut() {
            last.height -= 16.;
        }
        let ranges = page_ranges(&body, body_height, if paged { MAX_PAGES } else { 1 })?;
        let page_height = if paged {
            page_height
        } else {
            (2. * MARGIN as f32 + header_height + height(&body) + footer_height).ceil() as usize
        };
        Ok(Self {
            layout,
            header,
            footer,
            body,
            ranges,
            width,
            page_height,
            header_height,
            footer_height,
            paged,
        })
    }

    fn render(&mut self, index: usize, cache: &mut SwashCache) -> Result<Vec<u8>, String> {
        let mut page = Page::new(self.width, self.page_height, self.layout.paper)?;
        let left = MARGIN as f32;
        page.atoms(&self.header, left, MARGIN as f32, &mut self.layout, cache);
        page.atoms(
            &self.body[self.ranges[index].clone()],
            left,
            MARGIN as f32 + self.header_height,
            &mut self.layout,
            cache,
        );
        let footer_y = (self.page_height - MARGIN) as f32 - self.footer_height + 16.;
        page.atoms(&self.footer, left, footer_y, &mut self.layout, cache);
        if self.paged {
            let number = self.layout.plain(
                &format!("{}/{}", index + 1, self.ranges.len()),
                80.,
                16.,
                false,
            )?;
            let number_width = number.iter().map(|a| a.width).fold(0., f32::max);
            page.atoms(
                &number,
                (self.width - MARGIN) as f32 - number_width,
                footer_y,
                &mut self.layout,
                cache,
            );
        }
        page.encode()
    }
}

// Each item is a complete visual line/box. Never crop an oversized item or
// truncate to MAX_PAGES: refuse the export so the original selection can retry.
fn page_ranges(
    atoms: &[Atom],
    capacity: f32,
    max_pages: usize,
) -> Result<Vec<Range<usize>>, String> {
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut used = 0.;
    for (i, atom) in atoms.iter().enumerate() {
        if !atom.height.is_finite() || atom.height < 0. || atom.height > capacity {
            return Err(too_large());
        }
        if used + atom.height > capacity && i > start {
            ranges.push(start..i);
            start = i;
            used = 0.;
            if ranges.len() >= max_pages {
                return Err(too_large());
            }
        }
        used += atom.height;
    }
    ranges.push(start..atoms.len());
    Ok(ranges)
}

#[cfg(test)]
pub(super) fn png(
    title: &str,
    rows: &[ShareRow],
    dark: bool,
    paged: bool,
    width: ImageWidth,
) -> Result<Vec<u8>, String> {
    png_with_images(title, rows, dark, paged, width, None)
}

pub(super) fn png_with_images(
    title: &str,
    rows: &[ShareRow],
    dark: bool,
    paged: bool,
    width: ImageWidth,
    images: Option<&wisp_dto::native_conversations::PreparedShare>,
) -> Result<Vec<u8>, String> {
    let mut document = Document::prepare_with_images(title, rows, dark, paged, width, images)?;
    let mut cache = SwashCache::new();
    if !paged {
        return document.render(0, &mut cache);
    }
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut encoded_size = 0;
    for index in 0..document.ranges.len() {
        let image = document.render(index, &mut cache)?;
        encoded_size += image.len();
        if encoded_size > MAX_ZIP_BYTES {
            return Err(too_large());
        }
        archive
            .start_file(format!("page-{:03}.png", index + 1), options)
            .map_err(|e| e.to_string())?;
        archive.write_all(&image).map_err(|e| e.to_string())?;
    }
    Ok(archive.finish().map_err(|e| e.to_string())?.into_inner())
}

struct Page {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}
impl Page {
    fn new(width: usize, height: usize, paper: u8) -> Result<Self, String> {
        if height > MAX_HEIGHT || width.checked_mul(height).is_none_or(|n| n > MAX_PIXELS) {
            return Err(too_large());
        }
        Ok(Self {
            width,
            height,
            pixels: vec![paper; width * height * 3],
        })
    }
    fn pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if !(0..self.width as i32).contains(&x) || !(0..self.height as i32).contains(&y) {
            return;
        }
        let [r, g, b, a] = rgba;
        let alpha = u16::from(a);
        let start = (y as usize * self.width + x as usize) * 3;
        for (dst, src) in self.pixels[start..start + 3].iter_mut().zip([r, g, b]) {
            *dst = ((u16::from(src) * alpha + u16::from(*dst) * (255 - alpha)) / 255) as u8;
        }
    }
    fn atoms(
        &mut self,
        atoms: &[Atom],
        x: f32,
        mut y: f32,
        layout: &mut Layout,
        cache: &mut SwashCache,
    ) {
        for atom in atoms {
            for paint in &atom.paint {
                match paint {
                    Paint::Glyph {
                        glyph,
                        x: dx,
                        baseline,
                    } => {
                        let physical = glyph.physical((x + dx, y + baseline), 1.);
                        cache.with_pixels(
                            &mut layout.fonts,
                            physical.cache_key,
                            glyph.color_opt.unwrap_or(layout.ink),
                            |gx, gy, color| {
                                self.pixel(physical.x + gx, physical.y + gy, color.as_rgba())
                            },
                        );
                    }
                    Paint::Rect {
                        x: dx,
                        y: dy,
                        width,
                        height,
                        color,
                    } => {
                        let left = (x + dx).floor().max(0.) as usize;
                        let top = (y + dy).floor().max(0.) as usize;
                        let right = ((x + dx + width).ceil().max(0.) as usize).min(self.width);
                        let bottom = ((y + dy + height).ceil().max(0.) as usize).min(self.height);
                        for yy in top..bottom {
                            for xx in left..right {
                                self.pixel(xx as i32, yy as i32, color.as_rgba());
                            }
                        }
                    }
                    Paint::Image {
                        image,
                        width,
                        height,
                        x: dx,
                        y: dy,
                    } => {
                        let left = (x + dx).round() as i32;
                        let top = (y + dy).round() as i32;
                        for yy in 0..*height {
                            for xx in 0..*width {
                                self.pixel(
                                    left + xx as i32,
                                    top + yy as i32,
                                    image.sample(xx, yy, *width, *height),
                                );
                            }
                        }
                    }
                }
            }
            y += atom.height;
        }
    }
    fn encode(self) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, self.width as u32, self.height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            writer
                .write_image_data(&self.pixels)
                .map_err(|e| e.to_string())?;
            writer.finish().map_err(|e| e.to_string())?;
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    fn row(role: &str, text: &str) -> ShareRow {
        ShareRow {
            role: role.into(),
            text: text.into(),
        }
    }
    fn decode(bytes: &[u8]) -> (usize, usize, Vec<u8>) {
        let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        pixels.truncate(info.buffer_size());
        (info.width as usize, info.height as usize, pixels)
    }
    fn pages(bytes: Vec<u8>) -> Vec<Vec<u8>> {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut png = Vec::new();
                let mut entry = zip.by_index(i).unwrap();
                assert_eq!(entry.name(), format!("page-{:03}.png", i + 1));
                entry.read_to_end(&mut png).unwrap();
                png
            })
            .collect()
    }

    #[test]
    fn page_planning_never_splits_or_drops_an_atom() {
        let atoms = [32., 80., 35., 90., 5.]
            .into_iter()
            .map(|height| Atom {
                height,
                ..Atom::default()
            })
            .collect::<Vec<_>>();
        assert_eq!(page_ranges(&atoms, 120., 3).unwrap(), [0..2, 2..3, 3..5]);
        assert!(page_ranges(&atoms, 120., 2).is_err());
        assert!(page_ranges(&atoms, 79., 20).is_err());
        let bad = [Atom {
            height: f32::NAN,
            ..Atom::default()
        }];
        assert!(page_ranges(&bad, 200., 1).is_err());
    }

    #[test]
    fn share_png_notices_are_labelled_as_export_notes_and_never_parsed_as_answers() {
        let prepared = wisp_dto::native_conversations::PreparedShare {
            rows: vec![row("reasoning", "Selected thought")],
            notices: vec!["Missing ![figure](never-load.png) $literal$".into()],
            images: vec![],
            animations: vec![],
        };
        let rows = super::super::export_rows(&prepared);
        for paged in [false, true] {
            let doc =
                Document::prepare("Notes", &rows, false, paged, ImageWidth::default()).unwrap();
            let text = doc
                .body
                .iter()
                .map(|a| a.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(text.matches(tr("Thinking")).count(), 1);
            assert_eq!(text.matches(tr("Export notes")).count(), 1);
            assert!(text.contains("![figure](never-load.png) $literal$"));
        }
    }

    #[test]
    fn share_native_list_signed_reversed_and_item_resets_reach_every_png_page() {
        let source = "<h2>Negative start</h2><ol start='-2'><li>Before zero</li><li>Next</li><li value='4'>Reset</li><li>After reset</li></ol><h2>Descending</h2><ol reversed><li>Top<ol reversed start='0'><li>Nested zero</li><li>Nested negative</li></ol></li><li></li><li value='-3'>Reset down</li><li>Final</li></ol>";
        let rows = [row("assistant", source)];
        let prepared = wisp_app::notebook::prepare_share_with_resources(&rows, &mut |_, _| {
            panic!("list counters do not load resources")
        })
        .unwrap();
        let html = super::super::Format::Html
            .encode_prepared("List counters", &prepared, false, ImageWidth::default())
            .unwrap();
        let html = String::from_utf8(html).unwrap();
        for attribute in [
            "start=\"-2\"",
            "start=\"0\"",
            "reversed",
            "value=\"4\"",
            "value=\"-3\"",
        ] {
            assert!(html.contains(attribute), "missing {attribute}");
        }
        for width in ["320", "840"] {
            for paged in [false, true] {
                let mut doc = Document::prepare_with_images(
                    "List counters",
                    &super::super::export_rows(&prepared),
                    false,
                    paged,
                    ImageWidth::parse(width),
                    Some(&prepared),
                )
                .unwrap();
                let text = doc
                    .body
                    .iter()
                    .map(|a| a.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                // A narrow page may wrap an item (`-1. Nested` / `negative`
                // with the fonts on Linux), so the items are looked for in
                // the text with its line breaks as spaces.
                let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
                for line in [
                    "-2. Before zero",
                    "-1. Next",
                    "4. Reset",
                    "5. After reset",
                    "4. Top",
                    "0. Nested zero",
                    "-1. Nested negative",
                    "-3. Reset down",
                    "-4. Final",
                ] {
                    assert!(flat.contains(line), "missing {line}: {text}");
                }
                assert!(
                    doc.body.iter().any(|a| a.text.trim() == "3."),
                    "empty list item lost its marker"
                );
                let covered: Vec<_> = doc.ranges.iter().flat_map(|range| range.clone()).collect();
                assert_eq!(covered, (0..doc.body.len()).collect::<Vec<_>>());
                if paged && width == "320" {
                    assert!(doc.ranges.len() > 1);
                }
                let mut cache = SwashCache::new();
                for page in 0..doc.ranges.len() {
                    let png = doc.render(page, &mut cache).unwrap();
                    decode(&png);
                    if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                        std::fs::write(
                            format!(
                                "target/native-counters-{width}-{}-{page}.png",
                                if paged { "page" } else { "long" }
                            ),
                            png,
                        )
                        .unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn share_native_list_layout_preserves_html_and_markdown_numbering_on_every_page() {
        let markdown = "7. First\n8. Second\n\n   0. Nested zero\n   1. Nested one\n9. Last";
        let html = "<ol start='7'><li>First</li><li>Second<ol start='0'><li>Nested zero</li><li>Nested one</li></ol></li><li>Last</li></ol>";
        for paged in [false, true] {
            let mut documents = [markdown, html].map(|source| {
                Document::prepare(
                    "List",
                    &[row("assistant", source)],
                    false,
                    paged,
                    ImageWidth::parse("320"),
                )
                .unwrap()
            });
            let text = |doc: &Document| {
                doc.body
                    .iter()
                    .map(|a| a.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            assert_eq!(text(&documents[0]), text(&documents[1]));
            for line in [
                "7. First",
                "8. Second",
                "0. Nested zero",
                "1. Nested one",
                "9. Last",
            ] {
                assert!(text(&documents[1]).contains(line), "missing {line}");
            }
            assert_eq!(documents[0].ranges, documents[1].ranges);
            let mut cache = SwashCache::new();
            for page in 0..documents[0].ranges.len() {
                let a = documents[0].render(page, &mut cache).unwrap();
                let b = documents[1].render(page, &mut cache).unwrap();
                assert_eq!(decode(&a), decode(&b));
                if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                    std::fs::write(
                        format!(
                            "target/native-list-{}-{page}.png",
                            if paged { "page" } else { "long" }
                        ),
                        b,
                    )
                    .unwrap();
                }
            }
        }
        let large = "<ol start='4294967295'><li>Large</li><li>Next</li></ol>";
        let doc = Document::prepare(
            "List",
            &[row("assistant", large)],
            false,
            false,
            ImageWidth::default(),
        )
        .unwrap();
        let text = doc
            .body
            .iter()
            .map(|a| a.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("4294967295. Large") && text.contains("4294967296. Next"));
    }

    #[test]
    fn portrait_pages_repeat_the_title_and_branding_but_number_each_footer() {
        let rows = [row("user", &"A complete research line.\n".repeat(70))];
        let images =
            pages(png("Shared research", &rows, false, true, ImageWidth::default()).unwrap());
        assert!(images.len() > 1);
        let decoded = images.iter().map(|image| decode(image)).collect::<Vec<_>>();
        for (width, height, pixels) in &decoded {
            assert_eq!((*width, *height), (840, 1120));
            assert_eq!(&pixels[..840 * 3 * 90], &decoded[0].2[..840 * 3 * 90]);
            let y = 1050;
            for row in y..1080 {
                assert_eq!(
                    &pixels[(row * 840 + 40) * 3..(row * 840 + 500) * 3],
                    &decoded[0].2[(row * 840 + 40) * 3..(row * 840 + 500) * 3]
                );
            }
            assert!(pixels[..840 * 3 * 30].iter().all(|p| *p == 250));
            assert!(
                pixels[pixels.len() - 840 * 3 * 30..]
                    .iter()
                    .all(|p| *p == 250)
            );
        }
        let footer = |image: &(usize, usize, Vec<u8>)| image.2[(1040 * 840) * 3..].to_vec();
        assert_ne!(footer(&decoded[0]), footer(&decoded[1]));
    }

    #[test]
    fn final_content_changes_the_last_page_and_page_limits_fail_without_truncation() {
        let prefix = "Identical research line.\n".repeat(69);
        let one = pages(
            png(
                "Title",
                &[row("user", &(prefix.clone() + "FINAL AAAAA"))],
                false,
                true,
                ImageWidth::default(),
            )
            .unwrap(),
        );
        let two = pages(
            png(
                "Title",
                &[row("user", &(prefix + "FINAL ZZZZZ"))],
                false,
                true,
                ImageWidth::default(),
            )
            .unwrap(),
        );
        assert_eq!(one.len(), two.len());
        assert_eq!(one[0], two[0]);
        assert_ne!(one.last(), two.last());
        assert!(
            png(
                "Title",
                &[row("user", &"line\n".repeat(2000))],
                false,
                true,
                ImageWidth::parse("320")
            )
            .is_err()
        );
        assert!(
            png(
                "Title",
                &[row("user", &"x".repeat(256 * 1024))],
                false,
                false,
                ImageWidth::default()
            )
            .is_err()
        );
    }

    #[test]
    fn assistant_markdown_is_formatted_while_user_and_thinking_text_stay_literal() {
        let source = "# Heading\n\n**bold** and $x^2$";
        let assistant = Document::prepare(
            "Title",
            &[row("assistant", source)],
            false,
            true,
            ImageWidth::default(),
        )
        .unwrap();
        let user = Document::prepare(
            "Title",
            &[row("user", source)],
            false,
            true,
            ImageWidth::default(),
        )
        .unwrap();
        let thinking = Document::prepare(
            "Title",
            &[row("reasoning", source)],
            false,
            true,
            ImageWidth::default(),
        )
        .unwrap();
        let images = |doc: &Document| {
            doc.body
                .iter()
                .flat_map(|a| &a.paint)
                .filter(|p| matches!(p, Paint::Image { .. }))
                .count()
        };
        assert_eq!(images(&assistant), 1);
        assert_eq!(images(&user), 0);
        assert_eq!(images(&thinking), 0);
        assert!(user.body.iter().any(|a| a.text.contains("**bold**")));
        let html = Document::prepare(
            "Title",
            &[row(
                "assistant",
                "<script>secret()</script> ![Image alternative](file:///private.png)",
            )],
            false,
            true,
            ImageWidth::default(),
        )
        .unwrap();
        assert_eq!(images(&html), 0);
        assert!(
            html.body
                .iter()
                .any(|a| a.text.contains("Image alternative"))
        );
    }

    #[test]
    fn formatted_share_fixture_renders_native_pngs() {
        let rows = [
            row("user", "请总结结果，保留公式和表格。"),
            row(
                "assistant",
                "# Analysis results\n\n**Strong evidence**, *uncertainty*, ~~superseded~~ and [source](https://example.com). Inline `log2(x)` and $\\frac{x^2}{1+y}$ keep their place in this sentence.\n\n1. Check raw counts\n2. Compare replicates\n\n- [x] Completed QC\n- [ ] Review outliers\n\n> Retain the original measurements.\n\n| Measure | Value | Note |\n| :--- | ---: | :---: |\n| Signal | $\\sqrt{x}$ | stable |\n| Fold change | **2.4** | replicate A |\n\n$$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n$$\n\n```python\nfor sample in samples:\n    print(sample, counts[sample])\n```\n\n最后一行 FINAL RESULT",
            ),
        ];
        for dark in [false, true] {
            let bytes = png(
                "研究记录 / Native share",
                &rows,
                dark,
                false,
                ImageWidth::default(),
            )
            .unwrap();
            let (width, height, pixels) = decode(&bytes);
            assert_eq!(width, 840);
            assert!(height > 500 && height < 16000);
            assert!(pixels.chunks_exact(3).any(|rgb| rgb[0] != rgb[2]));
            // Opt-in artifact output for visual inspection; this test launches
            // no app/window/browser and accesses no network or project assets.
            if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("target")
                    .join(if dark {
                        "share-layout-dark.png"
                    } else {
                        "share-layout-light.png"
                    });
                std::fs::write(path, &bytes).unwrap();
            }
        }
        let images = pages(
            png(
                "研究记录 / Native share",
                &rows,
                false,
                true,
                ImageWidth::parse("320"),
            )
            .unwrap(),
        );
        assert!(images.len() > 2);
        for (i, image) in images.into_iter().enumerate() {
            assert_eq!(crate::pdf_pages::png_size(&image).unwrap(), (320, 427));
            if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("target")
                    .join(format!("share-layout-page-{:03}.png", i + 1));
                std::fs::write(path, image).unwrap();
            }
        }
    }
}

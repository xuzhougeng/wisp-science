use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{Cursor, Read};
use wisp_dto::notebook_preview::{
    ATTACHMENT_URI_PREFIX, AnimatedAttachment, Animation, AnimationFrame, Attachment,
};

fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&color.repeat((width * height) as usize))
            .unwrap();
    }
    bytes
}
fn row(role: &str, text: impl Into<String>) -> ShareRow {
    ShareRow {
        role: role.into(),
        text: text.into(),
    }
}
fn prepared() -> PreparedShare {
    let still = format!("{ATTACHMENT_URI_PREFIX}still");
    let gif = format!("{ATTACHMENT_URI_PREFIX}gif");
    PreparedShare {
        rows: vec![row(
            "assistant",
            format!("# Figures\n\n![still]({still})\n\n![animation]({gif})\n\nEND"),
        )],
        images: vec![Attachment {
            uri: still,
            png: png(480, 600, [255, 0, 0, 255]),
        }],
        animations: vec![AnimatedAttachment {
            uri: gif,
            image: Animation {
                width: 2,
                height: 2,
                frames: vec![
                    AnimationFrame {
                        png: png(2, 2, [0, 255, 0, 255]),
                        delay_millis: 50,
                    },
                    AnimationFrame {
                        png: png(2, 2, [0, 0, 255, 255]),
                        delay_millis: 150,
                    },
                ],
                total_plays: Some(3),
            },
        }],
        notices: vec![],
    }
}
fn html_page(share: &PreparedShare) -> String {
    String::from_utf8(
        Format::Html
            .encode_prepared("Title", share, false, ImageWidth::default())
            .unwrap(),
    )
    .unwrap()
}
fn decoded_rgb(bytes: &[u8]) -> (usize, usize, Vec<u8>) {
    let mut decoder = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
    let mut pixels = vec![0; decoder.output_buffer_size().unwrap()];
    let info = decoder.next_frame(&mut pixels).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgb);
    (info.width as usize, info.height as usize, pixels)
}

#[test]
fn share_content_html_embeds_static_animated_and_html_images_without_external_requests() {
    let mut share = prepared();
    share.rows.push(row("assistant", format!("<div><strong>HTML figure</strong><img src='{}' width='60' onerror='bad()' srcset='https://bad'></div>\n\n$x^2$", share.images[0].uri)));
    share.rows.push(row("assistant", "<script>DO_NOT_EXPORT</script><iframe src='https://bad'></iframe><img src='https://bad' alt='unavailable'><a href='javascript:bad()'>bad link</a>"));
    let html = html_page(&share);
    assert_eq!(html.matches("src=\"data:image/png;base64,").count(), 2);
    assert_eq!(html.matches("src=\"data:image/gif;base64,").count(), 1);
    assert_eq!(html.matches("src=\"data:image/svg+xml;base64,").count(), 1);
    assert!(html.contains("<strong>HTML figure</strong>") && html.contains("width=\"60\""));
    for forbidden in [
        ATTACHMENT_URI_PREFIX,
        "DO_NOT_EXPORT",
        "<script",
        "<iframe",
        "onerror",
        "srcset",
        "javascript:",
        "https://bad",
    ] {
        assert!(!html.contains(forbidden), "{forbidden}");
    }
    assert!(html.contains("[unavailable]") && html.contains("END"));
    let data = html
        .split_once("src=\"data:image/gif;base64,")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    assert!(STANDARD.decode(data).unwrap().starts_with(b"GIF89a"));
}

#[test]
fn share_content_preparation_and_encoding_keep_selection_redaction_and_literal_rows() {
    let data = format!(
        "data:image/png;base64,{}",
        STANDARD.encode(png(4, 3, [0, 255, 0, 255]))
    );
    let mut choice = ShareChoice::new(vec![
        row("user", "<img src='secret.png'> $literal$"),
        row(
            "assistant",
            format!("![embedded]({data}) ![relative](secret.png)"),
        ),
        row("assistant", "![unselected](other.png)"),
    ]);
    choice.toggle(2);
    let snapshot = choice.chosen(&["secret".into()]);
    let mut requested = Vec::new();
    let prepared = wisp_app::notebook::prepare_share_content(&snapshot, &mut |path, _| {
        requested.push(path.to_owned());
        Ok(png(4, 3, [255, 0, 0, 255]))
    })
    .unwrap();
    let html = html_page(&prepared);
    assert_eq!(requested, ["xxx.png"]);
    assert_eq!(html.matches("src=\"data:image/png;base64,").count(), 2);
    assert!(html.contains("&lt;img src='xxx.png'&gt; $literal$"));
    assert!(!html.contains("secret") && !html.contains("unselected"));
    assert!(snapshot[1].text.contains("data:image/png"));
}

#[test]
fn share_content_notices_keep_export_authorship_and_literal_text() {
    let share = PreparedShare {
        rows: vec![
            row("assistant", "Answer"),
            row("reasoning", "Selected thought"),
        ],
        notices: vec!["Missing <img src='no-read.png'> $literal$".into()],
        images: vec![],
        animations: vec![],
    };
    let rows = export_rows(&share);
    assert_eq!(rows[1].role, "reasoning");
    assert_eq!(rows[2].role, "export_notice");
    assert_eq!(speaker(&rows[2]), tr("Export notes"));
    let html = html_page(&share);
    assert_eq!(html.matches("class=\"msg reasoning\"").count(), 1);
    assert_eq!(html.matches("class=\"msg export-notice\"").count(), 1);
    assert!(html.contains("&lt;img src='no-read.png'&gt; $literal$"));
    assert!(!html.contains("src=\"data:"));
    assert_eq!(share.rows.len(), 2);
    assert_eq!(share.notices, ["Missing <img src='no-read.png'> $literal$"]);
}

#[test]
fn share_content_file_references_become_self_contained_html_long_and_paged_images() {
    use wisp_app::notebook::{ShareImageSource, prepare_share_with_resources};
    let rows = [row(
        "assistant",
        "<p>Project figure</p><img src='file:///C:/lab/plot.png' width='60' height='30'><p>SSH figure</p><img src='ssh://gpu/~/data/plot.png' width='40' height='20'><p>END</p>",
    )];
    let mut requested = Vec::new();
    let prepared = prepare_share_with_resources(&rows, &mut |source, _| {
        requested.push(source.clone());
        let color = match source {
            ShareImageSource::Absolute(path) if path == "C:/lab/plot.png" => [255, 0, 0, 255],
            ShareImageSource::Ssh { alias, path }
                if alias == "gpu" && path == "~/data/plot.png" =>
            {
                [0, 255, 0, 255]
            }
            _ => panic!("unexpected resource: {source:?}"),
        };
        Ok(png(20, 10, color))
    })
    .unwrap();
    assert_eq!(requested.len(), 2);
    assert_eq!(
        prepared.notices,
        [
            "Shared content HTML is static: scripts, interactive controls, and styles are not supported."
        ]
    );
    let html = html_page(&prepared);
    assert_eq!(html.matches("src=\"data:image/png;base64,").count(), 2);
    assert!(!html.contains("file://") && !html.contains("ssh://") && !html.contains("C:/lab"));
    assert!(html.contains("END"));
    let count = |rgb: &[u8], color: [u8; 3]| rgb.chunks_exact(3).filter(|p| *p == color).count();
    for width in ["320", "840"] {
        let long = Format::Png
            .encode_prepared("File figures", &prepared, false, ImageWidth::parse(width))
            .unwrap();
        let (_, _, rgb) = decoded_rgb(&long);
        assert_eq!(count(&rgb, [255, 0, 0]), 1_800);
        assert_eq!(count(&rgb, [0, 255, 0]), 800);
        let pages = Format::Pages
            .encode_prepared("File figures", &prepared, false, ImageWidth::parse(width))
            .unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(pages)).unwrap();
        let (mut red, mut green) = (0, 0);
        for i in 0..zip.len() {
            let mut bytes = Vec::new();
            zip.by_index(i).unwrap().read_to_end(&mut bytes).unwrap();
            let (_, _, rgb) = decoded_rgb(&bytes);
            red += count(&rgb, [255, 0, 0]);
            green += count(&rgb, [0, 255, 0]);
            if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                std::fs::write(format!("target/share-files-{width}-page-{i}.png"), bytes).unwrap();
            }
        }
        assert_eq!((red, green), (1_800, 800));
        if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
            std::fs::write(format!("target/share-files-{width}-long.png"), long).unwrap();
        }
    }
}

#[test]
fn share_content_http_figures_are_embedded_in_html_and_drawn_in_long_and_paged_png() {
    use wisp_app::notebook::{ShareImageSource, prepare_share_with_resources};
    let rows = [row(
        "assistant",
        "<p>HTTP figure</p><img src='https://images.invalid/download?sig=x%2Fy+%3D' width='60' height='30'><p>Native SVG</p><img src='https://images.invalid/vector' width='40' height='20'><p>END</p>",
    )];
    let mut calls = vec![];
    let share = prepare_share_with_resources(&rows, &mut |source, _| {
        let ShareImageSource::Http(url) = source else { panic!("unexpected source") };
        calls.push(url.clone());
        Ok(if url.ends_with("vector") {
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#00ff00"/></svg>"##.to_vec()
        } else {
            png(20, 10, [255, 0, 0, 255])
        })
    }).unwrap();
    assert_eq!(
        calls,
        [
            "https://images.invalid/download?sig=x%2Fy+%3D",
            "https://images.invalid/vector"
        ]
    );
    let html = html_page(&share);
    assert_eq!(html.matches("src=\"data:image/png;base64,").count(), 2);
    assert!(!html.contains("images.invalid") && !html.contains("sig="));
    let count = |rgb: &[u8], color: [u8; 3]| rgb.chunks_exact(3).filter(|p| *p == color).count();
    for width in ["320", "840"] {
        let long = Format::Png
            .encode_prepared("HTTP figures", &share, false, ImageWidth::parse(width))
            .unwrap();
        let (_, _, rgb) = decoded_rgb(&long);
        assert_eq!(
            (count(&rgb, [255, 0, 0]), count(&rgb, [0, 255, 0])),
            (1_800, 800)
        );
        let pages = Format::Pages
            .encode_prepared("HTTP figures", &share, false, ImageWidth::parse(width))
            .unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(pages)).unwrap();
        let (mut red, mut green) = (0, 0);
        for i in 0..zip.len() {
            let mut bytes = vec![];
            zip.by_index(i).unwrap().read_to_end(&mut bytes).unwrap();
            let (_, _, rgb) = decoded_rgb(&bytes);
            red += count(&rgb, [255, 0, 0]);
            green += count(&rgb, [0, 255, 0]);
            if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                std::fs::write(format!("target/share-http-{width}-page-{i}.png"), bytes).unwrap();
            }
        }
        assert_eq!((red, green), (1_800, 800));
        if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
            std::fs::write(format!("target/share-http-{width}-long.png"), long).unwrap();
        }
    }
}

#[test]
fn share_content_png_draws_full_figures_and_first_gif_frame_at_narrow_and_default_widths() {
    let share = prepared();
    for width in ["320", "840"] {
        let bytes = Format::Png
            .encode_prepared("Title", &share, false, ImageWidth::parse(width))
            .unwrap();
        let (w, h, rgb) = decoded_rgb(&bytes);
        assert_eq!(w.to_string(), width);
        assert!(h > 200 && h < 1600);
        assert!(rgb.chunks_exact(3).filter(|p| *p == [255, 0, 0]).count() > 10_000);
        assert!(rgb.chunks_exact(3).any(|p| p == [0, 255, 0]));
        assert!(!rgb.chunks_exact(3).any(|p| p == [0, 0, 255]));
        if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
            std::fs::write(format!("target/share-images-{width}.png"), bytes).unwrap();
        }
    }
}

#[test]
fn share_content_paged_images_fit_whole_and_all_pages_decode() {
    let mut share = prepared();
    share.rows[0].text = format!(
        "START\n\n![tall]({})\n\n{}\n\nEND",
        share.images[0].uri,
        "Paragraph after the figure.\n\n".repeat(8)
    );
    let bytes = Format::Pages
        .encode_prepared("Title", &share, true, ImageWidth::parse("320"))
        .unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert!(zip.len() > 1);
    let mut red = 0;
    for i in 0..zip.len() {
        let mut bytes = Vec::new();
        zip.by_index(i).unwrap().read_to_end(&mut bytes).unwrap();
        let (w, h, rgb) = decoded_rgb(&bytes);
        assert_eq!((w, h), (320, 427));
        red += rgb.chunks_exact(3).filter(|p| *p == [255, 0, 0]).count();
    }
    assert!(red > 1000);
}

#[test]
fn share_content_resampling_preserves_transparency_without_coloured_fringes() {
    let raster = assets::Raster {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 0, 255, 0],
    };
    assert_eq!(raster.sample(0, 0, 1, 1), [255, 0, 0, 128]);
    assert_eq!(raster.sample(1, 0, 2, 1), [0, 0, 0, 0]);
}

#[test]
fn share_content_image_sizes_reach_png_pixels_html_and_paged_exports() {
    let mut share = prepared();
    share.images[0].png = png(80, 40, [255, 0, 0, 255]);
    let uri = &share.images[0].uri;
    let gif = &share.animations[0].uri;
    share.rows = vec![row(
        "assistant",
        format!(
            "<div><p>Width 40</p><p><img src='{uri}' width='40'></p><p>Height 30</p><p><img src='{uri}' height='30'></p><p>Width 50, height 50</p><p><img src='{uri}' width='50' height='50'></p><p>Width 50%</p><p><img src='{uri}' width='50%'></p><p>Animated source</p><p><img src='{gif}' width='20' height='10'></p></div>"
        ),
    )];
    let width = ImageWidth::parse("320");
    let long = Format::Png
        .encode_prepared("Image dimensions", &share, false, width)
        .unwrap();
    let (_, _, pixels) = decoded_rgb(&long);
    let red = |p: &[u8]| p.chunks_exact(3).filter(|p| *p == [255, 0, 0]).count();
    let green = |p: &[u8]| p.chunks_exact(3).filter(|p| *p == [0, 255, 0]).count();
    assert_eq!(red(&pixels), 40 * 20 + 60 * 30 + 50 * 50 + 120 * 60);
    assert_eq!(green(&pixels), 20 * 10);
    let archive = Format::Pages
        .encode_prepared("Image dimensions", &share, false, width)
        .unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
    assert!(zip.len() > 1);
    let (mut total_red, mut total_green) = (0, 0);
    for i in 0..zip.len() {
        let mut bytes = Vec::new();
        zip.by_index(i).unwrap().read_to_end(&mut bytes).unwrap();
        let (w, h, pixels) = decoded_rgb(&bytes);
        assert_eq!((w, h), (320, 427));
        total_red += red(&pixels);
        total_green += green(&pixels);
        if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
            std::fs::write(format!("target/native-image-sizes-page-{i}.png"), bytes).unwrap();
        }
    }
    assert_eq!(total_red, red(&pixels));
    assert_eq!(total_green, green(&pixels));
    let html = html_page(&share);
    for attr in [
        "width=\"40\"",
        "height=\"30\"",
        "width=\"50\" height=\"50\"",
        "width=\"50%\"",
        "width=\"20\" height=\"10\"",
    ] {
        assert!(html.contains(attr), "{attr}");
    }
    assert!(!html.contains("wisp-share-layout:"));
    if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
        std::fs::write("target/native-image-sizes-long.png", long).unwrap();
    }
}

#[test]
fn share_content_merged_table_keeps_figures_across_native_png_pages() {
    let mut share = prepared();
    let uri = &share.images[0].uri;
    let gif = &share.animations[0].uri;
    let mut source = format!(
        "<table><thead><tr><th rowspan='2'>Sample</th><th colspan='2'>Measurements</th></tr><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td rowspan='0'>Group<br>α<br>β</td><td><img src='{uri}' width='40' height='20'></td><td align='right'>12</td></tr>"
    );
    for i in 0..12 {
        source.push_str(&format!(
            "<tr><td>Row {i}</td><td align='right'>{}</td></tr>",
            i * 7
        ));
    }
    source.push_str(&format!("<tr><td colspan='2' align='center'><img src='{gif}' width='20' height='10'></td></tr></tbody><tfoot><tr><td colspan='3'>FINAL ROW</td></tr></tfoot></table>"));
    share.rows = vec![row("assistant", source)];
    for width in ["320", "840"] {
        let width = ImageWidth::parse(width);
        let long = Format::Png
            .encode_prepared("Merged table", &share, false, width)
            .unwrap();
        let (_, _, pixels) = decoded_rgb(&long);
        let area = |p: &[u8], color: [u8; 3]| p.chunks_exact(3).filter(|p| *p == color).count();
        assert_eq!(area(&pixels, [255, 0, 0]), 40 * 20);
        assert_eq!(area(&pixels, [0, 255, 0]), 20 * 10);
        let archive = Format::Pages
            .encode_prepared("Merged table", &share, false, width)
            .unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
        let (mut red, mut green) = (0, 0);
        for i in 0..zip.len() {
            let mut bytes = Vec::new();
            zip.by_index(i).unwrap().read_to_end(&mut bytes).unwrap();
            let (w, _, pixels) = decoded_rgb(&bytes);
            assert_eq!(w, width.pixels() as usize);
            red += area(&pixels, [255, 0, 0]);
            green += area(&pixels, [0, 255, 0]);
            if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                std::fs::write(
                    format!("target/native-table-{}-page-{i}.png", width.pixels()),
                    bytes,
                )
                .unwrap();
            }
        }
        assert_eq!((red, green), (800, 200));
        if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
            std::fs::write(
                format!("target/native-table-{}-long.png", width.pixels()),
                long,
            )
            .unwrap();
        }
    }
    let html = html_page(&share);
    assert!(
        html.contains("rowspan=\"0\"")
            && html.contains("colspan=\"2\"")
            && html.contains("align=\"right\"")
            && html.contains("FINAL ROW")
    );
}

#[test]
fn share_content_native_html_projection_keeps_styles_images_math_and_literal_text() {
    use markdown::mdast::Node;
    let uri = format!("{ATTACHMENT_URI_PREFIX}still");
    let source = format!(
        "Before <strong>粗体 **Markdown** <em>inner</em> $x^2$</strong> after <img src='{uri}' alt='one'> end<br>next\n\n<div><h2>Heading</h2><p>prefix <b>bold <i>both</i></b> suffix &lt;b&gt;literal&lt;/b&gt;</p><table><tr><th>Key</th><th>Figure</th></tr><tr><td>Value</td><td><img src='{uri}'></td></tr></table><script>HIDDEN</script></div>"
    );
    let root = markup::for_image(&source).unwrap();
    let mut pending = vec![&root];
    let (mut images, mut math, mut strong, mut emphasis, mut tables, mut breaks) =
        (0, 0, 0, 0, 0, 0);
    let mut texts = String::new();
    while let Some(node) = pending.pop() {
        match node {
            Node::Image(i) => {
                assert_eq!(i.url, uri);
                images += 1;
            }
            Node::InlineMath(_) => math += 1,
            Node::Strong(_) => strong += 1,
            Node::Emphasis(_) => emphasis += 1,
            Node::Table(_) => tables += 1,
            Node::Break(_) => breaks += 1,
            Node::Text(t) => texts.push_str(&t.value),
            Node::Html(_) => panic!("raw HTML remains"),
            _ => {}
        }
        if let Some(children) = node.children() {
            pending.extend(children.iter().rev());
        }
    }
    assert_eq!((images, math, tables), (2, 1, 1));
    assert!(strong >= 2 && emphasis >= 2 && breaks >= 1);
    for text in [
        "Before",
        "粗体",
        "Markdown",
        "inner",
        "after",
        "end",
        "next",
        "Heading",
        "prefix",
        "bold",
        "both",
        "suffix",
        "<b>literal</b>",
        "Value",
    ] {
        assert!(texts.contains(text), "{text}: {texts}");
    }
    assert!(!texts.contains("HIDDEN") && !texts.contains("WispHtml"));
}

#[test]
fn share_content_html_keeps_footnote_links_and_native_tables_keep_empty_cells() {
    use markdown::mdast::Node;
    let mut share = prepared();
    share.rows = vec![row("assistant", "A claim[^1].\n\n[^1]: Supporting note.")];
    share.rows.push(row(
        "assistant",
        "Another claim[^1].\n\n[^1]: Different note.",
    ));
    let html = html_page(&share);
    for row in [0, 1] {
        assert!(html.contains(&format!("href=\"#share-content-r{row}-user-content-fn-1\"")));
        assert!(html.contains(&format!("id=\"share-content-r{row}-user-content-fn-1\"")));
        assert!(html.contains(&format!(
            "href=\"#share-content-r{row}-user-content-fnref-1\""
        )));
        assert!(html.contains(&format!("id=\"share-content-r{row}-user-content-fnref-1\"")));
    }
    let tree = markup::for_image("<table><tr><th>A</th><th></th><th>C</th></tr><tr><td></td><td>B</td><td></td></tr></table>").unwrap();
    let mut pending = vec![&tree];
    let mut found = false;
    while let Some(node) = pending.pop() {
        if let Node::Table(t) = node {
            found = true;
            assert_eq!(t.children.len(), 2);
            for row in &t.children {
                assert_eq!(row.children().unwrap().len(), 3);
            }
            assert_eq!(t.children[1].children().unwrap()[1].to_string(), "B");
        }
        if let Some(children) = node.children() {
            pending.extend(children);
        }
    }
    assert!(found);
}

#[test]
fn share_content_png_draws_images_inside_raw_html_and_preserves_code_lookalikes() {
    let mut share = prepared();
    share.rows[0].text = format!(
        "<div><h2>Figures</h2><p>before <strong>bold</strong><img src='{}' alt='figure'> after</p></div>\n\n`<img src='literal'>`\n\nEND",
        share.images[0].uri
    );
    let bytes = Format::Png
        .encode_prepared("HTML figures", &share, false, ImageWidth::parse("320"))
        .unwrap();
    let (_, _, rgb) = decoded_rgb(&bytes);
    assert!(rgb.chunks_exact(3).filter(|p| *p == [255, 0, 0]).count() > 10_000);
    if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
        std::fs::write("target/share-images-html.png", bytes).unwrap();
    }
    let root =
        markup::for_image("`<img src=x>`\n\n<code>literal $x$</code>\n\n<div>\\(raw\\)</div>")
            .unwrap();
    assert!(
        format!("{root:?}").contains("InlineCode") && !format!("{root:?}").contains("InlineMath")
    );
    assert!(markup::for_image(&"<div>".repeat(140)).is_err());
}

#[test]
fn share_content_rejects_invalid_resources_and_keeps_missing_image_alternatives() {
    let mut share = prepared();
    share.images[0].png = b"bad PNG".to_vec();
    assert!(
        Format::Png
            .encode_prepared("Title", &share, false, ImageWidth::default())
            .is_err()
    );
    assert!(
        Format::Html
            .encode_prepared("Title", &share, false, ImageWidth::default())
            .is_err()
    );
    let mut share = prepared();
    share.images.clear();
    share.animations.clear();
    share.notices.push("Image unavailable <literal>".into());
    let html = html_page(&share);
    assert!(
        html.contains("[still]")
            && html.contains("[animation]")
            && html.contains("Image unavailable &lt;literal&gt;")
    );
    assert!(!html.contains(ATTACHMENT_URI_PREFIX));
    assert!(
        Format::Png
            .encode_prepared("Title", &share, false, ImageWidth::default())
            .is_ok()
    );
    share.rows.clear();
    assert!(
        Format::Html
            .encode_prepared("Title", &share, false, ImageWidth::default())
            .is_err()
    );
}

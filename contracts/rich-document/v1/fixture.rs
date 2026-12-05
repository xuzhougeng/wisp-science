//! Synthetic document packages for native preview tests; no external resources.
#![allow(dead_code)]
use std::io::{Cursor, Write};

pub fn archive(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        zip.start_file(
            *name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub fn png() -> Vec<u8> {
    // One RGBA red pixel, generated with Python's struct/zlib (no image tool).
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f00050001ff89993d1d0000000049454e44ae426082".as_bytes().chunks_exact(2).map(|pair|
        u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect()
}

pub fn docx() -> Vec<u8> {
    docx_image("figure.png", &png())
}

pub fn docx_image(name: &str, image: &[u8]) -> Vec<u8> {
    let image_run = "<w:r><w:drawing><wp:docPr id='1' name='Picture' descr='实验图'/><a:blip r:embed='fig'/></w:drawing></w:r>";
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
        <w:body><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Before &amp; 中文</w:t></w:r>{image_run}<w:r><w:t>After</w:t></w:r></w:p>
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r>{image_run}</w:p></w:tc></w:tr></w:tbl>
        <w:p><w:r><w:drawing><wp:docPr id="2" name="External" descr="External figure"/><a:blip r:link="ext"/></w:drawing></w:r></w:p>
        </w:body></w:document>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="fig" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/{name}"/>
        <Relationship Id="ext" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" TargetMode="External" Target="https://example.invalid/never-fetch.png"/>
        </Relationships>"#
    );
    archive(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        (&format!("word/media/{name}"), image),
    ])
}

pub fn pptx() -> Vec<u8> {
    let presentation = br#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="257" r:id="second"/><p:sldId id="256" r:id="first"/></p:sldIdLst></p:presentation>"#;
    let rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="first" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="second" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/></Relationships>"#;
    let image_rel = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="fig" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/figure.png"/></Relationships>"#;
    let slide = |name| {
        format!(
            r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:cSld><p:spTree>
        <p:sp><p:txBody><a:p><a:r><a:t>{name}</a:t></a:r></a:p></p:txBody></p:sp>
        <p:pic><p:nvPicPr><p:cNvPr id="1" name="Figure" descr="Slide figure"/></p:nvPicPr><p:blipFill><a:blip r:embed="fig"/></p:blipFill></p:pic>
        </p:spTree></p:cSld></p:sld>"#
        )
    };
    archive(&[
        ("ppt/presentation.xml", presentation),
        ("ppt/_rels/presentation.xml.rels", rels),
        ("ppt/slides/slide1.xml", slide("Second slide").as_bytes()),
        ("ppt/slides/slide2.xml", slide("First slide").as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", image_rel),
        ("ppt/slides/_rels/slide2.xml.rels", image_rel),
        ("ppt/media/figure.png", &png()),
    ])
}

pub fn odf(presentation: bool) -> Vec<u8> {
    let frame = "<draw:frame><draw:image xlink:href='Pictures/figure.png'/></draw:frame>";
    let body = if presentation {
        format!("<office:presentation><draw:page draw:name='Page 1'><draw:frame><draw:text-box><text:p>Before</text:p></draw:text-box></draw:frame>{frame}<draw:frame><draw:text-box><text:p>After</text:p></draw:text-box></draw:frame></draw:page></office:presentation>")
    } else {
        format!("<office:text><text:p>Before {frame} After</text:p></office:text>")
    };
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:xlink="http://www.w3.org/1999/xlink"><office:body>{body}</office:body></office:document-content>"#
    );
    let mime = if presentation {
        "application/vnd.oasis.opendocument.presentation"
    } else {
        "application/vnd.oasis.opendocument.text"
    };
    archive(&[
        ("mimetype", mime.as_bytes()),
        ("content.xml", content.as_bytes()),
        ("Pictures/figure.png", &png()),
    ])
}

pub fn epub() -> Vec<u8> {
    archive(&[("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml",br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#),
        ("OPS/book.opf",br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><manifest><item id="chapter" href="chapter.xhtml" media-type="application/xhtml+xml"/><item id="picture" href="figure.png" media-type="image/png"/></manifest><spine><itemref idref="chapter"/></spine></package>"#),
        ("OPS/chapter.xhtml",br#"<!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml"><body><p>Before <img src="figure.png" alt="EPUB figure"/> After</p></body></html>"#),
        ("OPS/figure.png",&png())])
}

pub fn rtf() -> Vec<u8> {
    let hex: String = png().iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{{\\rtf1 Before {{\\pict\\pngblip {hex}}} After}}").into_bytes()
}

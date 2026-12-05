//! Generated ODF packages for native workbook tests. No office application.
use std::io::{Cursor, Write};

pub fn ods(content: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", content),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub fn document(sheets: &str) -> String {
    format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"><office:body><office:spreadsheet>{sheets}</office:spreadsheet></office:body></office:document-content>"#
    )
}

pub fn basic() -> Vec<u8> {
    ods(&document(
        r#"
      <table:table table:name="结果 &amp; Plan">
        <table:table-header-rows><table:table-row>
          <table:table-cell office:value-type="string"><text:p>中文 <text:span>title</text:span> &amp; &#x1F52C;</text:p><text:p>Next<text:tab/>line<text:s text:c="2"/>end<text:line-break/>done</text:p></table:table-cell>
          <table:table-cell table:number-columns-repeated="2" office:value-type="float" office:value="2.5"/>
          <table:table-cell office:value-type="float" office:value="5" table:formula="of:=SUM([.B1:.C1])"><text:p>5.00</text:p></table:table-cell>
        </table:table-row></table:table-header-rows>
        <table:table-row>
          <table:table-cell table:number-columns-spanned="2" table:number-rows-spanned="2" office:value-type="string"><text:p>Merged</text:p></table:table-cell><table:covered-table-cell/>
          <table:table-cell office:value-type="boolean" office:boolean-value="true"/>
          <table:table-cell office:value-type="date" office:date-value="2026-12-05T08:30:00"/>
          <table:table-cell office:value-type="time" office:time-value="PT1H30M"/>
          <table:table-cell office:value-type="string"><text:p><text:a xlink:href="https://example.invalid/report">Report</text:a></text:p></table:table-cell>
        </table:table-row>
        <table:table-row><table:covered-table-cell table:number-columns-repeated="2"/><table:table-cell office:value-type="string"><text:p><text:a xlink:href="file:///private">blocked</text:a></text:p><office:annotation><text:p>private annotation</text:p></office:annotation></table:table-cell></table:table-row>
      </table:table>
      <table:table table:name="空表"/>
    "#,
    ))
}

pub fn styled_document(styles: &str, sheets: &str) -> String {
    document(sheets)
        .replace("<office:body>", &format!("<office:automatic-styles>{styles}</office:automatic-styles><office:body>"))
        .replace("xmlns:draw=", "xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" xmlns:draw=")
}

pub fn with_styles_file(common: &str, automatic: &str, sheets: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let content = styled_document(automatic, sheets);
    let styles = styled_document(common, "")
        .replace("office:document-content", "office:document-styles")
        .replace("office:automatic-styles", "office:styles");
    for (name, text) in [
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", content.as_str()),
        ("styles.xml", styles.as_str()),
        (
            "META-INF/manifest.xml",
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/><manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/></manifest:manifest>"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub fn formatted() -> Vec<u8> {
    let styles = r#"
      <number:percentage-style style:name="Np"><number:number number:decimal-places="2"/><number:text>%</number:text></number:percentage-style>
      <number:currency-style style:name="Nc"><number:currency-symbol>$</number:currency-symbol><number:number number:grouping="true" number:decimal-places="2"/></number:currency-style>
      <number:number-style style:name="Ns"><number:scientific-number number:decimal-places="2" number:min-exponent-digits="2" number:forced-exponent-sign="true"/></number:number-style>
      <number:number-style style:name="Nf"><number:fraction number:min-numerator-digits="1" number:min-denominator-digits="1"/></number:number-style>
      <number:time-style style:name="Nt" number:truncate-on-overflow="false"><number:hours number:style="long"/><number:text>:</number:text><number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long"/></number:time-style>
      <number:date-style style:name="Nd"><number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/><number:text> </number:text><number:hours number:style="long"/><number:text>:</number:text><number:minutes number:style="long"/></number:date-style>
      <number:number-style style:name="Nu"><number:number number:decimal-places="1"/><number:text> µg</number:text></number:number-style>
      <number:number-style style:name="Npos"><number:number number:decimal-places="2"/></number:number-style>
      <number:number-style style:name="Nneg"><number:text>(</number:text><number:number number:decimal-places="2"/><number:text>)</number:text><style:map style:condition="value()&gt;=0" style:apply-style-name="Npos"/></number:number-style>
      <number:number-style style:name="Ne"><number:number number:min-integer-digits="4"><number:embedded-text number:position="2">中</number:embedded-text></number:number></number:number-style>
    "#;
    let bindings = [("p", "Np"), ("c", "Nc"), ("s", "Ns"), ("f", "Nf"), ("t", "Nt"), ("d", "Nd"), ("u", "Nu"), ("neg", "Nneg"), ("e", "Ne")].iter().map(|(name, data)| format!(r#"<style:style style:name="{name}" style:family="table-cell" style:data-style-name="{data}"/>"#)).collect::<String>();
    let sheets = r#"<table:table table:name="Formats"><table:table-row>
      <table:table-cell table:style-name="p" office:value-type="percentage" office:value="0.125"></table:table-cell>
      <table:table-cell table:style-name="c" office:value-type="currency" office:value="1234.5"></table:table-cell>
      <table:table-cell table:style-name="s" office:value-type="float" office:value="12345"></table:table-cell>
      <table:table-cell table:style-name="f" office:value-type="float" office:value="1.5"></table:table-cell>
      <table:table-cell table:style-name="t" office:value-type="time" office:time-value="PT36H30M"></table:table-cell>
      <table:table-cell table:style-name="d" office:value-type="date" office:date-value="2026-12-05T08:30:00"></table:table-cell>
      <table:table-cell table:style-name="u" office:value-type="float" office:value="1.25"></table:table-cell>
      <table:table-cell table:style-name="neg" office:value-type="float" office:value="-2.5"></table:table-cell>
      <table:table-cell table:style-name="neg" office:value-type="float" office:value="0"></table:table-cell>
      <table:table-cell table:style-name="e" office:value-type="float" office:value="1234"></table:table-cell>
    </table:table-row><table:table-row>
      <table:table-cell table:style-name="p" office:value-type="percentage" office:value="0.25" table:formula="of:=[.A1]*2"></table:table-cell>
      <table:table-cell table:style-name="u" office:value-type="float" office:value="1.25"><text:p>1,25 µg (saved)</text:p></table:table-cell>
    </table:table-row></table:table>"#;
    with_styles_file(styles, &bindings, sheets)
}

//! Generated in-memory Office fixtures; no network or office application.
use std::io::{Cursor, Write};

pub fn xlsx(first_sheet: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let entries = [
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Results" sheetId="1" r:id="rId1"/><sheet name="空表" sheetId="2" r:id="rId2"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#,
        ),
        ("xl/worksheets/sheet1.xml", first_sheet),
        (
            "xl/worksheets/sheet2.xml",
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#,
        ),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="link1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.invalid/results" TargetMode="External"/><Relationship Id="link2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="file:///private/secret" TargetMode="External"/></Relationships>"#,
        ),
    ];
    for (name, text) in entries {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub fn basic() -> Vec<u8> {
    xlsx(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><dimension ref="A1:E4"/><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>中文标题</t></is></c><c r="C1"><f>SUM(C2:C3)</f><v>5</v></c></row><row r="2"><c r="C2"><v>2</v></c><c r="E2" t="b"><v>1</v></c></row><row r="3"><c r="C3"><v>3</v></c><c r="E3" t="e"><v>#DIV/0!</v></c></row><row r="4"><c r="D4" s="1"><v>45000</v></c></row></sheetData><mergeCells count="1"><mergeCell ref="A1:B2"/></mergeCells><hyperlinks><hyperlink ref="C1" r:id="link1"/><hyperlink ref="E2" r:id="link2"/></hyperlinks></worksheet>"#,
    )
}

pub fn with_styles(sheet: &str, styles: &str, date1904: bool) -> Vec<u8> {
    use std::io::Read;
    let mut original = zip::ZipArchive::new(Cursor::new(xlsx(sheet))).unwrap();
    let mut output = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for at in 0..original.len() {
        let mut entry = original.by_index(at).unwrap();
        let name = entry.name().to_owned();
        let mut source = String::new();
        entry.read_to_string(&mut source).unwrap();
        if name == "xl/styles.xml" {
            source = styles.into();
        }
        if date1904 && name == "xl/workbook.xml" {
            source = source.replace("<sheets>", "<workbookPr date1904=\"1\"/><sheets>");
        }
        output
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        output.write_all(source.as_bytes()).unwrap();
    }
    output.finish().unwrap().into_inner()
}

pub fn formatted() -> Vec<u8> {
    with_styles(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
        <row r="1"><c r="A1" s="1"><v>0.125</v></c><c r="B1" s="2"><v>1234.5</v></c><c r="C1" s="3"><v>12345</v></c><c r="D1" s="4"><v>2.5</v></c><c r="E1" s="5"><v>1.25</v></c><c r="F1" s="6"><v>-1.25</v></c><c r="G1" s="6"><v>0</v></c><c r="H1" s="7"><v>45000</v></c><c r="I1"><v>0.1234567890123456</v></c></row>
        <row r="2"><c r="A2" s="1"><f>A1*2</f><v>0.25</v></c><c r="B2" s="7"><v>60</v></c><c r="C2" t="b"><v>1</v></c><c r="D2" t="e"><v>#DIV/0!</v></c><c r="E2" t="inlineStr"><is><t>&lt;literal&gt;</t></is></c></row>
        </sheetData></worksheet>"#,
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="7">
        <numFmt numFmtId="164" formatCode="0.00%"/><numFmt numFmtId="165" formatCode="$#,##0.00"/><numFmt numFmtId="166" formatCode="0.00E+00"/>
        <numFmt numFmtId="167" formatCode="[h]:mm:ss"/><numFmt numFmtId="168" formatCode="0.0&quot; µg&quot;"/>
        <numFmt numFmtId="169" formatCode="0.0;[Red](0.0);&quot;—&quot;;@"/><numFmt numFmtId="170" formatCode="yyyy-mm-dd"/>
        </numFmts><cellXfs count="8"><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="165"/><xf numFmtId="166"/><xf numFmtId="167"/><xf numFmtId="168"/><xf numFmtId="169"/><xf numFmtId="170"/></cellXfs></styleSheet>"#,
        false,
    )
}

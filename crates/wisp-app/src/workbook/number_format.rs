//! XLSX formatting metadata stays sparse. Values/formulas are still read by
//! Calamine; only the already-vendored SSF formatter receives data-only values.
use super::*;
use quick_xml::{
    encoding::Decoder,
    events::{BytesStart, Event},
};
use serde::Serialize;
use serde_json::{json, Value};

const ERROR: &str = "Workbook number formats exceed the preview limits.";
const MAX_STYLES: usize = 65_536;
const MAX_EVENTS: usize = 1_000_000;
pub(super) type Values = BTreeMap<(u32, u32), (Value, &'static str)>;

pub(super) fn value(value: &DataRef<'_>) -> Option<(Value, &'static str)> {
    Some(match value {
        DataRef::Int(value) => (json!(value), "n"),
        DataRef::Float(value) if value.is_finite() => (json!(value), "n"),
        DataRef::DateTime(value) if value.as_f64().is_finite() => (json!(value.as_f64()), "n"),
        DataRef::Bool(value) => (json!(value), "b"),
        DataRef::Error(_) | DataRef::Empty => (Value::Null, "skip"),
        // Text values already have their bounded fallback in Cell.
        DataRef::DateTimeIso(value) if value.len() <= MAX_CELL_TEXT => (json!(value), "d"),
        _ => return None,
    })
}

fn attr(tag: &BytesStart<'_>, key: &[u8], decoder: Decoder) -> Result<Option<String>> {
    for attr in tag.attributes() {
        let attr = attr?;
        if attr.key.local_name().as_ref() == key {
            return Ok(Some(
                attr.decoded_and_normalized_value(quick_xml::XmlVersion::Implicit1_0, decoder)?
                    .into_owned(),
            ));
        }
    }
    Ok(None)
}

fn walk(
    bytes: &[u8],
    events: &mut usize,
    mut visit: impl FnMut(Event<'_>, usize, Decoder) -> Result<bool>,
) -> Result<()> {
    let mut xml = quick_xml::Reader::from_reader(bytes);
    xml.config_mut().expand_empty_elements = true;
    let mut depth = 0usize;
    loop {
        let event = xml.read_event()?;
        *events += 1;
        ensure!(*events <= MAX_EVENTS, "{ERROR}");
        match &event {
            Event::Start(_) => {
                depth += 1;
                ensure!(depth <= 128, "{ERROR}");
            }
            Event::DocType(_) => anyhow::bail!("{ERROR}"),
            Event::Eof => {
                ensure!(depth == 0, "{ERROR}");
                break;
            }
            _ => (),
        }
        let closing = matches!(event, Event::End(_));
        if !visit(event, depth, xml.decoder())? {
            break;
        }
        if closing {
            depth = depth.checked_sub(1).context(ERROR)?;
        }
    }
    Ok(())
}

fn entry(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, path: &str) -> Result<Option<Vec<u8>>> {
    // Match Calamine's ZIP-name compatibility without touching the filesystem.
    let path = archive
        .file_names()
        .filter(|name| name.replace('\\', "/").eq_ignore_ascii_case(path))
        .last()
        .map(str::to_owned);
    let Some(path) = path else {
        return Ok(None);
    };
    let mut file = match archive.by_name(&path) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_SOURCE_BYTES, "{ERROR}");
    Ok(Some(bytes))
}

fn relationships(bytes: &[u8], events: &mut usize) -> Result<BTreeMap<String, (String, String)>> {
    let mut rels = BTreeMap::new();
    let mut text = 0;
    walk(bytes, events, |event, depth, decoder| {
        if let Event::Start(tag) = event {
            if depth == 2
                && tag.local_name().as_ref() == b"Relationship"
                && attr(&tag, b"TargetMode", decoder)?.as_deref() != Some("External")
            {
                if let (Some(id), Some(target), Some(kind)) = (
                    attr(&tag, b"Id", decoder)?,
                    attr(&tag, b"Target", decoder)?,
                    attr(&tag, b"Type", decoder)?,
                ) {
                    text += id.len() + target.len() + kind.len();
                    ensure!(rels.len() < MAX_STYLES && text <= MAX_TEXT, "{ERROR}");
                    rels.insert(id, (target, kind));
                }
            }
        }
        Ok(true)
    })?;
    Ok(rels)
}

fn relative(base: &str, target: &str) -> Result<String> {
    // These are ZIP member names, never filesystem paths or network locations.
    ensure!(!target.contains(':') && !target.contains('\\'), "{ERROR}");
    let combined = if target.starts_with('/') {
        target.to_owned()
    } else {
        format!("{base}{target}")
    };
    let mut parts = Vec::new();
    for part in combined.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                ensure!(parts.pop().is_some(), "{ERROR}");
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

struct Metadata {
    paths: BTreeMap<String, String>,
    formats: Vec<Value>,
}

fn metadata(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, events: &mut usize) -> Result<Metadata> {
    let root = relationships(&entry(archive, "_rels/.rels")?.context(ERROR)?, events)?;
    let workbook = root
        .values()
        .find(|(_, kind)| kind.ends_with("/officeDocument"))
        .context(ERROR)?;
    let workbook = relative("", &workbook.0)?;
    let (base, name) = workbook
        .rsplit_once('/')
        .map_or((String::new(), workbook.as_str()), |(base, name)| {
            (format!("{base}/"), name)
        });
    let rels = relationships(
        &entry(archive, &format!("{base}_rels/{name}.rels"))?.context(ERROR)?,
        events,
    )?;
    let mut paths = BTreeMap::new();
    let mut names = 0;
    walk(
        &entry(archive, &workbook)?.context(ERROR)?,
        events,
        |event, depth, decoder| {
            if let Event::Start(tag) = event {
                if depth == 3 && tag.local_name().as_ref() == b"sheet" {
                    if let (Some(name), Some(id)) =
                        (attr(&tag, b"name", decoder)?, attr(&tag, b"id", decoder)?)
                    {
                        if let Some((path, _)) = rels
                            .get(&id)
                            .filter(|(_, kind)| kind.ends_with("/worksheet"))
                        {
                            names += name.len() + path.len();
                            ensure!(paths.len() < MAX_STYLES && names <= MAX_TEXT, "{ERROR}");
                            paths.insert(name, relative(&base, path)?);
                        }
                    }
                }
            }
            Ok(true)
        },
    )?;
    let style_path = rels
        .values()
        .find(|(_, kind)| kind.ends_with("/styles"))
        .map(|(path, _)| relative(&base, path))
        .transpose()?
        .unwrap_or_else(|| format!("{base}styles.xml"));
    let mut custom = BTreeMap::new();
    let mut styles = Vec::new();
    let mut text = 0;
    let mut xfs = None;
    if let Some(bytes) = entry(archive, &style_path)? {
        walk(&bytes, events, |event, depth, decoder| {
            match event {
                Event::Start(tag) => match tag.local_name().as_ref() {
                    b"numFmt" if depth == 3 => {
                        if let (Some(id), Some(code)) = (
                            attr(&tag, b"numFmtId", decoder)?,
                            attr(&tag, b"formatCode", decoder)?,
                        ) {
                            text += code.len();
                            ensure!(
                                code.len() <= MAX_CELL_TEXT
                                    && text <= MAX_TEXT
                                    && custom.len() < MAX_STYLES,
                                "{ERROR}"
                            );
                            custom.insert(id.parse::<u32>()?, code);
                        }
                    }
                    b"cellXfs" if depth == 2 => xfs = Some(depth),
                    b"xf" if xfs == Some(depth - 1) => {
                        ensure!(styles.len() < MAX_STYLES, "{ERROR}");
                        styles.push(
                            attr(&tag, b"numFmtId", decoder)?
                                .map_or(Ok(0), |id| id.parse::<u32>())?,
                        );
                    }
                    _ => (),
                },
                Event::End(_) if xfs == Some(depth) => xfs = None,
                _ => (),
            }
            Ok(true)
        })?;
    }
    let mut formats = Vec::new();
    let mut resolved_text = 0;
    for id in styles {
        let format = if let Some(code) = custom.get(&id) {
            resolved_text += code.len();
            ensure!(resolved_text <= MAX_TEXT, "{ERROR}");
            json!(code)
        } else {
            json!(id)
        };
        formats.push(format);
    }
    Ok(Metadata { paths, formats })
}

fn coordinate(address: &str) -> Option<(u32, u32)> {
    let split = address.find(|ch: char| !ch.is_ascii_alphabetic())?;
    let mut column = 0u32;
    for ch in address[..split].bytes() {
        column = column
            .checked_mul(26)?
            .checked_add(u32::from(ch.to_ascii_uppercase() - b'A') + 1)?;
    }
    Some((
        address[split..].parse::<u32>().ok()?.checked_sub(1)?,
        column.checked_sub(1)?,
    ))
}

fn cell_styles(
    bytes: &[u8],
    sheet: &Sheet,
    events: &mut usize,
) -> Result<BTreeMap<(u32, u32), u32>> {
    let mut styles = BTreeMap::new();
    let (mut row, mut column, mut scanned) = (0u32, 0u32, 0usize);
    walk(bytes, events, |event, depth, decoder| {
        match event {
            Event::Start(tag) if depth == 3 && tag.local_name().as_ref() == b"row" => {
                if let Some(at) = attr(&tag, b"r", decoder)? {
                    row = at.parse::<u32>()?.checked_sub(1).context(ERROR)?;
                }
            }
            Event::Start(tag) if depth == 4 && tag.local_name().as_ref() == b"c" => {
                if scanned >= MAX_CELLS {
                    return Ok(false);
                }
                scanned += 1;
                let position = match attr(&tag, b"r", decoder)? {
                    Some(address) => coordinate(&address).context(ERROR)?,
                    None => (row, column),
                };
                column = position.1.saturating_add(1);
                if sheet.cell(position.0, position.1).is_some() {
                    let style =
                        attr(&tag, b"s", decoder)?.map_or(Ok(0), |style| style.parse::<u32>())?;
                    styles.insert(position, style);
                }
            }
            Event::End(tag) if depth == 3 && tag.local_name().as_ref() == b"row" => {
                row = row.saturating_add(1);
                column = 0;
            }
            Event::End(tag) if depth == 2 && tag.local_name().as_ref() == b"sheetData" => {
                return Ok(false)
            }
            _ => (),
        }
        Ok(true)
    })?;
    Ok(styles)
}

#[derive(Serialize)]
struct Input<'a> {
    style: u32,
    value: Value,
    kind: &'static str,
    fallback: &'a str,
}

pub(super) fn apply(
    bytes: &[u8],
    book: &mut Workbook,
    values: &[(String, Values)],
    date1904: bool,
) -> Result<()> {
    if book.sheets.iter().all(|sheet| sheet.cells.is_empty()) {
        return Ok(());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut events = 0;
    let metadata = metadata(&mut archive, &mut events)?;
    let mut inputs = Vec::new();
    let mut reserved = 0;
    for (sheet, (name, values)) in book.sheets.iter().zip(values) {
        reserved += sheet.name.len() + sheet.error.as_ref().map_or(0, String::len);
        reserved += sheet
            .links
            .iter()
            .map(|link| link.target.len())
            .sum::<usize>();
        reserved += sheet
            .cells
            .iter()
            .filter_map(|cell| cell.formula.as_ref())
            .map(String::len)
            .sum::<usize>();
        if sheet.cells.is_empty() {
            continue;
        }
        let path = metadata.paths.get(name).context(ERROR)?;
        let styles = cell_styles(
            &entry(&mut archive, path)?.context(ERROR)?,
            sheet,
            &mut events,
        )?;
        for cell in &sheet.cells {
            let (value, kind) = values
                .get(&(cell.row, cell.column))
                .cloned()
                .unwrap_or((json!(cell.text), "s"));
            inputs.push(Input {
                style: *styles.get(&(cell.row, cell.column)).unwrap_or(&0),
                value,
                kind,
                fallback: &cell.text,
            });
        }
    }
    ensure!(reserved <= MAX_TEXT, "{ERROR}");
    let request = json!({ "cells": inputs, "formats": metadata.formats, "date1904": date1904, "budget": MAX_TEXT - reserved, "string": MAX_CELL_TEXT }).to_string();
    let output = binary::format_values(&request).context(ERROR)?;
    #[derive(serde::Deserialize)]
    struct Shown {
        text: String,
        truncated: bool,
    }
    let shown: Vec<Shown> = serde_json::from_str(&output)?;
    ensure!(shown.len() == inputs.len(), "{ERROR}");
    drop(inputs);
    let mut shown = shown.into_iter();
    for sheet in &mut book.sheets {
        for cell in &mut sheet.cells {
            let shown = shown.next().context(ERROR)?;
            reserved += shown.text.len();
            ensure!(
                shown.text.len() <= MAX_CELL_TEXT && reserved <= MAX_TEXT,
                "{ERROR}"
            );
            cell.text = shown.text;
            sheet.truncated |= shown.truncated;
        }
        book.truncated |= sheet.truncated;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::fixture;
    use super::*;

    #[test]
    fn workbook_formats_preserve_percent_currency_scientific_dates_and_cached_formulas() {
        let book = super::super::read(&fixture::formatted()).unwrap();
        assert!(!book.truncated);
        let sheet = &book.sheets[0];
        let shown = (0..9)
            .map(|column| sheet.cell(0, column).unwrap().text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            [
                "12.50%",
                "$1,234.50",
                "1.23E+04",
                "60:00:00",
                "1.3 µg",
                "(1.3)",
                "—",
                "2023-03-15",
                "0.123456789"
            ]
        );
        assert_eq!(sheet.cell(1, 0).unwrap().text, "25.00%");
        assert_eq!(sheet.cell(1, 0).unwrap().formula.as_deref(), Some("A1*2"));
        assert_eq!(sheet.cell(1, 1).unwrap().text, "1900-02-29");
        assert_eq!(sheet.cell(1, 2).unwrap().text, "TRUE");
        assert_eq!(sheet.cell(1, 3).unwrap().text, "#DIV/0!");
        assert_eq!(sheet.cell(1, 4).unwrap().text, "<literal>");
    }

    #[test]
    fn workbook_formats_handle_1904_epoch_builtin_formats_and_implicit_coordinates() {
        let bytes = fixture::with_styles(
            r#"<worksheet><sheetData><row r="2"><c s="1"><v>0</v></c><c s="2"><v>0.125</v></c><c s="3"><v>0.5</v></c></row><row><c s="1"><v>1</v></c></row></sheetData></worksheet>"#,
            r#"<styleSheet><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="9"/><xf numFmtId="20"/></cellXfs></styleSheet>"#,
            true,
        );
        let book = super::super::read(&bytes).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(sheet.cell(1, 0).unwrap().text, "1/1/04");
        assert_eq!(sheet.cell(1, 1).unwrap().text, "13%");
        assert_eq!(sheet.cell(1, 2).unwrap().text, "12:00");
        assert_eq!(sheet.cell(2, 0).unwrap().text, "1/2/04");
    }

    #[test]
    fn workbook_formats_iso_dates_match_legacy_in_both_epochs_without_timezone_drift() {
        for date1904 in [false, true] {
            let bytes = fixture::with_styles(
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" s="1" t="d"><v>2026-12-05T08:30:00</v></c><c r="B1" t="d"><v>2026-12-05</v></c><c r="C1" s="1" t="d"><v>2026-12-05T08:30:00+08:00</v></c><c r="D1" s="2"><v>0.125</v></c><c r="E1" s="3" t="b"><v>1</v></c><c r="F1" s="3" t="e"><v>#DIV/0!</v></c></row></sheetData></worksheet>"#,
                r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts><numFmt numFmtId="164" formatCode="yyyy-mm-dd hh:mm:ss"/><numFmt numFmtId="165" formatCode="0;0;0;&quot;str: &quot;@"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="10"/><xf numFmtId="165"/></cellXfs></styleSheet>"#,
                date1904,
            );
            let native = super::super::read(&bytes).unwrap();
            let legacy = binary::read(&bytes).unwrap();
            assert_eq!(native.sheets[0].cells, legacy.sheets[0].cells);
            assert_eq!(
                native.sheets[0].cell(0, 0).unwrap().text,
                "2026-12-05 08:30:00"
            );
            assert_eq!(
                native.sheets[0].cell(0, 2).unwrap().text,
                "2026-12-05 00:30:00"
            );
        }
        assert!(value(&DataRef::Float(f64::NAN)).is_none());
        assert!(value(&DataRef::Float(f64::INFINITY)).is_none());
    }

    #[test]
    fn workbook_formats_support_nonstandard_zip_paths_and_namespace_prefixes() {
        use std::io::Write;
        let mut original = zip::ZipArchive::new(Cursor::new(fixture::formatted())).unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for at in 0..original.len() {
            let mut file = original.by_index(at).unwrap();
            let name = file.name().replace("xl/", "Custom/");
            let mut xml = String::new();
            file.read_to_string(&mut xml).unwrap();
            xml = xml.replace("xl/", "Custom/");
            if name == "Custom/styles.xml" {
                for name in ["styleSheet", "numFmts", "numFmt", "cellXfs", "xf"] {
                    xml = xml
                        .replace(&format!("<{name}"), &format!("<x:{name}"))
                        .replace(&format!("</{name}>"), &format!("</x:{name}>"));
                }
                xml = xml.replace("xmlns=", "xmlns:x=");
            }
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        let book = super::super::read(&zip.finish().unwrap().into_inner()).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "12.50%");
        assert_eq!(book.sheets[0].cell(0, 7).unwrap().text, "2023-03-15");
    }

    #[test]
    fn workbook_formats_zip_member_lookup_matches_reader_case_and_separator_rules() {
        use std::io::Write;
        let mut original = zip::ZipArchive::new(Cursor::new(fixture::formatted())).unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for at in 0..original.len() {
            let mut file = original.by_index(at).unwrap();
            let name = file.name().to_ascii_uppercase().replace('/', "\\");
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&bytes).unwrap();
        }
        let book = super::super::read(&zip.finish().unwrap().into_inner()).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "12.50%");
    }

    #[test]
    fn workbook_formats_limit_metadata_and_xml_without_dense_allocations() {
        let sheet = "<worksheet><sheetData><row><c><v>1</v></c></row></sheetData></worksheet>";
        for styles in [
            format!("<styleSheet><numFmts><numFmt numFmtId='164' formatCode='{}'/></numFmts></styleSheet>", "x".repeat(MAX_CELL_TEXT + 1)),
            format!("<styleSheet><cellXfs>{}</cellXfs></styleSheet>", "<xf/>".repeat(MAX_STYLES + 1)),
            format!("<styleSheet><numFmts><numFmt numFmtId='164' formatCode='{}'/></numFmts><cellXfs>{}</cellXfs></styleSheet>", "x".repeat(MAX_CELL_TEXT), "<xf numFmtId='164'/>".repeat(MAX_TEXT/MAX_CELL_TEXT + 1)),
        ] {
            let result = super::super::read(&fixture::with_styles(sheet, &styles, false));
            assert!(result.is_err());
        }
        let mut events = MAX_EVENTS;
        assert!(walk(b"<x/>", &mut events, |_, _, _| Ok(true)).is_err());
        let deep = format!("{}{}", "<x>".repeat(129), "</x>".repeat(129));
        assert!(walk(deep.as_bytes(), &mut 0, |_, _, _| Ok(true)).is_err());
        assert!(
            walk(b"<!DOCTYPE x [<!ENTITY e 'x'>]><x/>", &mut 0, |_, _, _| Ok(
                true
            ))
            .is_err()
        );
        assert!(relative("xl/", "https://example.invalid/styles.xml").is_err());
        assert!(relative("xl/", "../../styles.xml").is_err());
        assert_eq!(relative("xl/", "../styles.xml").unwrap(), "styles.xml");
    }

    #[test]
    fn workbook_formats_invalid_codes_fall_back_and_output_budgets_preserve_utf8() {
        let request = json!({
            "formats": ["0.00%", "0.0\" µg\"", "bad-invalid-format"],
            "cells": [
                {"value": 1.25, "kind": "n", "style": 2, "fallback": "raw"},
                {"value": 1.25, "kind": "n", "style": 1, "fallback": "1.25"},
                {"value": 0.5, "kind": "n", "style": 0, "fallback": "0.5"},
            ],
            "date1904": false, "string": 4096, "budget": 8,
        });
        let shown: Vec<Value> =
            serde_json::from_str(&binary::format_values(&request.to_string()).unwrap()).unwrap();
        assert_eq!(shown[0]["text"], "raw");
        assert_eq!(shown[1]["text"], "1.3 "); // the two-byte µ cannot fit in the one byte left
        assert_eq!(shown[2]["text"], "5");
        assert_eq!(shown[1]["truncated"], true);
        assert_eq!(shown[2]["truncated"], true);
    }
}

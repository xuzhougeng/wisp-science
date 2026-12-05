//! Bounded sparse workbook reads. Call on a worker, never the UI thread.
use anyhow::{ensure, Context, Result};
use calamine::{expand_shared_formula, DataRef, Dimensions, Reader, Xlsx, XlsxFormulaMetadata};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
    path::Path,
};
use wisp_dto::workbook_preview::{Cell, Link, Region, Sheet, Workbook, MAX_SOURCE_BYTES};

mod binary;
mod number_format;
mod ods;

const MAX_SHEETS: usize = 128;
const MAX_ROWS: u32 = 10_000;
const MAX_COLUMNS: u32 = 256;
const MAX_CELLS: usize = 20_000;
const MAX_REGIONS: usize = 4_096;
const MAX_TEXT: usize = 4 * 1024 * 1024;
const MAX_CELL_TEXT: usize = 4_096;
const MAX_UNPACKED: u64 = 128 * 1024 * 1024;

pub fn is_workbook(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "xlsx" | "xlsm" | "xls" | "xlsb" | "ods"
            )
        })
}

fn preflight(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() as u64 <= MAX_SOURCE_BYTES,
        "Workbook exceeds the 32 MiB preview limit."
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    ensure!(
        archive.len() <= 4096,
        "Workbook archive exceeds the preview limits."
    );
    let mut total = 0;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        ensure!(
            file.size() <= MAX_SOURCE_BYTES,
            "Workbook archive exceeds the preview limits."
        );
        let size = file.size();
        total += size;
        ensure!(
            total <= MAX_UNPACKED,
            "Workbook archive exceeds the preview limits."
        );
        if file
            .name()
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("sharedStrings.xml"))
        {
            let mut bytes = Vec::new();
            (&mut file).take(size + 1).read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 == size,
                "Workbook archive is incomplete."
            );
            check_shared_strings(&bytes)?;
        } else {
            let read = std::io::copy(&mut file.take(size + 1), &mut std::io::sink())?;
            ensure!(read == size, "Workbook archive is incomplete.");
        }
    }
    Ok(())
}

// Calamine reserves uniqueCount before reading strings. Validate that hint and
// the actual entries first, including self-closing and namespace-prefixed tags.
fn check_shared_strings(bytes: &[u8]) -> Result<()> {
    use quick_xml::events::Event;
    const MAX_STRINGS: usize = 1_000_000;
    let mut xml = quick_xml::Reader::from_reader(bytes);
    let mut count = 0;
    loop {
        match xml.read_event()? {
            Event::Start(tag) | Event::Empty(tag) => match tag.local_name().as_ref() {
                b"sst" => {
                    for attr in tag.attributes() {
                        let attr = attr?;
                        if attr.key.as_ref() == b"uniqueCount" {
                            let declared = std::str::from_utf8(&attr.value)?.parse::<usize>()?;
                            ensure!(
                                declared <= MAX_STRINGS,
                                "Workbook archive exceeds the preview limits."
                            );
                        }
                    }
                }
                b"si" => {
                    count += 1;
                    ensure!(
                        count <= MAX_STRINGS,
                        "Workbook archive exceeds the preview limits."
                    );
                }
                _ => (),
            },
            Event::Eof => break,
            _ => (),
        }
    }
    Ok(())
}

// The convenience expanded-formula reader allocates a Vec using the untrusted
// shared index. Metadata + a sparse map retains large IDs without that allocation.
fn formula_text(
    metadata: Option<XlsxFormulaMetadata>,
    position: (u32, u32),
    templates: &mut BTreeMap<usize, (String, (u32, u32))>,
    limited: &mut bool,
) -> Result<Option<String>> {
    Ok(match metadata {
        Some(XlsxFormulaMetadata::Normal { formula }) => Some(formula),
        Some(XlsxFormulaMetadata::Shared {
            shared_index,
            range,
            formula,
        }) => {
            if formula.len() <= MAX_CELL_TEXT {
                templates.insert(
                    shared_index,
                    (formula.clone(), range.map_or(position, |range| range.start)),
                );
            } else {
                *limited = true;
            }
            Some(formula)
        }
        Some(XlsxFormulaMetadata::SharedDerived { shared_index }) => {
            if let Some((formula, origin)) = templates.get(&shared_index) {
                Some(expand_shared_formula(formula, *origin, position)?)
            } else {
                *limited = true;
                None
            }
        }
        None => None,
        _ => {
            *limited = true;
            None
        }
    })
}

fn bounded(text: &str, left: &mut usize, limited: &mut bool) -> String {
    let cap = (*left).min(MAX_CELL_TEXT);
    let mut end = text.len().min(cap);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    *limited |= end < text.len();
    *left -= end;
    text[..end].to_owned()
}

fn value_text(value: DataRef<'_>) -> String {
    match value {
        DataRef::Int(value) => value.to_string(),
        DataRef::Float(value) => value.to_string(),
        DataRef::String(value) | DataRef::DateTimeIso(value) | DataRef::DurationIso(value) => value,
        DataRef::SharedString(value) => value.to_owned(),
        DataRef::Bool(value) => if value { "TRUE" } else { "FALSE" }.into(),
        DataRef::DateTime(value) if value.is_duration() => {
            format!("{} hours", value.as_f64() * 24.0)
        }
        DataRef::DateTime(value) => {
            let (year, month, day, hour, minute, second, millis) = value.to_ymd_hms_milli();
            if (hour, minute, second, millis) == (0, 0, 0, 0) {
                format!("{year:04}-{month:02}-{day:02}")
            } else {
                format!(
                    "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03}"
                )
            }
        }
        DataRef::Error(error) => error.to_string(),
        DataRef::Empty => String::new(),
    }
}

fn region(dimensions: Dimensions, limited: &mut bool) -> Option<Region> {
    *limited |= dimensions.end.0 >= MAX_ROWS || dimensions.end.1 >= MAX_COLUMNS;
    if dimensions.start.0 >= MAX_ROWS || dimensions.start.1 >= MAX_COLUMNS {
        return None;
    }
    Some(Region {
        first_row: dimensions.start.0,
        first_column: dimensions.start.1,
        last_row: dimensions.end.0.min(MAX_ROWS - 1),
        last_column: dimensions.end.1.min(MAX_COLUMNS - 1),
    })
}

pub fn safe_link(target: &str) -> Option<String> {
    let url = url::Url::parse(target).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto").then(|| url.to_string())
}

fn sheet(
    book: &mut Xlsx<Cursor<&[u8]>>,
    name: &str,
    left_cells: &mut usize,
    left_text: &mut usize,
    values: &mut number_format::Values,
) -> Result<Sheet> {
    let mut limited = false;
    let raw_merges = book.merge_cells_by_sheet_name(name)?;
    limited |= raw_merges.len() > MAX_REGIONS;
    let merges: Vec<_> = raw_merges
        .into_iter()
        .take(MAX_REGIONS)
        .filter_map(|dim| region(dim, &mut limited))
        .collect();
    let raw_links = book.hyperlinks_by_sheet_name(name)?;
    limited |= raw_links.len() > MAX_REGIONS;
    let links = raw_links
        .into_iter()
        .take(MAX_REGIONS)
        .filter_map(|link| {
            let target = safe_link(link.target.as_deref()?)?;
            if target.len() > MAX_CELL_TEXT || target.len() > *left_text {
                limited = true;
                return None;
            }
            *left_text -= target.len();
            Some(Link {
                region: region(link.range, &mut limited)?,
                target,
            })
        })
        .collect();
    let mut reader = book.worksheet_cells_reader(name)?;
    let declared = reader.dimensions();
    let (mut rows, mut columns) = (
        declared.end.0.saturating_add(1),
        declared.end.1.saturating_add(1),
    );
    let mut cells = BTreeMap::new();
    let mut templates = BTreeMap::new();
    while let Some(cell) = reader.next_cell_with_formula_metadata()? {
        let (row, column) = cell.pos;
        rows = rows.max(row.saturating_add(1));
        columns = columns.max(column.saturating_add(1));
        if *left_cells == 0 || *left_text == 0 {
            limited = true;
            break;
        }
        // Count scanned cells too; a huge out-of-range sparse sheet must stop.
        *left_cells -= 1;
        let formula = formula_text(cell.formula, cell.pos, &mut templates, &mut limited)?;
        if row >= MAX_ROWS || column >= MAX_COLUMNS {
            limited = true;
            continue;
        }
        if let Some(value) = number_format::value(&cell.value) {
            values.insert((row, column), value);
        } else {
            values.remove(&(row, column));
        }
        let text = bounded(&value_text(cell.value), left_text, &mut limited);
        let formula = formula.map(|formula| bounded(&formula, left_text, &mut limited));
        cells.insert(
            (row, column),
            Cell {
                row,
                column,
                text,
                formula,
            },
        );
    }
    for merge in &merges {
        rows = rows.max(merge.last_row + 1);
        columns = columns.max(merge.last_column + 1);
    }
    limited |= rows > MAX_ROWS || columns > MAX_COLUMNS;
    Ok(Sheet {
        name: String::new(),
        rows: rows.clamp(1, MAX_ROWS),
        columns: columns.clamp(1, MAX_COLUMNS),
        original_rows: rows,
        original_columns: columns,
        cells: cells.into_values().collect(),
        merges,
        links,
        truncated: limited,
        error: None,
    })
}

pub fn read(bytes: &[u8]) -> Result<Workbook> {
    ensure!(
        bytes.len() as u64 <= MAX_SOURCE_BYTES,
        "Workbook exceeds the 32 MiB preview limit."
    );
    if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
        || (bytes.len() >= 4 && bytes[0] == 9 && matches!(bytes[1], 0 | 2 | 4 | 8))
    {
        return binary::read(bytes);
    }
    preflight(bytes).context("Cannot preview this workbook")?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    if archive.file_names().any(|name| name == "xl/workbook.bin") {
        return binary::read(bytes);
    }
    let mut mime = String::new();
    if let Ok(file) = archive.by_name("mimetype") {
        file.take(256).read_to_string(&mut mime)?;
    }
    if mime == "application/vnd.oasis.opendocument.spreadsheet" {
        return ods::read(bytes).context("Cannot preview this workbook");
    }
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Workbook> {
        let mut book = Xlsx::new(Cursor::new(bytes))?;
        let date1904 = book.has_1904_epoch();
        let names = book.sheet_names();
        ensure!(!names.is_empty(), "Workbook contains no worksheets.");
        let mut result = Workbook {
            sheets: Vec::new(),
            truncated: names.len() > MAX_SHEETS,
        };
        let (mut left_cells, mut left_text) = (MAX_CELLS, MAX_TEXT);
        // Reserve all tab names before cell text can exhaust the shared budget.
        let names: Vec<_> = names
            .into_iter()
            .take(MAX_SHEETS)
            .map(|name| {
                let shown = bounded(&name, &mut left_text, &mut result.truncated);
                (name, shown)
            })
            .collect();
        let mut formatting = Vec::new();
        for (name, shown) in names {
            let mut values = number_format::Values::new();
            let mut read = match sheet(
                &mut book,
                &name,
                &mut left_cells,
                &mut left_text,
                &mut values,
            ) {
                Ok(sheet) => sheet,
                Err(_) => Sheet {
                    name: String::new(),
                    rows: 1,
                    columns: 1,
                    original_rows: 0,
                    original_columns: 0,
                    cells: vec![],
                    merges: vec![],
                    links: vec![],
                    truncated: false,
                    error: Some("This worksheet could not be read.".into()),
                },
            };
            read.name = shown;
            result.truncated |= read.truncated;
            result.sheets.push(read);
            formatting.push((name, values));
        }
        number_format::apply(bytes, &mut result, &formatting, date1904)?;
        Ok(result)
    }))
    .map_err(|_| anyhow::anyhow!("Workbook parser could not read this file."))?;
    parsed
}

#[cfg(test)]
#[path = "../../../contracts/workbook-preview/v1/fixture.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbook_keeps_sheets_coordinates_cached_values_formulas_dates_and_links() {
        let book = read(&fixture::basic()).unwrap();
        assert_eq!(
            book.sheets
                .iter()
                .map(|sheet| sheet.name.as_str())
                .collect::<Vec<_>>(),
            ["Results", "空表"]
        );
        assert!(!book.truncated);
        let sheet = &book.sheets[0];
        assert_eq!((sheet.rows, sheet.columns), (4, 5));
        assert_eq!(sheet.cell(0, 0).unwrap().text, "中文标题");
        assert_eq!(sheet.cell(0, 2).unwrap().text, "5");
        assert_eq!(
            sheet.cell(0, 2).unwrap().formula.as_deref(),
            Some("SUM(C2:C3)")
        );
        assert_eq!(sheet.cell(1, 4).unwrap().text, "TRUE");
        assert_eq!(sheet.cell(2, 4).unwrap().text, "#DIV/0!");
        assert_eq!(sheet.cell(3, 3).unwrap().text, "3/15/23");
        assert!(sheet.cell(1, 1).is_none());
        assert_eq!(
            sheet.merges,
            [Region {
                first_row: 0,
                first_column: 0,
                last_row: 1,
                last_column: 1
            }]
        );
        assert_eq!(sheet.links.len(), 1);
        assert_eq!(sheet.links[0].target, "https://example.invalid/results");
        assert!(book.sheets[1].cells.is_empty());
        let wire = serde_json::to_string(&book).unwrap();
        assert_eq!(serde_json::from_str::<Workbook>(&wire).unwrap(), book);
    }

    #[test]
    fn workbook_sparse_dimensions_never_materialize_a_dense_grid() {
        let bytes = fixture::xlsx(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:XFD1048576"/><sheetData><row r="1"><c r="A1"><v>7</v></c></row><row r="1048576"><c r="XFD1048576"><v>8</v></c></row></sheetData></worksheet>"#,
        );
        let book = read(&bytes).unwrap();
        let sheet = &book.sheets[0];
        assert!(book.truncated && sheet.truncated);
        assert_eq!((sheet.rows, sheet.columns), (10_000, 256));
        assert_eq!(
            (sheet.original_rows, sheet.original_columns),
            (1_048_576, 16_384)
        );
        assert_eq!(sheet.cells.len(), 1);
        assert_eq!(sheet.cell(0, 0).unwrap().text, "7");
    }

    #[test]
    fn workbook_shared_formulas_are_expanded_without_executing_them() {
        let bytes = fixture::xlsx(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="B1"><f t="shared" si="0" ref="B1:B2">A1+1</f><v>2</v></c></row><row r="2"><c r="B2"><f t="shared" si="0"/><v>3</v></c></row><row r="3"><c r="B3"><f>WEBSERVICE("https://example.invalid")</f></c></row></sheetData></worksheet>"#,
        );
        let book = read(&bytes).unwrap();
        let sheet = &book.sheets[0];
        assert_eq!(sheet.cell(0, 1).unwrap().formula.as_deref(), Some("A1+1"));
        assert_eq!(sheet.cell(1, 1).unwrap().formula.as_deref(), Some("A2+1"));
        assert!(sheet
            .cell(2, 1)
            .unwrap()
            .formula
            .as_ref()
            .unwrap()
            .contains("WEBSERVICE"));
        assert_eq!(sheet.cell(2, 1).unwrap().text, "");
    }

    #[test]
    fn workbook_cell_and_text_limits_are_explicit_and_utf8_safe() {
        let source=format!("<worksheet xmlns='http://schemas.openxmlformats.org/spreadsheetml/2006/main'><sheetData><row r='1'><c r='A1' t='inlineStr'><is><t>{}</t></is></c></row></sheetData></worksheet>", "中文".repeat(4000));
        let book = read(&fixture::xlsx(&source)).unwrap();
        assert!(book.truncated);
        assert!(book.sheets[0].cell(0, 0).unwrap().text.len() <= MAX_CELL_TEXT);
        let cells = (1..=MAX_CELLS + 1)
            .map(|row| format!("<row r='{row}'><c r='A{row}'><v>1</v></c></row>"))
            .collect::<String>();
        let book=read(&fixture::xlsx(&format!("<worksheet xmlns='http://schemas.openxmlformats.org/spreadsheetml/2006/main'><sheetData>{cells}</sheetData></worksheet>"))).unwrap();
        assert!(book.truncated && book.sheets[0].cells.len() <= MAX_ROWS as usize);
    }

    #[test]
    fn workbook_text_budget_preserves_later_worksheet_names() {
        let text = "x".repeat(MAX_CELL_TEXT);
        let cells = (1..=1100)
            .map(|row| {
                format!(
                    "<row r='{row}'><c r='A{row}' t='inlineStr'><is><t>{text}</t></is></c></row>"
                )
            })
            .collect::<String>();
        let source = format!("<worksheet><sheetData>{cells}</sheetData></worksheet>");
        let book = read(&fixture::xlsx(&source)).unwrap();
        assert!(book.truncated);
        assert_eq!(book.sheets[1].name, "空表");
        let text_bytes: usize = book
            .sheets
            .iter()
            .map(|sheet| {
                sheet.name.len()
                    + sheet
                        .cells
                        .iter()
                        .map(|cell| cell.text.len() + cell.formula.as_ref().map_or(0, String::len))
                        .sum::<usize>()
            })
            .sum();
        assert!(text_bytes <= MAX_TEXT);
    }

    fn with_entry(bytes: Vec<u8>, path: &str, source: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new_append(Cursor::new(bytes)).unwrap();
        zip.start_file(
            path,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(source).unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn workbook_declared_allocations_and_expanded_zip_data_are_bounded() {
        for count in [
            "1000001",
            "18446744073709551615",
            "99999999999999999999999999",
        ] {
            let source = format!("<s:sst xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main' uniqueCount='{count}'><s:si><s:t>hello</s:t></s:si></s:sst>");
            for path in ["xl/sharedStrings.xml", r"XL\SHAREDSTRINGS.XML"] {
                let bytes = with_entry(fixture::basic(), path, source.as_bytes());
                assert!(read(&bytes).is_err(), "{path}: {count}");
            }
        }
        let bytes = with_entry(
            fixture::basic(),
            "xl/oversized.xml",
            &vec![b'x'; MAX_SOURCE_BYTES as usize + 1],
        );
        assert!(bytes.len() < 128 * 1024);
        let error = format!("{:#}", read(&bytes).unwrap_err());
        assert!(error.contains("Workbook archive exceeds"), "{error}");
    }

    #[test]
    fn workbook_shared_strings_and_sparse_formula_indices_keep_valid_values() {
        let source = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1"><f t="shared" si="1000000000" ref="B1:B2">A1+1</f><v>2</v></c></row><row r="2"><c r="B2"><f t="shared" si="1000000000"/><v>3</v></c></row></sheetData></worksheet>"#;
        let bytes = with_entry(
            fixture::xlsx(source),
            "xl/sharedStrings.xml",
            "<sst uniqueCount='1'><si><t>共享字符串</t></si></sst>".as_bytes(),
        );
        let book = read(&bytes).unwrap();
        assert!(!book.truncated);
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "共享字符串");
        assert_eq!(
            book.sheets[0].cell(1, 1).unwrap().formula.as_deref(),
            Some("A2+1")
        );
    }

    #[test]
    fn workbook_corrupt_sheet_does_not_hide_other_worksheets() {
        let book = read(&fixture::xlsx(
            "<worksheet><sheetData><row><c r='INVALID'><v>9</v></c></row></sheetData></worksheet>",
        ))
        .unwrap();
        assert!(book.sheets[0].error.is_some());
        assert_eq!(book.sheets[1].name, "空表");
        assert!(book.sheets[1].error.is_none());
    }

    #[test]
    fn workbook_corruption_and_oversized_sources_fail_without_panicking() {
        assert!(read(b"not zip").is_err());
        let mut bytes = fixture::basic();
        bytes.truncate(bytes.len() / 2);
        assert!(read(&bytes).is_err());
        assert!(read(&vec![0; MAX_SOURCE_BYTES as usize + 1])
            .unwrap_err()
            .to_string()
            .contains("32 MiB"));
        let source =
            "<worksheet><sheetData><row><c r='INVALID'><v>9</v></c></row></sheetData></worksheet>";
        let result = read(&fixture::xlsx(source));
        assert!(result.is_err() || result.unwrap().sheets[0].error.is_some());
        for path in [
            "Book.xlsx",
            "Book.XLSM",
            "Book.ODS",
            "Book.xls",
            "Book.xlsb",
        ] {
            assert!(is_workbook(path));
        }
        for path in ["Book.csv", "Book.pdf"] {
            assert!(!is_workbook(path));
        }
        for link in [
            "javascript:alert(1)",
            "file:///a",
            "data:text/html,x",
            "../other.xlsx",
        ] {
            assert!(safe_link(link).is_none());
        }
    }
}

//! ODF repeat counts are coordinates, never allocation sizes. Keep only the
//! bounded visible cells, without expanding a dense sheet or executing formulas.
use super::*;
use quick_xml::{events::BytesStart, events::Event, name::ResolveResult, NsReader};

mod formats;

const OFFICE: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const TABLE: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const TEXT: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const DRAW: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const XLINK: &[u8] = b"http://www.w3.org/1999/xlink";
const MAX_EVENTS: usize = 1_000_000;
type Xml<'a> = NsReader<&'a [u8]>;

fn element(xml: &Xml<'_>, tag: quick_xml::name::QName<'_>, ns: &[u8], name: &[u8]) -> bool {
    let (resolved, local) = xml.resolver().resolve_element(tag);
    matches!(resolved, ResolveResult::Bound(bound) if bound.as_ref() == ns)
        && local.as_ref() == name
}

fn attribute(
    xml: &Xml<'_>,
    tag: &BytesStart<'_>,
    ns: &[u8],
    name: &[u8],
) -> Result<Option<String>> {
    for attr in tag.attributes() {
        let attr = attr?;
        let (resolved, local) = xml.resolver().resolve_attribute(attr.key);
        if matches!(resolved, ResolveResult::Bound(bound) if bound.as_ref() == ns)
            && local.as_ref() == name
        {
            return Ok(Some(
                attr.decoded_and_normalized_value(
                    quick_xml::XmlVersion::Implicit1_0,
                    xml.decoder(),
                )?
                .into_owned(),
            ));
        }
    }
    Ok(None)
}

fn count(xml: &Xml<'_>, tag: &BytesStart<'_>, ns: &[u8], name: &[u8]) -> Result<u64> {
    let value = attribute(xml, tag, ns, name)?.map_or(Ok(1), |value| value.parse::<u64>())?;
    ensure!(value > 0, "Invalid worksheet repeat or span count.");
    Ok(value)
}

struct DraftCell {
    depth: usize,
    column: u64,
    repeat: u64,
    row_span: u64,
    column_span: u64,
    cached: Option<String>,
    explicit_string: bool,
    value_type: String,
    style: Option<String>,
    formula: Option<String>,
    text: String,
    paragraphs: usize,
    paragraph_depth: Option<usize>,
    link: Option<String>,
    covered: bool,
    limited: bool,
}

impl DraftCell {
    fn new(xml: &Xml<'_>, tag: &BytesStart<'_>, depth: usize, column: u64) -> Result<Self> {
        let mut limited = false;
        let mut clip = |value: String| {
            let mut left = MAX_CELL_TEXT;
            bounded(&value, &mut left, &mut limited)
        };
        let mut cached = None;
        let mut inferred = "boolean";
        for key in [
            b"string-value".as_slice(),
            b"date-value",
            b"time-value",
            b"value",
        ] {
            if let Some(value) = attribute(xml, tag, OFFICE, key)? {
                cached = Some(clip(value));
                inferred = match key {
                    b"string-value" => "string",
                    b"date-value" => "date",
                    b"time-value" => "time",
                    _ => "float",
                };
                break;
            }
        }
        if cached.is_none() {
            if let Some(value) = attribute(xml, tag, OFFICE, b"boolean-value")? {
                cached = Some(match value.as_str() {
                    "true" | "TRUE" | "1" => "TRUE".into(),
                    "false" | "FALSE" | "0" => "FALSE".into(),
                    _ => clip(value),
                });
            }
        }
        let formula = attribute(xml, tag, TABLE, b"formula")?
            .filter(|value| !value.is_empty())
            .map(&mut clip);
        let value_type =
            attribute(xml, tag, OFFICE, b"value-type")?.unwrap_or_else(|| inferred.into());
        let style = attribute(xml, tag, TABLE, b"style-name")?;
        ensure!(
            value_type.len() <= MAX_CELL_TEXT
                && style
                    .as_ref()
                    .is_none_or(|style| style.len() <= MAX_CELL_TEXT),
            "Workbook number formats exceed the preview limits."
        );
        Ok(Self {
            depth,
            column,
            repeat: count(xml, tag, TABLE, b"number-columns-repeated")?,
            row_span: count(xml, tag, TABLE, b"number-rows-spanned")?,
            column_span: count(xml, tag, TABLE, b"number-columns-spanned")?,
            cached,
            explicit_string: attribute(xml, tag, OFFICE, b"string-value")?.is_some(),
            value_type,
            style,
            formula,
            text: String::new(),
            paragraphs: 0,
            paragraph_depth: None,
            link: None,
            covered: element(xml, tag.name(), TABLE, b"covered-table-cell"),
            limited,
        })
    }

    fn append(&mut self, text: &str) {
        let mut left = MAX_CELL_TEXT - self.text.len();
        self.text
            .push_str(&bounded(text, &mut left, &mut self.limited));
    }

    fn meaningful(&self) -> bool {
        !self.covered
            && (self.cached.as_ref().is_some_and(|value| !value.is_empty())
                || !self.text.is_empty()
                || self.formula.is_some()
                || self.link.is_some()
                || self.row_span > 1
                || self.column_span > 1)
    }
}

struct Row {
    depth: usize,
    at: u64,
    repeat: u64,
    column: u64,
    cells: Vec<DraftCell>,
}

struct Budget {
    cells: usize,
    source_cells: usize,
    text: usize,
    names: usize,
}

impl Budget {
    fn new() -> Self {
        // Names stay available even when an earlier sheet exhausts cell text.
        let names = MAX_SHEETS * MAX_CELL_TEXT;
        Self {
            cells: MAX_CELLS,
            source_cells: MAX_CELLS,
            text: MAX_TEXT - names,
            names,
        }
    }
}

struct ReadingSheet {
    depth: usize,
    row: u64,
    sheet: Sheet,
}

fn finish_row(
    row: Row,
    sheet: &mut Sheet,
    budget: &mut Budget,
    formatter: &mut formats::Formatter,
) {
    // Cell locations are monotonic even when empty runs were skipped.
    'rows: for at in row.at..row.at.saturating_add(row.repeat).min(MAX_ROWS as u64) {
        for source in &row.cells {
            for column in source.column
                ..source
                    .column
                    .saturating_add(source.repeat)
                    .min(MAX_COLUMNS as u64)
            {
                if budget.cells == 0 || budget.text == 0 {
                    sheet.truncated = true;
                    break 'rows;
                }
                budget.cells -= 1;
                let text = bounded(
                    // ODF stores the saved, locale-formatted display in text:p.
                    // string-value explicitly overrides paragraphs in SheetJS;
                    // otherwise keep that saved display before raw numerics.
                    if !source.explicit_string && !source.text.is_empty() {
                        &source.text
                    } else {
                        source.cached.as_deref().unwrap_or(&source.text)
                    },
                    &mut budget.text,
                    &mut sheet.truncated,
                );
                let formula = source
                    .formula
                    .as_ref()
                    .map(|formula| bounded(formula, &mut budget.text, &mut sheet.truncated));
                let (row, column) = (at as u32, column as u32);
                sheet.cells.push(Cell {
                    row,
                    column,
                    text,
                    formula,
                });
                formatter.push(source);
                if source.row_span > 1 || source.column_span > 1 {
                    let last_row = at.saturating_add(source.row_span - 1);
                    let last_column = (column as u64).saturating_add(source.column_span - 1);
                    sheet.truncated |=
                        last_row >= MAX_ROWS as u64 || last_column >= MAX_COLUMNS as u64;
                    if sheet.merges.len() < MAX_REGIONS {
                        sheet.merges.push(Region {
                            first_row: row,
                            first_column: column,
                            last_row: last_row.min(MAX_ROWS as u64 - 1) as u32,
                            last_column: last_column.min(MAX_COLUMNS as u64 - 1) as u32,
                        });
                    } else {
                        sheet.truncated = true;
                    }
                }
                if let Some(target) = &source.link {
                    if target.len() <= budget.text && sheet.links.len() < MAX_REGIONS {
                        budget.text -= target.len();
                        sheet.links.push(Link {
                            region: Region {
                                first_row: row,
                                first_column: column,
                                last_row: row,
                                last_column: column,
                            },
                            target: target.clone(),
                        });
                    } else {
                        sheet.truncated = true;
                    }
                }
            }
        }
    }
}

pub(super) fn read(bytes: &[u8]) -> Result<Workbook> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut source = Vec::new();
    archive
        .by_name("content.xml")?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut source)?;
    ensure!(
        source.len() as u64 <= MAX_SOURCE_BYTES,
        "Workbook archive exceeds the preview limits."
    );
    let mut styles = Vec::new();
    match archive.by_name("styles.xml") {
        Ok(file) => {
            file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut styles)?;
        }
        Err(zip::result::ZipError::FileNotFound) => (),
        Err(error) => return Err(error.into()),
    }
    ensure!(
        styles.len() as u64 <= MAX_SOURCE_BYTES,
        "Workbook archive exceeds the preview limits."
    );
    let mut formatter = formats::Formatter::new(&source, &styles)?;
    let mut xml = NsReader::from_reader(source.as_slice());
    xml.config_mut().expand_empty_elements = true;
    let mut book = Workbook {
        sheets: vec![],
        truncated: false,
    };
    let mut budget = Budget::new();
    let (mut depth, mut events) = (0usize, 0usize);
    let mut spreadsheet_depth = None;
    let mut skip_depth = None;
    let mut reading: Option<ReadingSheet> = None;
    let mut row: Option<Row> = None;
    let mut cell: Option<DraftCell> = None;
    loop {
        let event = xml.read_event()?;
        events += 1;
        ensure!(
            events <= MAX_EVENTS,
            "Workbook archive exceeds the preview limits."
        );
        match event {
            Event::Start(tag) => {
                depth += 1;
                ensure!(depth <= 128, "Workbook archive exceeds the preview limits.");
                if skip_depth.is_some() {
                    continue;
                }
                if let Some(current) = cell.as_mut() {
                    if element(&xml, tag.name(), OFFICE, b"annotation")
                        || element(&xml, tag.name(), TABLE, b"table")
                        || matches!(xml.resolver().resolve_element(tag.name()).0, ResolveResult::Bound(bound) if bound.as_ref() == DRAW)
                    {
                        skip_depth = Some(depth);
                    } else if element(&xml, tag.name(), TEXT, b"p") {
                        if current.paragraphs > 0 {
                            current.append("\n");
                        }
                        current.paragraphs += 1;
                        current.paragraph_depth = Some(depth);
                    } else if current.paragraph_depth.is_some() {
                        if element(&xml, tag.name(), TEXT, b"s") {
                            let repeat = count(&xml, &tag, TEXT, b"c")?;
                            let left = MAX_CELL_TEXT - current.text.len();
                            current.limited |= repeat > left as u64;
                            current.append(&" ".repeat(repeat.min(left as u64) as usize));
                        } else if element(&xml, tag.name(), TEXT, b"tab") {
                            current.append("\t");
                        } else if element(&xml, tag.name(), TEXT, b"line-break") {
                            current.append("\n");
                        } else if element(&xml, tag.name(), TEXT, b"a") {
                            if let Some(target) = attribute(&xml, &tag, XLINK, b"href")?
                                .as_deref()
                                .and_then(safe_link)
                            {
                                if target.len() > MAX_CELL_TEXT
                                    || current.link.as_ref().is_some_and(|old| old != &target)
                                {
                                    current.limited = true;
                                } else {
                                    current.link = Some(target);
                                }
                            }
                        }
                    }
                    continue;
                }
                if element(&xml, tag.name(), OFFICE, b"spreadsheet") && spreadsheet_depth.is_none()
                {
                    spreadsheet_depth = Some(depth);
                } else if spreadsheet_depth == Some(depth - 1)
                    && element(&xml, tag.name(), TABLE, b"table")
                {
                    if book.sheets.len() == MAX_SHEETS {
                        book.truncated = true;
                        skip_depth = Some(depth);
                        continue;
                    }
                    let mut truncated = false;
                    let name = bounded(
                        &attribute(&xml, &tag, TABLE, b"name")?.unwrap_or_default(),
                        &mut budget.names,
                        &mut truncated,
                    );
                    reading = Some(ReadingSheet {
                        depth,
                        row: 0,
                        sheet: Sheet {
                            name,
                            rows: 1,
                            columns: 1,
                            original_rows: 0,
                            original_columns: 0,
                            cells: vec![],
                            merges: vec![],
                            links: vec![],
                            truncated,
                            error: None,
                        },
                    });
                } else if let Some(current) = reading.as_mut() {
                    if element(&xml, tag.name(), OFFICE, b"annotation")
                        || element(&xml, tag.name(), TABLE, b"table")
                        || matches!(xml.resolver().resolve_element(tag.name()).0, ResolveResult::Bound(bound) if bound.as_ref() == DRAW)
                    {
                        skip_depth = Some(depth);
                        continue;
                    }
                    if element(&xml, tag.name(), TABLE, b"table-row") && row.is_none() {
                        row = Some(Row {
                            depth,
                            at: current.row,
                            repeat: count(&xml, &tag, TABLE, b"number-rows-repeated")?,
                            column: 0,
                            cells: vec![],
                        });
                    } else if let Some(active) = row.as_mut() {
                        if element(&xml, tag.name(), TABLE, b"table-cell")
                            || element(&xml, tag.name(), TABLE, b"covered-table-cell")
                        {
                            if budget.source_cells == 0 {
                                current.sheet.truncated = true;
                                active.column = active.column.saturating_add(count(
                                    &xml,
                                    &tag,
                                    TABLE,
                                    b"number-columns-repeated",
                                )?);
                                skip_depth = Some(depth);
                            } else {
                                budget.source_cells -= 1;
                                cell = Some(DraftCell::new(&xml, &tag, depth, active.column)?);
                            }
                        }
                    }
                }
            }
            Event::End(_) => {
                if skip_depth == Some(depth) {
                    skip_depth = None;
                } else if skip_depth.is_none() {
                    if cell.as_ref().is_some_and(|cell| cell.depth == depth) {
                        let source = cell.take().unwrap();
                        let active = row.as_mut().unwrap();
                        let sheet = &mut reading.as_mut().unwrap().sheet;
                        active.column = active.column.saturating_add(source.repeat);
                        sheet.truncated |= source.limited;
                        if source.meaningful() {
                            let rows = active
                                .at
                                .saturating_add(active.repeat)
                                .saturating_add(source.row_span - 1);
                            let columns = source
                                .column
                                .saturating_add(source.repeat)
                                .saturating_add(source.column_span - 1);
                            sheet.original_rows =
                                sheet.original_rows.max(rows.min(u32::MAX as u64) as u32);
                            sheet.original_columns = sheet
                                .original_columns
                                .max(columns.min(u32::MAX as u64) as u32);
                            sheet.truncated |=
                                rows > MAX_ROWS as u64 || columns > MAX_COLUMNS as u64;
                            if active.at < MAX_ROWS as u64 && source.column < MAX_COLUMNS as u64 {
                                active.cells.push(source);
                            }
                        }
                    } else if row.as_ref().is_some_and(|row| row.depth == depth) {
                        let active = row.take().unwrap();
                        let current = reading.as_mut().unwrap();
                        current.row = current.row.saturating_add(active.repeat);
                        finish_row(active, &mut current.sheet, &mut budget, &mut formatter);
                    } else if reading.as_ref().is_some_and(|sheet| sheet.depth == depth) {
                        let mut sheet = reading.take().unwrap().sheet;
                        sheet.rows = sheet.original_rows.clamp(1, MAX_ROWS);
                        sheet.columns = sheet.original_columns.clamp(1, MAX_COLUMNS);
                        book.truncated |= sheet.truncated;
                        book.sheets.push(sheet);
                    } else if let Some(current) = cell.as_mut() {
                        if current.paragraph_depth == Some(depth) {
                            current.paragraph_depth = None;
                        }
                    }
                    if spreadsheet_depth == Some(depth) {
                        spreadsheet_depth = None;
                    }
                }
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| anyhow::anyhow!("Invalid worksheet XML."))?;
            }
            Event::Text(text) if skip_depth.is_none() => {
                if let Some(current) = cell.as_mut().filter(|cell| cell.paragraph_depth.is_some()) {
                    current.append(&text.xml10_content()?);
                }
            }
            Event::CData(text) if skip_depth.is_none() => {
                if let Some(current) = cell.as_mut().filter(|cell| cell.paragraph_depth.is_some()) {
                    current.append(&text.decode()?);
                }
            }
            Event::GeneralRef(reference) if skip_depth.is_none() => {
                if let Some(current) = cell.as_mut().filter(|cell| cell.paragraph_depth.is_some()) {
                    if let Some(ch) = reference.resolve_char_ref()? {
                        current.append(&ch.to_string());
                    } else {
                        current.append(&quick_xml::escape::unescape(&format!(
                            "&{};",
                            reference.decode()?
                        ))?);
                    }
                }
            }
            Event::DocType(_) => anyhow::bail!("Unsupported worksheet XML declaration."),
            Event::Eof => {
                ensure!(depth == 0, "Workbook archive is incomplete.");
                break;
            }
            _ => (),
        }
    }
    ensure!(!book.sheets.is_empty(), "Workbook contains no worksheets.");
    formatter.apply(&mut book)?;
    Ok(book)
}

#[cfg(test)]
#[path = "../../../../contracts/workbook-preview/v1/ods_fixture.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(sheets: &str) -> Workbook {
        super::super::read(&fixture::ods(&fixture::document(sheets))).unwrap()
    }

    #[test]
    fn workbook_ods_preserves_sheets_values_formulas_rich_text_merges_and_safe_links() {
        let book = super::super::read(&fixture::basic()).unwrap();
        assert!(!book.truncated);
        assert_eq!(book.sheets.len(), 2);
        let sheet = &book.sheets[0];
        assert_eq!(sheet.name, "结果 & Plan");
        assert_eq!((sheet.rows, sheet.columns), (3, 6));
        assert_eq!(
            sheet.cell(0, 0).unwrap().text,
            "中文 title & 🔬\nNext\tline  end\ndone"
        );
        assert_eq!(sheet.cell(0, 1).unwrap().text, "2.5");
        assert_eq!(sheet.cell(0, 2).unwrap().text, "2.5");
        assert_eq!(
            sheet.cell(0, 3).unwrap().formula.as_deref(),
            Some("of:=SUM([.B1:.C1])")
        );
        assert_eq!(sheet.cell(0, 3).unwrap().text, "5.00");
        assert_eq!(sheet.cell(1, 2).unwrap().text, "TRUE");
        assert_eq!(sheet.cell(1, 3).unwrap().text, "12/5/26");
        assert_eq!(sheet.cell(1, 4).unwrap().text, "01:30:00");
        assert_eq!(sheet.cell(2, 2).unwrap().text, "blocked");
        assert!(sheet.cell(1, 1).is_none() && sheet.cell(2, 0).is_none());
        assert_eq!(
            sheet.merges,
            [Region {
                first_row: 1,
                first_column: 0,
                last_row: 2,
                last_column: 1
            }]
        );
        assert_eq!(sheet.links.len(), 1);
        assert_eq!(sheet.links[0].target, "https://example.invalid/report");
        assert!(sheet.links[0].region.contains(1, 5));
        assert_eq!(book.sheets[1].name, "空表");
        assert!(book.sheets[1].cells.is_empty());
    }

    #[test]
    fn workbook_ods_saved_display_keeps_percent_currency_local_dates_and_formula_text() {
        let book = preview(
            r#"<table:table table:name="Formats"><table:table-row>
          <table:table-cell office:value-type="percentage" office:value="0.125" table:formula="of:=[.B1]/8"><text:p>12,50 %</text:p></table:table-cell>
          <table:table-cell office:value-type="currency" office:value="1234.5"><text:p>€<text:s/>1.234,50</text:p></table:table-cell>
          <table:table-cell office:value-type="date" office:date-value="2026-12-05"><text:p>2026年12月5日</text:p></table:table-cell>
          <table:table-cell office:value-type="time" office:time-value="PT36H"><text:p>36:00:00</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="12345"><text:p>1.23E+04</text:p></table:table-cell>
          <table:table-cell office:value-type="boolean" office:boolean-value="true"><text:p>真</text:p></table:table-cell>
          <table:table-cell office:value-type="string" office:string-value="saved literal"><text:p>ignored paragraph</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="0.125"/>
        </table:table-row></table:table>"#,
        );
        assert!(!book.truncated);
        let sheet = &book.sheets[0];
        assert_eq!(
            sheet
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>(),
            [
                "12,50 %",
                "€ 1.234,50",
                "2026年12月5日",
                "36:00:00",
                "1.23E+04",
                "真",
                "saved literal",
                "0.125",
            ]
        );
        assert_eq!(sheet.cells[0].formula.as_deref(), Some("of:=[.B1]/8"));
    }

    #[test]
    fn workbook_ods_saved_display_is_bounded_across_repeated_cells() {
        let text = "中".repeat(2000);
        let book = preview(&format!(
            r#"<table:table table:name="Repeated"><table:table-row table:number-rows-repeated="10000"><table:table-cell office:value="1"><text:p>{text}</text:p></table:table-cell></table:table-row></table:table><table:table table:name="Later"/>"#
        ));
        assert!(book.truncated);
        assert_eq!(book.sheets[1].name, "Later");
        assert!(
            book.sheets[0]
                .cells
                .iter()
                .all(|cell| cell.text.len() <= MAX_CELL_TEXT
                    && cell.text.chars().all(|ch| ch == '中'))
        );
        let text_bytes = book
            .sheets
            .iter()
            .map(|sheet| {
                sheet.name.len()
                    + sheet
                        .cells
                        .iter()
                        .map(|cell| cell.text.len())
                        .sum::<usize>()
            })
            .sum::<usize>();
        assert!(text_bytes <= MAX_TEXT);
    }

    #[test]
    fn workbook_ods_namespace_aliases_and_cell_text_are_not_guessed_from_prefixes() {
        let xml = fixture::document(
            r#"<table:table table:name="A"><table:table-row><table:table-cell office:value-type="string"><text:p><![CDATA[<b>literal</b>]]><text:span xmlns:text="urn:not-odf"><text:tab/></text:span></text:p><draw:frame><text:p>hidden</text:p></draw:frame></table:table-cell></table:table-row></table:table>"#,
        );
        let mut xml = xml;
        for (old, new) in [("office", "o"), ("table", "t")] {
            for before in ["<", "</", " "] {
                xml = xml.replace(&format!("{before}{old}:"), &format!("{before}{new}:"));
            }
            xml = xml.replace(&format!("xmlns:{old}="), &format!("xmlns:{new}="));
        }
        let book = super::super::read(&fixture::ods(&xml)).unwrap();
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "<b>literal</b>");
        let invalid = xml.replace(
            "urn:oasis:names:tc:opendocument:xmlns:table:1.0",
            "urn:not-a-table",
        );
        assert!(super::super::read(&fixture::ods(&invalid)).is_err());
    }

    #[test]
    fn workbook_ods_repeats_preserve_coordinates_without_expanding_empty_tails() {
        let book = preview(
            r#"<table:table table:name="Repeated"><table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-repeated="3" office:value="7"/></table:table-row><table:table-row table:number-rows-repeated="18446744073709551615"><table:table-cell table:number-columns-repeated="18446744073709551615"/></table:table-row></table:table>"#,
        );
        let sheet = &book.sheets[0];
        assert!(!book.truncated);
        assert_eq!((sheet.rows, sheet.columns), (2, 3));
        assert_eq!(sheet.cells.len(), 6);
        for row in 0..2 {
            for column in 0..3 {
                assert_eq!(sheet.cell(row, column).unwrap().text, "7");
            }
        }
        let sparse = preview(
            r#"<table:table table:name="Sparse"><table:table-row><table:table-cell office:value="1"/><table:table-cell table:number-columns-repeated="1000000000"/><table:table-cell office:value="2"/></table:table-row><table:table-row table:number-rows-repeated="1000000000"/><table:table-row><table:table-cell office:value="3"/></table:table-row></table:table>"#,
        );
        let sheet = &sparse.sheets[0];
        assert!(sparse.truncated);
        assert_eq!(sheet.cells.len(), 1);
        assert_eq!(
            (sheet.original_rows, sheet.original_columns),
            (1_000_000_002, 1_000_000_002)
        );
        assert_eq!((sheet.rows, sheet.columns), (MAX_ROWS, MAX_COLUMNS));
    }

    #[test]
    fn workbook_ods_expanded_cells_and_text_have_shared_limits_and_keep_later_tab_names() {
        let book = preview(
            r#"<table:table table:name="Big"><table:table-row table:number-rows-repeated="1000000000"><table:table-cell table:number-columns-repeated="1000000000" office:value="2"/></table:table-row></table:table><table:table table:name="Later"/>"#,
        );
        assert!(book.truncated);
        assert_eq!(book.sheets[0].cells.len(), MAX_CELLS);
        assert_eq!(book.sheets[1].name, "Later");
        let source=format!("<table:table table:name='Long'><table:table-row table:number-rows-repeated='2000'><table:table-cell office:value-type='string'><text:p>{}</text:p></table:table-cell></table:table-row></table:table><table:table table:name='仍可选择'/>","中文".repeat(800));
        let book = preview(&source);
        assert!(book.truncated);
        assert_eq!(book.sheets[1].name, "仍可选择");
        let text: usize = book
            .sheets
            .iter()
            .map(|s| s.name.len() + s.cells.iter().map(|c| c.text.len()).sum::<usize>())
            .sum();
        assert!(text <= MAX_TEXT);
        assert!(book.sheets[0]
            .cells
            .iter()
            .all(|c| c.text.len() <= MAX_CELL_TEXT));
    }

    #[test]
    fn workbook_ods_cell_spaces_and_merge_extents_are_bounded() {
        let book = preview(
            r#"<table:table table:name="Spans"><table:table-row><table:table-cell table:number-columns-spanned="18446744073709551615" table:number-rows-spanned="18446744073709551615"><text:p>中<text:s text:c="18446744073709551615"/>end</text:p></table:table-cell></table:table-row></table:table>"#,
        );
        assert!(book.truncated);
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text.len(), MAX_CELL_TEXT);
        assert_eq!(book.sheets[0].merges[0].last_row, MAX_ROWS - 1);
        assert_eq!(book.sheets[0].merges[0].last_column, MAX_COLUMNS - 1);
        assert_eq!(book.sheets[0].original_rows, u32::MAX);
    }

    #[test]
    fn workbook_ods_invalid_counts_malformed_xml_and_deep_content_fail_cleanly() {
        for count in ["0", "-1", "x", "18446744073709551616"] {
            let xml=fixture::document(&format!("<table:table table:name='Bad'><table:table-row table:number-rows-repeated='{count}'/></table:table>"));
            assert!(super::super::read(&fixture::ods(&xml)).is_err(), "{count}");
        }
        for xml in [
            "<bad>",
            "<!DOCTYPE x [<!ENTITY leak SYSTEM 'file:///not-read'>]><x/>",
        ] {
            assert!(super::super::read(&fixture::ods(xml)).is_err());
        }
        let xml = fixture::document(&format!("{}{}", "<x>".repeat(130), "</x>".repeat(130)));
        assert!(super::super::read(&fixture::ods(&xml)).is_err());
    }

    #[test]
    fn workbook_ods_source_cells_and_sheet_counts_are_bounded() {
        let cells = "<table:table-cell/>".repeat(MAX_CELLS + 1);
        let book=preview(&format!("<table:table table:name='Blank'><table:table-row>{cells}</table:table-row></table:table>"));
        assert!(book.truncated && book.sheets[0].cells.is_empty());
        let sheets = (0..MAX_SHEETS + 1)
            .map(|i| format!("<table:table table:name='Sheet{i}'/>"))
            .collect::<String>();
        let book = preview(&sheets);
        assert!(book.truncated);
        assert_eq!(book.sheets.len(), MAX_SHEETS);
    }
}

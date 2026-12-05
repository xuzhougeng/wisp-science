//! A pinned SheetJS full decoder, without any browser or OS bindings.
//! Each parse owns a fresh, bounded QuickJS heap on the caller's worker thread.
use super::*;
use rquickjs::{Context as JsContext, Ctx, Function, Runtime, TypedArray};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const SHEETJS: &str = include_str!("../../assets/workbook/xlsx.full.min.js");
const ADAPTER: &str = include_str!("binary.js");
const MEMORY: usize = 256 * 1024 * 1024;
const STACK: usize = 512 * 1024;
const OUTPUT: usize = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
// Multiple previews must not accumulate independent 256 MiB heaps.
static DECODER: Mutex<()> = Mutex::new(());
const ERROR: &str = "Binary workbook could not be read within the preview limits.";

fn engine<T>(
    memory: usize,
    timeout: Duration,
    f: impl for<'js> FnOnce(Ctx<'js>) -> rquickjs::Result<T>,
) -> Result<T> {
    let runtime = Runtime::new().map_err(|_| anyhow::anyhow!(ERROR))?;
    // Do not enable rquickjs's rust-alloc/allocator features: they bypass this cap.
    runtime.set_memory_limit(memory);
    runtime.set_max_stack_size(STACK);
    let deadline = Instant::now() + timeout;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = JsContext::full(&runtime).map_err(|_| anyhow::anyhow!(ERROR))?;
    context.with(f).map_err(|_| anyhow::anyhow!(ERROR))
}

fn limits() -> String {
    serde_json::json!({
        "sheets": MAX_SHEETS, "rows": MAX_ROWS, "columns": MAX_COLUMNS,
        "cells": MAX_CELLS, "regions": MAX_REGIONS, "text": MAX_TEXT,
        "string": MAX_CELL_TEXT, "output": OUTPUT,
    })
    .to_string()
}

pub(super) fn read(bytes: &[u8]) -> Result<Workbook> {
    let _serial = DECODER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let json = engine(MEMORY, TIMEOUT, |ctx| {
        ctx.eval::<(), _>(SHEETJS)?;
        ctx.eval::<(), _>(ADAPTER)?;
        let decode: Function = ctx.globals().get("wispReadWorkbook")?;
        decode.call::<_, String>((TypedArray::<u8>::new_copy(ctx.clone(), bytes)?, limits()))
    })?;
    ensure!(json.len() <= OUTPUT, "{ERROR}");
    let mut book: Workbook = serde_json::from_str(&json).context(ERROR)?;
    validate(&mut book)?;
    Ok(book)
}

pub(super) fn format_values(request: &str) -> Result<String> {
    ensure!(request.len() <= OUTPUT, "{ERROR}");
    let _serial = DECODER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let json = engine(MEMORY, TIMEOUT, |ctx| {
        ctx.eval::<(), _>(SHEETJS)?;
        ctx.eval::<(), _>(ADAPTER)?;
        let format: Function = ctx.globals().get("wispFormatValues")?;
        format.call::<_, String>((request,))
    })?;
    ensure!(json.len() <= OUTPUT, "{ERROR}");
    Ok(json)
}

// Check the data-only boundary independently of the JavaScript adapter.
fn validate(book: &mut Workbook) -> Result<()> {
    ensure!(
        !book.sheets.is_empty() && book.sheets.len() <= MAX_SHEETS,
        "{ERROR}"
    );
    let (mut text, mut cells, mut merges, mut links) = (0usize, 0usize, 0usize, 0usize);
    let mut count_text = |value: &str| -> Result<()> {
        ensure!(value.len() <= MAX_CELL_TEXT, "{ERROR}");
        text += value.len();
        ensure!(text <= MAX_TEXT, "{ERROR}");
        Ok(())
    };
    for sheet in &mut book.sheets {
        ensure!(
            (1..=MAX_ROWS).contains(&sheet.rows) && (1..=MAX_COLUMNS).contains(&sheet.columns),
            "{ERROR}"
        );
        count_text(&sheet.name)?;
        if let Some(error) = &sheet.error {
            count_text(error)?;
        }
        cells += sheet.cells.len();
        merges += sheet.merges.len();
        links += sheet.links.len();
        ensure!(
            cells <= MAX_CELLS && merges <= MAX_REGIONS && links <= MAX_REGIONS,
            "{ERROR}"
        );
        let mut previous = None;
        for cell in &sheet.cells {
            ensure!(
                cell.row < sheet.rows && cell.column < sheet.columns,
                "{ERROR}"
            );
            let key = (cell.row, cell.column);
            ensure!(previous.is_none_or(|previous| previous < key), "{ERROR}");
            previous = Some(key);
            count_text(&cell.text)?;
            if let Some(formula) = &cell.formula {
                count_text(formula)?;
            }
        }
        for region in sheet
            .merges
            .iter()
            .chain(sheet.links.iter().map(|link| &link.region))
        {
            ensure!(
                region.first_row <= region.last_row
                    && region.last_row < sheet.rows
                    && region.first_column <= region.last_column
                    && region.last_column < sheet.columns,
                "{ERROR}"
            );
        }
        for link in &sheet.links {
            count_text(&link.target)?;
        }
        sheet.links.retain_mut(|link| {
            if let Some(target) = safe_link(&link.target) {
                link.target = target;
                true
            } else {
                false
            }
        });
        book.truncated |= sheet.truncated;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const XLS: &[u8] = include_bytes!("../../../../contracts/workbook-preview/v1/binary.xls");
    const XLSB: &[u8] = include_bytes!("../../../../contracts/workbook-preview/v1/binary.xlsb");

    #[test]
    fn workbook_binary_formats_preserve_values_formulas_merges_links_and_formats() {
        for bytes in [
            XLS,
            XLSB,
            include_bytes!("../../../../contracts/workbook-preview/v1/binary-raw.xls").as_slice(),
        ] {
            let book = super::super::read(bytes).unwrap();
            assert_eq!(
                book.sheets
                    .iter()
                    .map(|sheet| sheet.name.as_str())
                    .collect::<Vec<_>>(),
                ["结果", "空表"]
            );
            assert!(!book.truncated);
            let sheet = &book.sheets[0];
            assert_eq!(sheet.cell(0, 0).unwrap().text, "中文标题");
            assert_eq!(sheet.cell(0, 2).unwrap().text, "5");
            assert_eq!(sheet.cell(0, 2).unwrap().formula.as_deref(), Some("B1+3"));
            assert_eq!(sheet.cell(2, 3).unwrap().formula.as_deref(), Some("B3+1"));
            // XLSB D3:D4 uses PtgExp/BrtShrFmla, not two standalone formulas.
            assert_eq!(sheet.cell(3, 3).unwrap().formula.as_deref(), Some("B4+1"));
            assert_eq!(sheet.cell(3, 3).unwrap().text, "21");
            assert_eq!(sheet.cell(1, 0).unwrap().text, "TRUE");
            assert_eq!(sheet.cell(1, 1).unwrap().text, "2023-03-15");
            assert_eq!(sheet.cell(4, 1).unwrap().text, "12.5%");
            assert_eq!(
                sheet.merges,
                [Region {
                    first_row: 5,
                    first_column: 0,
                    last_row: 5,
                    last_column: 1
                }]
            );
            assert_eq!(sheet.links.len(), 1);
            assert_eq!(sheet.links[0].target, "https://example.org/paper#result");
            assert!(book.sheets[1].cells.is_empty());
        }
    }

    fn preview(source: &str, cap: serde_json::Value) -> Workbook {
        let json: String = engine(MEMORY, TIMEOUT, |ctx| {
            ctx.eval::<(), _>(SHEETJS)?;
            ctx.eval::<(), _>(ADAPTER)?;
            ctx.eval(format!("wispWorkbookPreview(({source}), {cap})"))
        })
        .unwrap();
        let mut book = serde_json::from_str(&json).unwrap();
        validate(&mut book).unwrap();
        book
    }

    #[test]
    fn workbook_binary_sparse_adapter_clips_regions_and_sorts_cells() {
        let book = preview(
            r#"({SheetNames:['Sparse'],Sheets:{Sparse:{
            '!ref':'A1:XFD1048576', Z2:{t:'n',v:1}, A1:{t:'s',v:'anchor'},
            XFD1048576:{t:'n',v:2}, '!merges':[{s:{r:0,c:0},e:{r:999999,c:9999}}]
        }}})"#,
            serde_json::from_str(&limits()).unwrap(),
        );
        let sheet = &book.sheets[0];
        assert_eq!((sheet.rows, sheet.columns), (MAX_ROWS, MAX_COLUMNS));
        assert_eq!(
            (sheet.original_rows, sheet.original_columns),
            (1_048_576, 16_384)
        );
        assert_eq!(sheet.cells.len(), 2);
        assert_eq!(sheet.cells[0].text, "anchor");
        assert_eq!(sheet.merges[0].last_row, MAX_ROWS - 1);
        assert!(book.truncated);
    }

    #[test]
    fn workbook_binary_global_budgets_preserve_names_and_utf8() {
        let mut cap: serde_json::Value = serde_json::from_str(&limits()).unwrap();
        cap["text"] = 12.into();
        cap["string"] = 7.into();
        cap["cells"] = 1.into();
        let book = preview(
            r#"({SheetNames:['First','末'], Sheets:{
            First:{A1:{t:'s',v:'😀中文'}, B1:{t:'s',v:'omitted'}},
            '末':{A1:{t:'s',v:'omitted'}}
        }})"#,
            cap,
        );
        assert_eq!(book.sheets[0].cells[0].text, "😀");
        assert_eq!(book.sheets[1].name, "末");
        assert!(book.sheets[1].cells.is_empty());
        assert!(book.truncated);
    }

    #[test]
    fn workbook_binary_metadata_limits_and_links_do_not_truncate_a_url_into_an_action() {
        let mut cap: serde_json::Value = serde_json::from_str(&limits()).unwrap();
        cap["sheets"] = 2.into();
        cap["regions"] = 1.into();
        cap["string"] = 24.into();
        let book = preview(
            r#"({SheetNames:['A','B','C'], Sheets:{A:{
            A1:{t:'s',v:'a',l:{Target:'https://example.org/long-long-long-path'}},
            B1:{t:'s',v:'b',l:{Target:'javascript:alert(1)'}},
            C1:{t:'s',v:'c',l:{Target:'https://example.org'}},
            '!merges':[{s:{r:2,c:0},e:{r:2,c:1}},{s:{r:3,c:0},e:{r:3,c:1}}]
        },B:{A1:{t:'s',v:'d',l:{Target:'https://example.org'}}},C:{}}})"#,
            cap,
        );
        assert_eq!(book.sheets.len(), 2);
        assert_eq!(book.sheets[0].links.len(), 1);
        assert_eq!(book.sheets[0].links[0].region.first_column, 2);
        assert_eq!(book.sheets[0].merges.len(), 1);
        assert!(book.sheets[1].links.is_empty());
        assert!(book.truncated);
    }

    #[test]
    fn workbook_binary_runtime_has_no_host_apis_and_never_reuses_globals() {
        let check = || {
            engine::<bool>(MEMORY, TIMEOUT, |ctx| {
            ctx.eval::<(), _>(SHEETJS)?;
            ctx.eval(
            "['window','document','fetch','XMLHttpRequest','WebSocket','require','process','std','os'].every(k => typeof globalThis[k] === 'undefined')"
        )}).unwrap()
        };
        assert!(check());
        engine::<()>(MEMORY, TIMEOUT, |ctx| ctx.eval("globalThis.leaked = 1")).unwrap();
        assert!(engine::<bool>(MEMORY, TIMEOUT, |ctx| ctx
            .eval("typeof leaked === 'undefined'"))
        .unwrap());
    }

    #[test]
    fn workbook_binary_runtime_enforces_heap_stack_and_execution_deadline() {
        assert!(engine::<()>(4 * 1024 * 1024, TIMEOUT, |ctx| ctx
            .eval("new Uint8Array(64 * 1024 * 1024)"))
        .is_err());
        assert!(engine::<()>(MEMORY, TIMEOUT, |ctx| ctx
            .eval("function recurse(){return 1 + recurse()} recurse()"))
        .is_err());
        assert!(engine::<()>(MEMORY, Duration::from_millis(20), |ctx| ctx
            .eval("for(;;){}"))
        .is_err());
        assert_eq!(
            engine::<i32>(MEMORY, TIMEOUT, |ctx| ctx.eval("2 + 3")).unwrap(),
            5
        );
    }

    #[test]
    fn workbook_binary_corruption_fails_and_later_preview_still_works() {
        assert!(super::super::read(&XLS[..8]).is_err());
        assert!(super::super::read(&XLSB[..XLSB.len() / 2]).is_err());
        assert!(super::super::read(&[9, 8, 0, 0]).is_err());
        assert!(super::super::read(&vec![0; MAX_SOURCE_BYTES as usize + 1]).is_err());
        assert_eq!(read(XLS).unwrap().sheets.len(), 2);
        for path in ["result.XLS", "result.XLSB"] {
            assert!(is_workbook(path));
        }
    }

    #[test]
    fn workbook_binary_decoder_asset_is_pinned() {
        use sha2::{Digest, Sha256};
        assert_eq!(
            hex::encode(Sha256::digest(SHEETJS.as_bytes())),
            "cc015130aa8521e7f088f88898eba949ccdcbfb38df0bd129b44b7273c3a6f41"
        );
    }

    #[test]
    fn workbook_binary_rust_boundary_rejects_invalid_coordinates_and_metadata() {
        let source = read(XLSB).unwrap();
        let mut invalid = source.clone();
        invalid.sheets[0].cells[0].row = MAX_ROWS;
        assert!(validate(&mut invalid).is_err());
        let mut invalid = source.clone();
        invalid.sheets[0].cells.swap(0, 1);
        assert!(validate(&mut invalid).is_err());
        let mut invalid = source.clone();
        invalid.sheets[0].name = "x".repeat(MAX_CELL_TEXT + 1);
        assert!(validate(&mut invalid).is_err());
        let mut invalid = source.clone();
        invalid.sheets[0].merges[0].last_column = MAX_COLUMNS;
        assert!(validate(&mut invalid).is_err());
        let mut links = source;
        links.sheets[0].links[0].target = "javascript:alert(1)".into();
        validate(&mut links).unwrap();
        assert!(links.sheets[0].links.is_empty());
    }
}

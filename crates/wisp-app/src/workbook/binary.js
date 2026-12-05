/* Data-only adapter for the pinned SheetJS decoder. No DOM or host callbacks. */
function wispReadWorkbook(bytes, limits) {
  const workbook = XLSX.read(bytes, {
    type: "array", cellFormula: true, cellText: true, cellDates: true,
    dense: false, bookVBA: false,
  });
  return wispWorkbookPreview(workbook, JSON.parse(limits));
}

// The XML readers supply bounded values and number-format metadata. Only SSF
// formatting runs here; no second workbook parse and no formula evaluation.
function wispFormatValues(request) {
  const data = JSON.parse(request);
  let left = data.budget;
  const values = [];
  for (const cell of data.cells) {
    let text = cell.fallback;
    try {
      const format = data.formats[cell.style] ?? 0;
      let value = cell.value;
      if (cell.kind === "d") {
        // Unzoned OOXML dates are UTC wall-clock values, not the host timezone.
        let iso = String(value).replace(" ", "T");
        if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?$/.test(iso)) iso += "Z";
        const epoch = Date.parse(iso);
        if (!Number.isFinite(epoch)) throw new Error("Invalid saved date");
        value = (epoch - Date.UTC(1899, 11, 30)) / 86400000;
        if (data.date1904) { value -= 1462; if (value < -1402) --value; }
        else if (value < 60) --value;
      }
      if (cell.kind === "n" || cell.kind === "d") {
        text = XLSX.SSF.format(format, value, { date1904: data.date1904 });
      } else if (cell.kind !== "skip") {
        text = XLSX.utils.format_cell({ t: cell.kind, v: value, z: format });
      }
    } catch (_) { text = cell.fallback; }
    text = String(text ?? "");
    let used = 0, end = 0;
    const cap = Math.min(left, data.string);
    for (const ch of text) {
      const cp = ch.codePointAt(0);
      const bytes = cp < 128 ? 1 : cp < 2048 ? 2 : cp < 65536 ? 3 : 4;
      if (used + bytes > cap) break;
      used += bytes; end += ch.length;
    }
    left -= used;
    values.push({ text: text.slice(0, end), truncated: end !== text.length });
  }
  return JSON.stringify(values);
}

function wispWorkbookPreview(workbook, cap) {
  if (!workbook.SheetNames.length) throw new Error("No worksheets");
  const result = { sheets: [], truncated: workbook.SheetNames.length > cap.sheets };
  let textLeft = cap.text, cellsLeft = cap.cells;
  let mergesLeft = cap.regions, linksLeft = cap.regions;
  function bounded(value, owner) {
    const limit = Math.min(textLeft, cap.string);
    let used = 0, end = 0;
    for (const character of String(value)) {
      const cp = character.codePointAt(0);
      const bytes = cp < 128 ? 1 : cp < 2048 ? 2 : cp < 65536 ? 3 : 4;
      if (used + bytes > limit) break;
      used += bytes; end += character.length;
    }
    textLeft -= used;
    if (end < value.length) owner.truncated = true;
    return value.slice(0, end);
  }
  function coordinate(value) {
    return Number.isSafeInteger(value) && value >= 0 && value < 0xffffffff;
  }
  // Reserve all sheet names before another sheet can exhaust the text budget.
  const names = workbook.SheetNames.slice(0, cap.sheets).map(name => ({
    source: name, shown: bounded(name, result),
  }));
  for (const name of names) {
    const source = workbook.Sheets[name.source];
    const sheet = {
      name: name.shown, rows: 1, columns: 1, original_rows: 1, original_columns: 1,
      cells: [], merges: [], links: [], truncated: false, error: null,
    };
    if (!source) {
      sheet.error = bounded("This worksheet could not be read.", sheet);
      result.sheets.push(sheet);
      continue;
    }
    function extent(row, column) {
      if (!coordinate(row) || !coordinate(column)) { sheet.truncated = true; return false; }
      sheet.original_rows = Math.max(sheet.original_rows, row + 1);
      sheet.original_columns = Math.max(sheet.original_columns, column + 1);
      return true;
    }
    if (source["!ref"]) {
      const range = XLSX.utils.decode_range(source["!ref"]);
      extent(range.e.r, range.e.c);
    }
    for (const ref in source) {
      if (!Object.prototype.hasOwnProperty.call(source, ref) || ref[0] === "!") continue;
      if (!cellsLeft || !textLeft) { sheet.truncated = true; break; }
      // Count scanned cells too: out-of-range coordinates cannot cause an unbounded scan.
      --cellsLeft;
      const pos = XLSX.utils.decode_cell(ref);
      if (!extent(pos.r, pos.c)) continue;
      if (pos.r >= cap.rows || pos.c >= cap.columns) { sheet.truncated = true; continue; }
      const cell = source[ref];
      if (!cell) continue;
      let shown;
      try { shown = typeof cell.w === "string" ? cell.w : XLSX.utils.format_cell(cell); }
      catch (_) { shown = cell.v == null ? "" : String(cell.v); }
      sheet.cells.push({
        row: pos.r, column: pos.c, text: bounded(String(shown ?? ""), sheet),
        formula: typeof cell.f === "string" ? bounded(cell.f, sheet) : null,
      });
      const target = cell.l?.Target;
      if (typeof target === "string" && /^(https?:|mailto:)/i.test(target.trim())) {
        const before = sheet.truncated;
        const clipped = bounded(target, sheet);
        if (clipped !== target || !linksLeft) sheet.truncated = true;
        else {
          --linksLeft;
          sheet.links.push({ region: { first_row: pos.r, last_row: pos.r,
            first_column: pos.c, last_column: pos.c }, target });
          sheet.truncated = before;
        }
      }
    }
    for (const merge of source["!merges"] || []) {
      if (!mergesLeft) { sheet.truncated = true; break; }
      --mergesLeft;
      if (!extent(merge.e.r, merge.e.c) || !coordinate(merge.s.r) || !coordinate(merge.s.c)
        || merge.s.r > merge.e.r || merge.s.c > merge.e.c) { sheet.truncated = true; continue; }
      if (merge.s.r >= cap.rows || merge.s.c >= cap.columns) { sheet.truncated = true; continue; }
      sheet.merges.push({ first_row: merge.s.r, first_column: merge.s.c,
        last_row: Math.min(merge.e.r, cap.rows - 1), last_column: Math.min(merge.e.c, cap.columns - 1) });
    }
    sheet.rows = Math.min(sheet.original_rows, cap.rows);
    sheet.columns = Math.min(sheet.original_columns, cap.columns);
    sheet.truncated ||= sheet.rows < sheet.original_rows || sheet.columns < sheet.original_columns;
    sheet.cells.sort((a, b) => a.row - b.row || a.column - b.column);
    result.truncated ||= sheet.truncated;
    result.sheets.push(sheet);
  }
  const json = JSON.stringify(result);
  if (json.length > cap.output) throw new Error("Preview output limit");
  return json;
}

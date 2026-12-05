"""Offline fixture generator. Run with Python + Node from any directory.

SheetJS writes the containers/values; explicit MS-XLS / MS-XLSB formula
records below exercise the reader independently of SheetJS's formula writer.
These synthetic workbooks contain no external resources or macros.
"""
from pathlib import Path
import io
import struct
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
subprocess.run(["node", "-", str(ROOT), str(HERE)], input=r'''
const fs = require("fs"), path = require("path"), vm = require("vm");
const [root, out] = process.argv.slice(2);
const context = vm.createContext({});
vm.runInContext(fs.readFileSync(path.join(root, "crates/wisp-app/assets/workbook/xlsx.full.min.js"), "utf8"), context);
const X = context.XLSX;
const sheet = X.utils.aoa_to_sheet([
  ["中文标题", 2, 5], [true, 45000, "paper", "blocked"],
  ["row3", 10, null, 11], ["row4", 20, null, 21],
  ["百分比", 0.125], ["合并标题"],
]);
sheet.B2.z = "yyyy-mm-dd"; sheet.B5.z = "0.0%";
sheet.C2.l = { Target: "https://example.org/paper#result" };
sheet.D2.l = { Target: "file:///private/secret" };
sheet["!merges"] = [{ s: {r:5,c:0}, e: {r:5,c:1} }];
// BIFF8 CellParsedFormula: 16-bit byte count followed by reference/int/add.
function formula(cell, row, col, integer) {
  const tokens = [0x44, row & 255, row >> 8, col, 0xc0, 0x1e, integer, 0, 0x03];
  sheet[cell].bf = [tokens.length, 0, ...tokens];
}
formula("C1", 0, 1, 3); formula("D3", 2, 1, 1); formula("D4", 3, 1, 1);
const book = X.utils.book_new();
X.utils.book_append_sheet(book, sheet, "结果");
X.utils.book_append_sheet(book, {}, "空表");
book.Props = { CreatedDate: new Date("2020-01-01T00:00:00Z"), ModifiedDate: new Date("2020-01-01T00:00:00Z") };
for (const [format, ext] of [["biff8", "xls"], ["xlsb", "xlsb"]]) {
  const bytes = X.write(book, {bookType:format, type:"array"});
  fs.writeFileSync(path.join(out, "binary." + ext), Buffer.from(bytes));
  if (format === "biff8") {
    const stream = X.CFB.find(X.CFB.read(Array.from(new Uint8Array(bytes)), {type:"array"}), "Workbook");
    fs.writeFileSync(path.join(out, "binary-raw.xls"), Buffer.from(stream.content));
  }
}
''', text=True, check=True)


def uint(value):
    result = bytearray()
    while value >= 128:
        result.append((value & 127) | 128)
        value >>= 7
    result.append(value)
    return bytes(result)


def record(kind, body):
    return uint(kind) + uint(len(body)) + body


def records(data):
    pos = 0
    def read_uint():
        nonlocal pos
        value = shift = 0
        while True:
            byte = data[pos]
            pos += 1
            value |= (byte & 127) << shift
            if byte < 128:
                return value
            shift += 7
    while pos < len(data):
        kind, size = read_uint(), read_uint()
        yield kind, data[pos:pos+size]
        pos += size


def parsed(tokens, extra=b""):
    return struct.pack("<I", len(tokens)) + tokens + struct.pack("<I", len(extra)) + extra


def formula(column, cached, tokens, extra=b""):
    # BrtFmlaNum: Cell (column/style/flags), Xnum, flags, CellParsedFormula.
    return record(9, struct.pack("<IIdH", column, 0, cached, 0) + parsed(tokens, extra))


def patch_sheet(data):
    result = bytearray()
    row = column = -1
    for kind, body in records(data):
        if kind == 0:  # BrtRowHdr
            row = struct.unpack_from("<I", body)[0]
            column = -1
        if 1 <= kind <= 11:
            column = struct.unpack_from("<I", body)[0]
        elif 12 <= kind <= 18:
            column += 1
        if 1 <= kind <= 18 and (row, column) == (0, 2):
            tokens = b"\x44" + struct.pack("<IH", 0, 0xc001) + b"\x1e\x03\x00\x03"
            result += formula(column, 5, tokens)
        elif 1 <= kind <= 18 and (row, column) in [(2, 3), (3, 3)]:
            # PtgExp -> D3, with PtgExtraCol. Shared formula is B[row] + 1.
            result += formula(column, 11 if row == 2 else 21, b"\x01" + struct.pack("<I", 2), struct.pack("<I", 3))
            if row == 2:
                relative = b"\x4c" + struct.pack("<IH", 0, 0xfffe) + b"\x1e\x01\x00\x03"
                result += record(0x1ab, struct.pack("<IIII", 2, 3, 3, 3) + parsed(relative))
        else:
            result += record(kind, body)
    return result


path = HERE / "binary.xlsb"
with zipfile.ZipFile(io.BytesIO(path.read_bytes())) as archive:
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_DEFLATED) as rebuilt:
        for info in archive.infolist():
            data = archive.read(info.filename)
            if info.filename == "xl/worksheets/sheet1.bin":
                data = patch_sheet(data)
            stable = zipfile.ZipInfo(info.filename, (2020, 1, 1, 0, 0, 0))
            stable.compress_type = zipfile.ZIP_DEFLATED
            rebuilt.writestr(stable, data)
path.write_bytes(output.getvalue())

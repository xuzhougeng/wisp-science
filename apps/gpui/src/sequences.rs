//! Sequence files as the WebView's sequence viewers show them: an
//! alignment (Clustal, Stockholm, aligned FASTA) as a grid of residues
//! coloured by kind, and a FASTA file the same way, one record per row.
//! Reading is pure, so it is tested here; the Files preview draws it.
use std::ops::Range;

use crate::i18n::{fill, tr};

/// The most rows and columns drawn; a larger file says what is shown.
pub const MAX_ROWS: usize = 400;
pub const MAX_COLUMNS: usize = 5000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alignment {
    pub names: Vec<String>,
    /// Each row's residues, gaps included, cut at [`MAX_COLUMNS`].
    pub rows: Vec<String>,
    /// Records in the file, and the longest row before it was cut.
    pub total_rows: usize,
    pub width: usize,
    /// Nucleotides rather than amino acids.
    pub nucleic: bool,
}

/// What a residue is, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Residue {
    Gap,
    Hydrophobic,
    Aromatic,
    Positive,
    Negative,
    Polar,
    Glycine,
    Proline,
    Cysteine,
    Adenine,
    Cytosine,
    Guanine,
    Thymine,
    Other,
}

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, kind)| kind.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Alignment formats, as the WebView's `file_kind` names them.
pub fn is_alignment_file(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "aln" | "clustal" | "clustalw" | "sto" | "stockholm" | "stk" | "afa" | "mfa"
    )
}

/// Plain FASTA files.
pub fn is_fasta_file(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "fasta" | "fa" | "fas" | "fna" | "faa" | "ffn" | "frn"
    )
}

/// Never present a cut source file as a complete sequence/alignment.
pub fn preview(path: &str, text: &str, truncated: bool) -> Option<Alignment> {
    (!truncated).then(|| parse(path, text)).flatten()
}

/// The sequences of an alignment or FASTA file, or `None` when the text
/// is not one.
pub fn parse(path: &str, text: &str) -> Option<Alignment> {
    if !is_alignment_file(path) && !is_fasta_file(path) {
        return None;
    }
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with(';'))?;
    let records = if first.starts_with('>') {
        fasta(text)?
    } else if first.starts_with("# STOCKHOLM") {
        blocks(text, |line| line.starts_with('#'))?
    } else if first.to_ascii_uppercase().starts_with("CLUSTAL") || first.starts_with("MUSCLE") {
        blocks(text, |line| {
            line.to_ascii_uppercase().starts_with("CLUSTAL") || line.starts_with("MUSCLE")
        })?
    } else {
        return None;
    };
    if records.is_empty()
        || records
            .iter()
            .any(|(name, row)| name.is_empty() || row.is_empty())
    {
        return None;
    }
    let total_rows = records.len();
    let width = records.iter().map(|(_, row)| row.len()).max().unwrap_or(0);
    let shown: Vec<_> = records.into_iter().take(MAX_ROWS).collect();
    let nucleic = nucleic(shown.iter().map(|(_, row)| row.as_str()));
    let (names, rows) = shown
        .into_iter()
        .map(|(name, row)| {
            let mut row = row;
            row.truncate(MAX_COLUMNS);
            (name, row)
        })
        .unzip();
    Some(Alignment {
        names,
        rows,
        total_rows,
        width,
        nucleic,
    })
}

/// All grid coordinates are byte indices into ASCII residues. Invalid symbols
/// stay available in the source input rather than being silently removed.
fn residue(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '-' | '.' | '*' | '?')
}

fn fasta(text: &str) -> Option<Vec<(String, String)>> {
    let mut records: Vec<(String, String)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('>') {
            let name = header.split_whitespace().next().unwrap_or_default();
            records.push((name.to_owned(), String::new()));
        } else {
            let (_, row) = records.last_mut()?;
            for ch in line.chars().filter(|c| !c.is_whitespace()) {
                if !residue(ch) {
                    return None;
                }
                row.push(ch);
            }
        }
    }
    Some(records)
}

/// Interleaved blocks retain their row order. An indented data row is valid;
/// consensus-only lines and Stockholm annotations do not become residues.
fn blocks(text: &str, skip: impl Fn(&str) -> bool) -> Option<Vec<(String, String)>> {
    let mut records: Vec<(String, String)> = Vec::new();
    let mut indices = std::collections::HashMap::<&str, usize>::new();
    let mut ended = false;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if ended {
            return None;
        }
        if line == "//" {
            ended = true;
            continue;
        }
        if skip(line)
            || line
                .chars()
                .all(|c| c.is_whitespace() || matches!(c, '*' | ':' | '.'))
        {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (name, residues) = (parts.next()?, parts.next()?);
        if !residues.chars().all(residue)
            || parts
                .next()
                .is_some_and(|n| !n.bytes().all(|c| c.is_ascii_digit()))
            || parts.next().is_some()
        {
            return None;
        }
        if let Some(&index) = indices.get(name) {
            records[index].1.push_str(residues);
        } else {
            indices.insert(name, records.len());
            records.push((name.to_owned(), residues.to_owned()));
        }
    }
    Some(records)
}

/// A rectangle of alignment columns, including gap characters. These are not
/// ungapped biological residue numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub row: usize,
    pub column: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Cell,
    pub head: Cell,
}
impl Selection {
    pub fn rows(self) -> Range<usize> {
        self.anchor.row.min(self.head.row)..self.anchor.row.max(self.head.row).saturating_add(1)
    }
    pub fn columns(self) -> Range<usize> {
        self.anchor.column.min(self.head.column)
            ..self.anchor.column.max(self.head.column).saturating_add(1)
    }
    pub fn contains(self, cell: Cell) -> bool {
        self.rows().contains(&cell.row) && self.columns().contains(&cell.column)
    }
    pub fn all(read: &Alignment) -> Option<Self> {
        Some(Self {
            anchor: Cell { row: 0, column: 0 },
            head: Cell {
                row: read.rows.len().checked_sub(1)?,
                column: read.rows.iter().map(String::len).max()?.checked_sub(1)?,
            },
        })
    }
    pub fn clamped(cell: Cell, read: &Alignment) -> Option<Cell> {
        let all = Self::all(read)?;
        Some(Cell {
            row: cell.row.min(all.head.row),
            column: cell.column.min(all.head.column),
        })
    }
    pub fn fasta(self, read: &Alignment) -> String {
        let columns = self.columns();
        let mut out = String::new();
        for index in self.rows().start..self.rows().end.min(read.rows.len()) {
            let row = &read.rows[index];
            let Some(part) = row.get(columns.start.min(row.len())..columns.end.min(row.len()))
            else {
                continue;
            };
            // A short, unaligned FASTA record has no residues in this range.
            if part.is_empty() {
                continue;
            }
            let Some(name) = read.names.get(index) else {
                continue;
            };
            out.push('>');
            out.push_str(name);
            out.push('\n');
            out.push_str(part);
            out.push('\n');
        }
        out
    }
    pub fn evidence(self, read: &Alignment) -> String {
        let text = self.fasta(read);
        if text.is_empty() {
            return text;
        }
        let columns = self.columns();
        let rows = self.rows();
        format!(
            "{} · {}:\n{text}",
            fill(
                tr("Alignment columns {}–{}"),
                &[&columns.start.saturating_add(1), &columns.end]
            ),
            fill(
                tr("Sequence rows {}–{}"),
                &[&rows.start.saturating_add(1), &rows.end]
            )
        )
    }
}

/// Whether the rows read as DNA or RNA: nearly all their letters are
/// A, C, G, T, U or N.
fn nucleic<'a>(rows: impl Iterator<Item = &'a str>) -> bool {
    let (mut bases, mut letters) = (0usize, 0usize);
    for c in rows.flat_map(str::chars).filter(char::is_ascii_alphabetic) {
        letters += 1;
        if matches!(c.to_ascii_uppercase(), 'A' | 'C' | 'G' | 'T' | 'U' | 'N') {
            bases += 1;
        }
    }
    letters > 0 && bases * 10 >= letters * 9
}

/// What one residue is.
pub fn classify(residue: char, nucleic: bool) -> Residue {
    let c = residue.to_ascii_uppercase();
    if matches!(c, '-' | '.') {
        return Residue::Gap;
    }
    if nucleic {
        return match c {
            'A' => Residue::Adenine,
            'C' => Residue::Cytosine,
            'G' => Residue::Guanine,
            'T' | 'U' => Residue::Thymine,
            _ => Residue::Other,
        };
    }
    match c {
        'A' | 'I' | 'L' | 'M' | 'V' => Residue::Hydrophobic,
        'F' | 'W' | 'Y' | 'H' => Residue::Aromatic,
        'K' | 'R' => Residue::Positive,
        'D' | 'E' => Residue::Negative,
        'S' | 'T' | 'N' | 'Q' => Residue::Polar,
        'G' => Residue::Glycine,
        'P' => Residue::Proline,
        'C' => Residue::Cysteine,
        _ => Residue::Other,
    }
}

/// The line over the grid: what was read, and what of it is shown.
pub fn note(alignment: &Alignment) -> String {
    let kind = if alignment.nucleic {
        tr("nucleotides")
    } else {
        tr("amino acids")
    };
    let mut line = fill(
        tr("{} sequences · {} columns · {}"),
        &[&alignment.total_rows, &alignment.width, &kind],
    );
    if alignment.total_rows > alignment.rows.len() || alignment.width > MAX_COLUMNS {
        line.push_str(&fill(
            tr(" · showing the first {} rows and {} columns"),
            &[&alignment.rows.len(), &alignment.width.min(MAX_COLUMNS)],
        ));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_alignment_formats_are_read_into_rows() {
        let clustal = "CLUSTAL W (1.83) multiple sequence alignment\n\n\
            seq1      MKV-LA  6\n\
            seq2      MRVQLA  6\n\
            \x20         *:* **\n\n\
            seq1      GE\n\
            seq2      GD\n";
        let read = parse("x.aln", clustal).unwrap();
        assert_eq!(read.names, ["seq1", "seq2"]);
        assert_eq!(read.rows, ["MKV-LAGE", "MRVQLAGD"]);
        assert_eq!((read.total_rows, read.width), (2, 8));
        assert!(!read.nucleic);

        let stockholm = "# STOCKHOLM 1.0\n#=GF ID test\nA1 ACGU\nB2 ACG-\n#=GC SS_cons ....\n//\n";
        let read = parse("x.sto", stockholm).unwrap();
        assert_eq!(read.rows, ["ACGU", "ACG-"]);
        assert!(read.nucleic);

        let fasta = ">one first record\nACGT\nAC\n>two\nAC-TAC\n";
        let read = parse("reads.fa", fasta).unwrap();
        assert_eq!(read.names, ["one", "two"]);
        assert_eq!(read.rows, ["ACGTAC", "AC-TAC"]);
        assert!(read.nucleic);
        assert_eq!(note(&read), "2 sequences · 6 columns · nucleotides");

        // Not a sequence file, or not what its name says.
        assert_eq!(parse("notes.txt", fasta), None);
        assert_eq!(parse("x.aln", "just words"), None);
    }

    #[test]
    fn a_large_file_is_cut_and_says_so() {
        let mut text = String::new();
        for index in 0..MAX_ROWS + 5 {
            text.push_str(&format!(">s{index}\n{}\n", "M".repeat(MAX_COLUMNS + 10)));
        }
        let read = parse("big.faa", &text).unwrap();
        assert_eq!(read.rows.len(), MAX_ROWS);
        assert_eq!(read.rows[0].len(), MAX_COLUMNS);
        assert_eq!(read.total_rows, MAX_ROWS + 5);
        assert!(note(&read).contains("showing the first 400 rows and 5000 columns"));
    }

    #[test]
    fn residues_are_coloured_by_kind() {
        assert_eq!(classify('-', false), Residue::Gap);
        assert_eq!(classify('k', false), Residue::Positive);
        assert_eq!(classify('W', false), Residue::Aromatic);
        assert_eq!(classify('C', false), Residue::Cysteine);
        assert_eq!(classify('C', true), Residue::Cytosine);
        assert_eq!(classify('U', true), Residue::Thymine);
    }

    #[test]
    fn invalid_residues_fall_back_without_dropping_or_splitting_unicode() {
        for (path, text) in [
            ("reads.fa", ">one\nAC中GT".to_owned()),
            ("reads.fa", ">one\nAC1GT".to_owned()),
            ("reads.fa", ">\nACGT".to_owned()),
            ("reads.fa", ">empty".to_owned()),
            (
                "reads.aln",
                format!("CLUSTAL\none {}中", "A".repeat(MAX_COLUMNS - 1)),
            ),
            (
                "reads.sto",
                "# STOCKHOLM 1.0\none ACGT\n//\n# STOCKHOLM 1.0\ntwo AAAA\n//".into(),
            ),
        ] {
            assert!(parse(path, &text).is_none(), "{path}");
        }
        let read = parse("reads.fa", "; annotation before header\n>中文 description\nAC? -.*\n; comment is not a sequence\nGT").unwrap();
        assert_eq!(read.names, ["中文"]);
        assert_eq!(read.rows, ["AC?-.*GT"]);
        let read = parse(
            "reads.aln",
            "CLUSTAL W\n  first AC-G 4\n  second ACGG 4\n         ** *\n",
        )
        .unwrap();
        assert_eq!(read.rows, ["AC-G", "ACGG"]);
    }

    #[test]
    fn rectangle_copy_preserves_gaps_case_and_unicode_names_in_both_directions() {
        let read = parse("reads.fa", ">中文😀\naC-GT*\n>second\nAC?gt.\n>short\nAC\n").unwrap();
        let selection = Selection {
            anchor: Cell { row: 0, column: 2 },
            head: Cell { row: 2, column: 4 },
        };
        let reverse = Selection {
            anchor: selection.head,
            head: selection.anchor,
        };
        for selected in [selection, reverse] {
            assert_eq!(selected.rows(), 0..3);
            assert_eq!(selected.columns(), 2..5);
            assert_eq!(selected.fasta(&read), ">中文😀\n-GT\n>second\n?gt\n");
            assert_eq!(
                selected.evidence(&read),
                "Alignment columns 3–5 · Sequence rows 1–3:\n>中文😀\n-GT\n>second\n?gt\n"
            );
            assert!(selected.contains(Cell { row: 1, column: 3 }));
            assert!(!selected.contains(Cell { row: 1, column: 1 }));
        }
        let blank = Selection {
            anchor: Cell { row: 2, column: 3 },
            head: Cell { row: 2, column: 5 },
        };
        assert!(blank.fasta(&read).is_empty());
        assert!(blank.evidence(&read).is_empty());
    }

    #[test]
    fn selection_crosses_column_pages_and_clamps_to_the_loaded_preview() {
        let read = parse(
            "reads.fa",
            &format!(">one\n{}\n>two\n{}\n", "ACGT".repeat(2000), "N".repeat(120)),
        )
        .unwrap();
        let selected = Selection {
            anchor: Cell { row: 0, column: 98 },
            head: Cell {
                row: 1,
                column: 102,
            },
        };
        assert_eq!(selected.fasta(&read), ">one\nGTACG\n>two\nNNNNN\n");
        let all = Selection::all(&read).unwrap();
        assert_eq!(all.columns(), 0..MAX_COLUMNS);
        assert_eq!(all.rows(), 0..2);
        assert_eq!(
            Selection::clamped(
                Cell {
                    row: usize::MAX,
                    column: usize::MAX
                },
                &read
            ),
            Some(all.head)
        );
        assert_eq!(all.fasta(&read).lines().nth(1).unwrap().len(), MAX_COLUMNS);
        let empty = Alignment {
            rows: vec![],
            names: vec![],
            total_rows: 0,
            width: 0,
            nucleic: false,
        };
        assert_eq!(Selection::all(&empty), None);
        assert!(selected.fasta(&empty).is_empty());
    }

    #[test]
    fn a_truncated_source_keeps_the_raw_preview_even_when_its_head_parses() {
        for (path, text) in [
            ("reads.fa", ">one\nACGT"),
            ("reads.aln", "CLUSTAL\none ACGT"),
            ("reads.sto", "# STOCKHOLM 1.0\none ACGT\n//"),
        ] {
            assert!(preview(path, text, false).is_some());
            assert!(preview(path, text, true).is_none());
        }
    }
}

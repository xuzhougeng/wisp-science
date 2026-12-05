//! Residue identity and secondary structure shared by native polymer views.
//! File ranges follow wwPDB PDB 3.3 section 5 and the mmCIF struct_conf /
//! struct_sheet_range dictionaries. The optional contact heuristic is a display
//! approximation of the legacy 3Dmol N/O-contact view, not a DSSP analysis.
use super::{cif, field, Atom};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResidueId {
    pub chain: String,
    pub number: i64,
    pub insertion: String,
}
impl ResidueId {
    pub(super) fn new(chain: &str, number: &str, insertion: &str) -> Option<Self> {
        Some(Self {
            chain: chain.into(),
            number: number.parse().ok()?,
            insertion: if matches!(insertion, "." | "?") {
                String::new()
            } else {
                insertion.into()
            },
        })
    }
    fn seq(&self) -> (i64, String) {
        (self.number, self.insertion.clone())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Protein,
    Nucleic,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Secondary {
    #[default]
    Coil,
    Helix,
    Sheet,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondarySource {
    File,
    Estimated,
    Unassigned,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Residue {
    pub author: Option<ResidueId>,
    pub label: Option<ResidueId>,
    pub segment: usize,
    pub kind: Kind,
    pub secondary: Secondary,
    /// A carbonyl or base direction, in the same world coordinates as the atoms.
    pub guide: Option<[f32; 3]>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Polymer {
    /// One entry per atom in the model's separate backbone view.
    pub residues: Vec<Residue>,
    pub source: SecondarySource,
}
#[derive(Clone)]
pub(super) struct Range {
    author: Option<(ResidueId, ResidueId)>,
    label: Option<(ResidueId, ResidueId)>,
    secondary: Secondary,
}
#[derive(Default)]
struct Group {
    author: Option<ResidueId>,
    label: Option<ResidueId>,
    segment: usize,
    ca: Option<Atom>,
    p: Option<Atom>,
    c4: Option<Atom>,
    c1: Option<[f32; 3]>,
    n9: Option<[f32; 3]>,
    n1: Option<[f32; 3]>,
    n: Option<[f32; 3]>,
    c: Option<[f32; 3]>,
    o: Option<[f32; 3]>,
}
#[derive(Default)]
pub(super) struct Builder {
    groups: Vec<Group>,
    keys: HashMap<(bool, usize, ResidueId), usize>,
}
impl Builder {
    pub fn atom(
        &mut self,
        atom: &Atom,
        name: &str,
        author: Option<ResidueId>,
        label: Option<ResidueId>,
        segment: usize,
    ) {
        let Some(id) = label.as_ref().or(author.as_ref()) else {
            return;
        };
        let key = (label.is_some(), segment, id.clone());
        let index = *self.keys.entry(key).or_insert_with(|| {
            self.groups.push(Group {
                author,
                label,
                segment,
                ..Group::default()
            });
            self.groups.len() - 1
        });
        let group = &mut self.groups[index];
        match name {
            "CA" if atom.element.eq_ignore_ascii_case("C") => {
                group.ca.get_or_insert_with(|| atom.clone());
            }
            "P" if atom.element.eq_ignore_ascii_case("P") => {
                group.p.get_or_insert_with(|| atom.clone());
            }
            "C4'" | "C4*" => {
                group.c4.get_or_insert_with(|| atom.clone());
            }
            "C1'" | "C1*" => {
                group.c1.get_or_insert(atom.position);
            }
            "N9" => {
                group.n9.get_or_insert(atom.position);
            }
            "N1" => {
                group.n1.get_or_insert(atom.position);
            }
            "N" => {
                group.n.get_or_insert(atom.position);
            }
            "C" => {
                group.c.get_or_insert(atom.position);
            }
            "O" => {
                group.o.get_or_insert(atom.position);
            }
            _ => {}
        }
    }
    pub fn finish(self, ranges: &[Range]) -> Option<(Vec<Atom>, Vec<(usize, usize)>, Polymer)> {
        let mut atoms = Vec::new();
        let mut residues = Vec::new();
        let mut contacts = Vec::new();
        for group in self.groups {
            let (anchor, kind) = if let Some(ca) = group.ca {
                (ca, Kind::Protein)
            } else if let Some(p) = group.p.or(group.c4.clone()) {
                (p, Kind::Nucleic)
            } else {
                continue;
            };
            let guide = if kind == Kind::Protein {
                group.o.map(|o| sub(o, group.c.unwrap_or(anchor.position)))
            } else {
                group.n9.or(group.n1).map(|n| {
                    sub(
                        n,
                        group
                            .c1
                            .or(group.c4.map(|a| a.position))
                            .unwrap_or(anchor.position),
                    )
                })
            };
            contacts.push(if kind == Kind::Protein {
                [group.n, group.o]
            } else {
                [None, None]
            });
            atoms.push(anchor);
            residues.push(Residue {
                author: group.author,
                label: group.label,
                segment: group.segment,
                kind,
                secondary: Secondary::Coil,
                guide,
            });
        }
        let bonds: Vec<_> = residues
            .windows(2)
            .enumerate()
            .filter_map(|(i, pair)| {
                let distance = squared(sub(atoms[i + 1].position, atoms[i].position));
                let maximum: f32 = if pair[0].kind == Kind::Protein {
                    5.5
                } else {
                    10.0
                };
                (adjacent(&pair[0], &pair[1]) && distance > 0.01 && distance <= maximum * maximum)
                    .then_some((i, i + 1))
            })
            .collect();
        let source = if !ranges.is_empty() {
            assign_ranges(&mut residues, ranges)?;
            SecondarySource::File
        } else if contacts.iter().any(|pair| pair[0].is_some())
            && contacts.iter().any(|pair| pair[1].is_some())
        {
            estimate(&mut residues, &bonds, &contacts)?;
            SecondarySource::Estimated
        } else {
            SecondarySource::Unassigned
        };
        Some((atoms, bonds, Polymer { residues, source }))
    }
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}
fn squared(v: [f32; 3]) -> f32 {
    v.iter().map(|x| x * x).sum()
}
fn adjacent(a: &Residue, b: &Residue) -> bool {
    if a.kind != b.kind || a.segment != b.segment {
        return false;
    }
    let pair = match (&a.label, &b.label) {
        (Some(a), Some(b)) => Some((a, b)),
        (None, None) => a.author.as_ref().zip(b.author.as_ref()),
        _ => None,
    };
    let Some((a, b)) = pair else { return false };
    if a.chain != b.chain {
        return false;
    }
    if b.number.checked_sub(a.number) == Some(1) && b.insertion.is_empty() {
        return true;
    }
    a.number == b.number
        && ((a.insertion.is_empty() && b.insertion == "A")
            || (a.insertion.len() == 1
                && b.insertion.len() == 1
                && a.insertion.as_bytes()[0].is_ascii_alphabetic()
                && a.insertion.as_bytes()[0].checked_add(1) == Some(b.insertion.as_bytes()[0])))
}
fn span(a: ResidueId, b: ResidueId) -> Option<(ResidueId, ResidueId)> {
    (a.chain == b.chain && a.seq() <= b.seq()).then_some((a, b))
}
pub(super) fn pdb_range(line: &str) -> Option<Range> {
    let (kind, ac, an, ai, bc) = if line.starts_with("HELIX ") {
        (Secondary::Helix, 19..20, 21..25, 25..26, 31..32)
    } else if line.starts_with("SHEET ") {
        (Secondary::Sheet, 21..22, 22..26, 26..27, 32..33)
    } else {
        return None;
    };
    let start = ResidueId::new(field(line, ac), field(line, an), field(line, ai))?;
    let end = ResidueId::new(field(line, bc), field(line, 33..37), field(line, 37..38))?;
    Some(Range {
        author: Some(span(start, end)?),
        label: None,
        secondary: kind,
    })
}
pub(super) fn cif_ranges(cif: &cif::Cif) -> Vec<Range> {
    let mut result = Vec::new();
    for category in ["_struct_conf", "_struct_sheet_range"] {
        let rows: Vec<HashMap<&str, &str>> = if let Some(table) = cif.loops.iter().find(|table| {
            table
                .names
                .iter()
                .any(|name| name.starts_with(&format!("{category}_")))
        }) {
            table
                .rows
                .iter()
                .map(|row| {
                    table
                        .names
                        .iter()
                        .map(String::as_str)
                        .zip(row.iter().map(String::as_str))
                        .collect()
                })
                .collect()
        } else {
            vec![cif
                .items
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect()]
        };
        for row in rows {
            let value = |suffix: &str| {
                row.get(format!("{category}_{suffix}").as_str())
                    .copied()
                    .filter(|v| !matches!(*v, "." | "?"))
            };
            let secondary = if category == "_struct_sheet_range" {
                Secondary::Sheet
            } else if value("conf_type_id")
                .is_some_and(|v| v.to_ascii_uppercase().starts_with("HELX"))
            {
                Secondary::Helix
            } else if value("conf_type_id").is_some_and(|v| v.eq_ignore_ascii_case("STRN")) {
                Secondary::Sheet
            } else {
                continue;
            };
            let range = |namespace: &str| {
                let id = |end: &str| {
                    ResidueId::new(
                        value(&format!("{end}_{namespace}_asym_id"))?,
                        value(&format!("{end}_{namespace}_seq_id"))?,
                        if namespace == "auth" {
                            value(&format!("pdbx_{end}_pdb_ins_code")).unwrap_or("")
                        } else {
                            ""
                        },
                    )
                };
                span(id("beg")?, id("end")?)
            };
            let (author, label) = (range("auth"), range("label"));
            if author.is_some() || label.is_some() {
                result.push(Range {
                    author,
                    label,
                    secondary,
                });
            }
        }
    }
    result
}
fn assign_ranges(residues: &mut [Residue], ranges: &[Range]) -> Option<()> {
    type Index = HashMap<String, BTreeMap<(i64, String), Vec<usize>>>;
    let (mut author, mut label) = (Index::new(), Index::new());
    for (i, residue) in residues.iter().enumerate() {
        if residue.kind != Kind::Protein {
            continue;
        }
        for (index, id) in [(&mut author, &residue.author), (&mut label, &residue.label)] {
            if let Some(id) = id {
                index
                    .entry(id.chain.clone())
                    .or_default()
                    .entry(id.seq())
                    .or_default()
                    .push(i);
            }
        }
    }
    let mut visits = 0usize;
    for range in ranges {
        for (index, span, auth) in [
            (&label, &range.label, false),
            (&author, &range.author, true),
        ] {
            let Some((first, last)) = span else { continue };
            let Some(chain) = index.get(&first.chain) else {
                continue;
            };
            for (_, entries) in chain.range(first.seq()..=last.seq()) {
                for &i in entries {
                    visits += 1;
                    if visits > 5_000_000 {
                        return None;
                    }
                    if auth && range.label.is_some() && residues[i].label.is_some() {
                        continue;
                    }
                    if residues[i].secondary != Secondary::Coil
                        && residues[i].secondary != range.secondary
                    {
                        return None;
                    }
                    residues[i].secondary = range.secondary;
                }
            }
        }
    }
    Some(())
}

/// Nearest complementary N/O contacts within 3.2 A. Continuous i/i+4 contacts
/// suggest helices; other mutually non-helical partners suggest sheets. Fill a
/// single gap and remove isolated assignments only within actual chain links.
/// The legacy viewer uses this class of heuristic; no hydrogen/energy analysis
/// or DSSP claim is made. Spatial buckets bound the work on large inputs.
fn estimate(
    residues: &mut [Residue],
    bonds: &[(usize, usize)],
    contacts: &[[Option<[f32; 3]>; 2]],
) -> Option<()> {
    let mut run = vec![0usize; residues.len()];
    let mut previous = vec![None; residues.len()];
    let mut next = vec![None; residues.len()];
    for &(a, b) in bonds {
        previous[b] = Some(a);
        next[a] = Some(b);
    }
    for i in 1..run.len() {
        run[i] = run[i - 1] + usize::from(previous[i] != Some(i - 1));
    }
    let mut positions = Vec::new();
    for (r, pair) in contacts.iter().enumerate() {
        for (kind, p) in pair.iter().enumerate() {
            if let Some(p) = p {
                positions.push((r, kind, *p));
            }
        }
    }
    let mut nearest = vec![None::<(f32, usize)>; positions.len()];
    let mut buckets: HashMap<[i32; 3], Vec<usize>> = HashMap::new();
    let mut visits = 0;
    for (i, &(r, kind, p)) in positions.iter().enumerate() {
        let cell = p.map(|x| (x / 3.2).floor() as i32);
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    if let Some(candidates) = buckets.get(&[cell[0] + x, cell[1] + y, cell[2] + z])
                    {
                        for &j in candidates {
                            visits += 1;
                            if visits > 5_000_000 {
                                return None;
                            }
                            let (s, other, q) = positions[j];
                            if kind == other || r == s || (run[r] == run[s] && r.abs_diff(s) < 4) {
                                continue;
                            }
                            let distance = squared(sub(p, q));
                            if !(0.25..=3.2 * 3.2).contains(&distance) {
                                continue;
                            }
                            if nearest[i].is_none_or(|(d, _)| distance < d) {
                                nearest[i] = Some((distance, j));
                            }
                            if nearest[j].is_none_or(|(d, _)| distance < d) {
                                nearest[j] = Some((distance, i));
                            }
                        }
                    }
                }
            }
        }
        buckets.entry(cell).or_default().push(i);
    }
    let mut assigned = vec![Secondary::Coil; residues.len()];
    for (i, partner) in nearest.iter().enumerate() {
        if let Some((_, j)) = partner {
            let (a, b) = (positions[i].0, positions[*j].0);
            if run[a] == run[b] && a.abs_diff(b) == 4 {
                assigned[a] = Secondary::Helix;
            }
        }
    }
    fill_gaps(&mut assigned, &previous, &next, Secondary::Helix);
    for (i, partner) in nearest.iter().enumerate() {
        if let Some((_, j)) = partner {
            let (a, b) = (positions[i].0, positions[*j].0);
            if assigned[a] != Secondary::Helix && assigned[b] != Secondary::Helix {
                assigned[a] = Secondary::Sheet;
                assigned[b] = Secondary::Sheet;
            }
        }
    }
    fill_gaps(&mut assigned, &previous, &next, Secondary::Sheet);
    let raw = assigned.clone();
    for i in 0..assigned.len() {
        if raw[i] != Secondary::Coil
            && previous[i].is_none_or(|a| raw[a] != raw[i])
            && next[i].is_none_or(|b| raw[b] != raw[i])
        {
            assigned[i] = Secondary::Coil;
        }
        residues[i].secondary = assigned[i];
    }
    Some(())
}
fn fill_gaps(
    values: &mut [Secondary],
    previous: &[Option<usize>],
    next: &[Option<usize>],
    kind: Secondary,
) {
    let raw = values.to_vec();
    for i in 0..values.len() {
        if previous[i].is_some_and(|a| raw[a] == kind)
            && next[i].is_some_and(|b| raw[b] == kind)
            && raw[i] == Secondary::Coil
        {
            values[i] = kind;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::molecules::{
        parse,
        raster::{self, Camera, Style},
    };
    const FIXTURE: &str = include_str!("../../tests/fixtures/molecules/cartoon.pdb");
    fn atom(
        id: usize,
        name: &str,
        element: &str,
        chain: &str,
        seq: i64,
        ins: &str,
        p: [f32; 3],
    ) -> String {
        format!("ATOM  {id:>5} {name:<4} ALA {chain}{seq:>4}{ins:1}   {:>8.3}{:>8.3}{:>8.3}  1.00  0.00          {element:>2}",p[0],p[1],p[2])
    }
    #[test]
    fn native_cartoon_pdb_keeps_helix_sheet_nucleic_guides_and_full_model() {
        let read = parse("cartoon.pdb", FIXTURE).unwrap();
        let polymer = read.polymer.as_ref().unwrap();
        assert_eq!(polymer.source, SecondarySource::File);
        assert_eq!(polymer.residues.len(), 22);
        assert_eq!(read.geometry().0.len(), 88);
        assert_eq!(
            polymer
                .residues
                .iter()
                .filter(|r| r.secondary == Secondary::Helix)
                .count(),
            8
        );
        assert_eq!(
            polymer
                .residues
                .iter()
                .filter(|r| r.secondary == Secondary::Sheet)
                .count(),
            8
        );
        assert_eq!(
            polymer
                .residues
                .iter()
                .filter(|r| r.kind == Kind::Nucleic)
                .count(),
            6
        );
        assert!(polymer.residues.iter().all(|r| r.guide.is_some()));
        assert_eq!(read.bonds.len(), 19);
        assert!(!read.bonds.contains(&(7, 8)) && !read.bonds.contains(&(15, 16)));
        assert_eq!(Style::initial(&read), Style::Cartoon);
    }
    #[test]
    fn native_cartoon_respects_insertion_codes_gaps_ter_chains_and_distance() {
        let mut lines = Vec::new();
        for (i, (number, ins)) in [(10, ""), (10, "A"), (10, "B"), (11, "")]
            .iter()
            .enumerate()
        {
            lines.push(atom(
                i + 1,
                "CA",
                "C",
                "A",
                *number,
                ins,
                [i as f32 * 3.8, 0., 0.],
            ));
        }
        lines.push("TER".into());
        for (i, (chain, number, x)) in [
            ("A", 12, 15.),
            ("A", 14, 19.),
            ("A", 15, 100.),
            ("B", 16, 104.),
        ]
        .iter()
        .enumerate()
        {
            lines.push(atom(i + 5, "CA", "C", chain, *number, "", [*x, 0., 0.]));
        }
        let read = parse("breaks.pdb", &lines.join("\n")).unwrap();
        assert_eq!(read.bonds, [(0, 1), (1, 2), (2, 3)]);
        assert_eq!(
            read.polymer.unwrap().residues[1]
                .author
                .as_ref()
                .unwrap()
                .insertion,
            "A"
        );
    }
    #[test]
    fn native_cartoon_mmcif_keeps_label_and_author_namespaces_and_first_model() {
        let text="data_model\nloop_\n_atom_site.group_PDB\n_atom_site.type_symbol\n_atom_site.label_atom_id\n_atom_site.label_asym_id\n_atom_site.label_seq_id\n_atom_site.auth_asym_id\n_atom_site.auth_seq_id\n_atom_site.pdbx_PDB_ins_code\n_atom_site.Cartn_x\n_atom_site.Cartn_y\n_atom_site.Cartn_z\n_atom_site.pdbx_PDB_model_num\n\
            ATOM C CA X 1 A 10 A 0 0 0 1\nATOM C CA X 99 A 999 ? 999 0 0 2\nATOM C CA X 2 A 10 B 3.8 0 0 1\nATOM C CA Y 1 A 10 A 20 0 0 1\nATOM C CA Y 2 A 10 B 23.8 0 0 1\n#\n\
            _struct_conf.conf_type_id HELX_P\n_struct_conf.beg_label_asym_id X\n_struct_conf.end_label_asym_id X\n_struct_conf.beg_label_seq_id 1\n_struct_conf.end_label_seq_id 2\n_struct_conf.beg_auth_asym_id A\n_struct_conf.end_auth_asym_id A\n_struct_conf.beg_auth_seq_id 10\n_struct_conf.end_auth_seq_id 10\n_struct_conf.pdbx_beg_PDB_ins_code A\n_struct_conf.pdbx_end_PDB_ins_code B\n\
            loop_\n_struct_sheet_range.beg_label_asym_id\n_struct_sheet_range.end_label_asym_id\n_struct_sheet_range.beg_label_seq_id\n_struct_sheet_range.end_label_seq_id\nY Y 1 2\n";
        let read = parse("labels.mmcif", text).unwrap();
        assert_eq!(read.geometry().0.len(), 4);
        assert_eq!(read.bonds, [(0, 1), (2, 3)]);
        let residues = read.polymer.unwrap().residues;
        assert_eq!(
            residues.iter().map(|r| r.secondary).collect::<Vec<_>>(),
            [
                Secondary::Helix,
                Secondary::Helix,
                Secondary::Sheet,
                Secondary::Sheet
            ]
        );
        assert_eq!(residues[1].author.as_ref().unwrap().insertion, "B");
        assert_eq!(residues[2].label.as_ref().unwrap().chain, "Y");
        // A partial author identity never borrows its number from label IDs.
        let text = text.replace("A 10 A", "? 10 A").replace("A 10 B", "? 10 B");
        assert_eq!(
            parse("labels.mmcif", &text).unwrap().bonds,
            [(0, 1), (2, 3)]
        );
    }
    #[test]
    fn native_cartoon_nucleic_c4_fallback_and_calcium_are_distinct() {
        let text = [
            atom(1, "P", "P", "A", 1, "", [0., 0., 0.]),
            atom(2, "C4'", "C", "A", 1, "", [1., 0., 0.]),
            atom(3, "C4'", "C", "A", 2, "", [5., 0., 0.]),
            atom(4, "CA", "Ca", "A", 3, "", [9., 0., 0.]),
        ]
        .join("\n");
        let read = parse("nucleic.pdb", &text).unwrap();
        assert_eq!(read.atoms.len(), 2);
        assert_eq!(read.atoms[0].position, [0., 0., 0.]);
        assert_eq!(read.bonds, [(0, 1)]);
        assert!(read
            .polymer
            .as_ref()
            .unwrap()
            .residues
            .iter()
            .all(|r| r.kind == Kind::Nucleic));
        assert_eq!(read.geometry().0.len(), 4);
    }
    fn contacts_builder() -> Builder {
        let mut builder = Builder::default();
        for r in 0..8 {
            let id = ResidueId::new("A", &(r + 1).to_string(), "").unwrap();
            for (name, p) in [
                ("CA", [r as f32 * 3.8, 0., 0.]),
                ("N", [r as f32 * 20., 0., 0.]),
                (
                    "O",
                    [
                        if r >= 4 {
                            (r - 4) as f32 * 20. + 2.8
                        } else {
                            500. + r as f32 * 20.
                        },
                        0.,
                        0.,
                    ],
                ),
            ] {
                builder.atom(
                    &Atom {
                        element: if name == "CA" { "C" } else { name }.into(),
                        position: p,
                        chain: "A".into(),
                    },
                    name,
                    Some(id.clone()),
                    None,
                    0,
                );
            }
        }
        builder
    }
    #[test]
    fn native_cartoon_contact_estimates_are_marked_and_file_ranges_take_priority() {
        let (_, _, polymer) = contacts_builder().finish(&[]).unwrap();
        assert_eq!(polymer.source, SecondarySource::Estimated);
        assert!(polymer
            .residues
            .iter()
            .all(|r| r.secondary == Secondary::Helix));
        let range = Range {
            author: Some((
                ResidueId::new("A", "1", "").unwrap(),
                ResidueId::new("A", "8", "").unwrap(),
            )),
            label: None,
            secondary: Secondary::Sheet,
        };
        let (_, _, polymer) = contacts_builder().finish(&[range]).unwrap();
        assert_eq!(polymer.source, SecondarySource::File);
        assert!(polymer
            .residues
            .iter()
            .all(|r| r.secondary == Secondary::Sheet));
    }
    #[test]
    fn native_cartoon_cross_chain_contacts_do_not_create_helices() {
        let mut builder = Builder::default();
        for chain in ["A", "B"] {
            for i in 0..3 {
                let id = ResidueId::new(chain, &(i + 1).to_string(), "").unwrap();
                let ca = [i as f32 * 3.8, if chain == "A" { 0. } else { 10. }, 0.];
                let n = [i as f32 * 20., if chain == "A" { 0. } else { 100. }, 0.];
                let o = [
                    i as f32 * 20. + 2.8,
                    if chain == "B" { 0. } else { 100. },
                    0.,
                ];
                for (name, p) in [("CA", ca), ("N", n), ("O", o)] {
                    builder.atom(
                        &Atom {
                            element: if name == "CA" { "C" } else { name }.into(),
                            position: p,
                            chain: chain.into(),
                        },
                        name,
                        Some(id.clone()),
                        None,
                        0,
                    );
                }
            }
        }
        let (_, _, polymer) = builder.finish(&[]).unwrap();
        assert!(polymer
            .residues
            .iter()
            .all(|r| r.secondary == Secondary::Sheet));
    }
    #[test]
    fn native_cartoon_conflicting_annotations_and_dense_contacts_are_bounded() {
        let first = Range {
            author: Some((
                ResidueId::new("A", "1", "").unwrap(),
                ResidueId::new("A", "8", "").unwrap(),
            )),
            label: None,
            secondary: Secondary::Helix,
        };
        let second = Range {
            secondary: Secondary::Sheet,
            ..first.clone()
        };
        assert!(contacts_builder().finish(&[first, second]).is_none());
        let mut builder = Builder::default();
        for i in 0..2000 {
            let id = ResidueId::new("A", &(i + 1).to_string(), "").unwrap();
            for name in ["CA", "N", "O"] {
                builder.atom(
                    &Atom {
                        element: if name == "CA" { "C" } else { name }.into(),
                        position: [0.; 3],
                        chain: "A".into(),
                    },
                    name,
                    Some(id.clone()),
                    None,
                    0,
                );
            }
        }
        assert!(builder.finish(&[]).is_none());
    }
    #[test]
    fn native_cartoon_raster_rotates_with_atoms_and_refuses_corrupt_backbones() {
        let model = parse("cartoon.pdb", FIXTURE).unwrap();
        let image = raster::render(&model, Camera::default(), Style::Cartoon, 640, 480).unwrap();
        let atoms =
            raster::render(&model, Camera::default(), Style::BallAndStick, 640, 480).unwrap();
        let turned = raster::render(
            &model,
            Camera {
                yaw: 0.7,
                pitch: 0.35,
                ..Camera::default()
            },
            Style::Cartoon,
            640,
            480,
        )
        .unwrap();
        assert_ne!(image.rgba, atoms.rgba);
        assert_ne!(image.rgba, turned.rgba);
        #[cfg(feature = "svg")]
        if std::env::var_os("WISP_CARTOON_PREVIEW").is_some() {
            std::fs::write(
                "../../target/native-cartoon-front.png",
                image.png().unwrap(),
            )
            .unwrap();
            std::fs::write(
                "../../target/native-cartoon-turned.png",
                turned.png().unwrap(),
            )
            .unwrap();
        }
        let mut bad = model.clone();
        bad.polymer.as_mut().unwrap().residues.pop();
        assert!(raster::render(&bad, Camera::default(), Style::Cartoon, 100, 100).is_err());
        let mut bad = model.clone();
        bad.polymer.as_mut().unwrap().residues[0].guide = Some([f32::NAN, 0., 0.]);
        assert!(raster::render(&bad, Camera::default(), Style::Cartoon, 100, 100).is_err());
        let mut bad = model;
        bad.bonds.push((0, 99));
        assert!(raster::render(&bad, Camera::default(), Style::Cartoon, 100, 100).is_err());
        let small = parse("ethanol.smi", "CCO").unwrap();
        assert_eq!(Style::initial(&small), Style::Diagram);
        assert_eq!(
            raster::render(&small, Camera::default(), Style::Cartoon, 100, 100)
                .unwrap()
                .rgba,
            raster::render(&small, Camera::default(), Style::BallAndStick, 100, 100)
                .unwrap()
                .rgba
        );
    }
}

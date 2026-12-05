//! Hydrogen label counts, without adding coordinates or changing bond orders.
//! SMILES organic-subset rules: OpenSMILES, Organic Subset / Hydrogens.
//! CTfile defaults follow the legacy RDKit viewer's documented allowed valences:
//! https://www.rdkit.org/docs/RDKit_Book.html#valence-calculation-and-allowed-valences
//! Explicit CTfile VAL and query semantics follow CTfile Formats 2020.
use super::{BondQuery, Chemistry, Convention, Label, DATIVE, ELEMENTS, HYDROGEN};
use crate::molecules::Structure;

#[derive(Clone, Copy, Default)]
struct Bound {
    /// Twice the bond-order sum; aromatic bonds contribute three.
    sum: u32,
    ordinary: u32,
    aromatic: u32,
    degree: u32,
    multiple: bool,
    broken_aromatic: bool,
    ring: bool,
    query: bool,
}

pub(super) fn infer(chem: &mut Chemistry, model: &Structure) {
    for label in &mut chem.atoms {
        label.inferred_hydrogens = None;
    }
    if chem.convention == Convention::Unspecified
        || chem.atoms.len() != model.atoms.len()
        || model.bonds.len() != model.orders.len()
        || model.atoms.len() > super::super::MAX_ATOMS
        || model.bonds.len() > 500_000
        || !chem.valid_attachments(model.atoms.len(), model.bonds.len())
    {
        return;
    }
    let mut bounds = vec![Bound::default(); model.atoms.len()];
    for (index, (&(a, b), &order)) in model.bonds.iter().zip(&model.orders).enumerate() {
        if a >= bounds.len() || b >= bounds.len() || a == b || !matches!(order, 1..=10) {
            return;
        }
        if let Some(attachment) = chem.attachment(index) {
            for i in [a, b].into_iter().chain(attachment.atoms.iter().copied()) {
                bounds[i].query = true;
            }
            continue;
        }
        if order == HYDROGEN {
            continue;
        }
        if BondQuery::from_order(order).is_some() {
            bounds[a].query = true;
            bounds[b].query = true;
            continue;
        }
        if order == DATIVE {
            bounds[b].degree += 1;
            bounds[b].sum += 2;
            bounds[b].ordinary += 1;
            continue;
        }
        for atom in [a, b] {
            let bound = &mut bounds[atom];
            bound.degree += 1;
            bound.sum += if order == 4 { 3 } else { 2 * u32::from(order) };
            if order == 4 {
                bound.aromatic += 1;
            } else {
                bound.ordinary += u32::from(order);
                bound.multiple |= order > 1;
            }
        }
    }
    if bounds.iter().any(|b| b.aromatic > 0) || chem.atoms.iter().any(|a| a.aromatic) {
        let mut ring_orders = std::borrow::Cow::Borrowed(model.orders.as_slice());
        for attachment in &chem.attachments {
            // A multi-endpoint carrier must not create a definite aromatic cycle.
            ring_orders.to_mut()[attachment.bond] = HYDROGEN;
        }
        let bridges = bridges(model.atoms.len(), &model.bonds, &ring_orders);
        for (i, &(a, b)) in model.bonds.iter().enumerate() {
            if matches!(ring_orders[i], DATIVE | HYDROGEN) {
                continue;
            }
            for atom in [a, b] {
                bounds[atom].ring |= !bridges[i];
                bounds[atom].broken_aromatic |= bridges[i] && model.orders[i] == 4;
            }
        }
    }
    for (i, label) in chem.atoms.iter_mut().enumerate() {
        if label.hydrogens.is_none() {
            label.inferred_hydrogens =
                count(&model.atoms[i].element, label, bounds[i], chem.convention);
        }
    }
}

// Iterative low-link traversal: ring membership is O(atoms+bonds), with no
// recursive stack or per-bond path searches on a large source model.
fn bridges(n: usize, edges: &[(usize, usize)], orders: &[u8]) -> Vec<bool> {
    let mut adj = vec![Vec::new(); n];
    for (id, &(a, b)) in edges.iter().enumerate() {
        if matches!(orders[id], DATIVE | HYDROGEN) {
            continue;
        }
        adj[a].push((b, id));
        adj[b].push((a, id));
    }
    let mut found = vec![usize::MAX; n];
    let mut low = vec![0; n];
    let mut out = vec![false; edges.len()];
    let mut clock = 0;
    for root in 0..n {
        if found[root] != usize::MAX {
            continue;
        }
        found[root] = clock;
        low[root] = clock;
        clock += 1;
        let mut stack = vec![(root, usize::MAX, 0)];
        while let Some(&(node, parent_edge, next)) = stack.last() {
            if next < adj[node].len() {
                stack.last_mut().unwrap().2 += 1;
                let (neighbour, edge) = adj[node][next];
                if edge == parent_edge {
                    continue;
                }
                if found[neighbour] == usize::MAX {
                    found[neighbour] = clock;
                    low[neighbour] = clock;
                    clock += 1;
                    stack.push((neighbour, edge, 0));
                } else {
                    low[node] = low[node].min(found[neighbour]);
                }
            } else {
                stack.pop();
                if let Some(&(parent, _, _)) = stack.last() {
                    out[parent_edge] = low[node] > found[parent];
                    low[parent] = low[parent].min(low[node]);
                }
            }
        }
    }
    out
}

fn count(element: &str, label: &Label, b: Bound, convention: Convention) -> Option<u8> {
    if label.hydrogen_query || label.query.is_some() || label.attachment_point.is_some() || b.query
    {
        return None;
    }
    if label.valence == Some(0) {
        return Some(0);
    }
    if element == "*" {
        return Some(0);
    }
    let aromatic = label.aromatic || b.aromatic > 0;
    let mut used = b.sum.div_ceil(2);
    if aromatic {
        if !b.ring || b.broken_aromatic || (b.aromatic == 0 && !b.multiple) {
            return None;
        }
        match (convention, element) {
            (Convention::Smiles, "N" | "O" | "P" | "S") => return Some(0),
            (_, "C" | "B") => {
                let v = if element == "C" { 4 } else { 3 };
                if b.ordinary > v || b.degree > v {
                    return None;
                }
                // Fused aromatic atoms and exocyclic double bonds can have a
                // fractional bond-order sum above their ordinary valence.
                used = used.min(v);
            }
            // A CTfile aromatic heteroatom alone does not distinguish pyridine
            // from pyrrole-like hydrogenation. Keep it explicitly unresolved.
            _ => return None,
        }
    }
    if let Some(valence) = label.valence {
        return u32::from(valence)
            .checked_sub(used)
            .and_then(|n| u8::try_from(n).ok());
    }
    if convention == Convention::Smiles {
        let choices: &[u8] = match element {
            "B" => &[3],
            "C" => &[4],
            "N" | "P" => &[3, 5],
            "O" => &[2],
            "S" => &[2, 4, 6],
            "F" | "Cl" | "Br" | "I" => &[1],
            _ => return None,
        };
        return Some(
            choices
                .iter()
                .copied()
                .find(|v| u32::from(*v) >= used)
                .map(|v| (u32::from(v) - used) as u8)
                .unwrap_or(0),
        );
    }
    let z = ELEMENTS.split_whitespace().position(|e| e == element)? + 1;
    let (original, _) = allowed(z);
    if original.is_empty() {
        return Some(0);
    }
    if z == 1 && label.charge.abs() == 1 {
        return Some(0);
    }
    let effective = usize::try_from(z as i32 - i32::from(label.charge)).ok()?;
    if effective == 0 || effective > 118 {
        return None;
    }
    let closed_shell_cation = label.charge > 0
        && matches!(z, 3 | 4 | 11 | 12 | 19 | 20 | 37 | 38 | 55 | 56)
        && allowed(effective).0.first() == Some(&0);
    if period(effective) != period(z) && !closed_shell_cation {
        return None;
    }
    let (choices, unbounded) =
        if matches!((element, label.charge), ("P" | "As", -2) | ("S" | "Se", -1)) {
            (&[1, 3, 5][..], false)
        } else {
            allowed(effective)
        };
    if choices.is_empty() {
        return Some(0);
    }
    let radicals = match label.radical {
        0 => 0,
        2 => 1,
        1 | 3 => 2,
        _ => return None,
    };
    used += radicals;
    if aromatic {
        let target = u32::from(choices[0]);
        return target.checked_sub(used).map(|h| h as u8);
    }
    choices
        .iter()
        .copied()
        .find(|v| u32::from(*v) >= used)
        .map(|v| (u32::from(v) - used) as u8)
        .or_else(|| unbounded.then_some(0))
}

fn period(z: usize) -> u8 {
    match z {
        1..=2 => 1,
        3..=10 => 2,
        11..=18 => 3,
        19..=36 => 4,
        37..=54 => 5,
        55..=86 => 6,
        _ => 7,
    }
}
/// Finite allowed valences and whether higher explicit valences are unbounded.
/// Data follows the public RDKit Book table, rather than a chemical-family
/// prefix or a guess from element colour.
fn allowed(z: usize) -> (&'static [u8], bool) {
    match z {
        1 => (&[1], false),
        2 | 10 | 18 | 36 | 86 => (&[0], false),
        3 | 11 | 19 | 37 | 55 => (&[1], true),
        4 => (&[2], false),
        12 | 20 | 38 | 56 => (&[2], true),
        5 | 13 | 31 | 49 => (&[3], false),
        6 | 14 | 32 => (&[4], false),
        7 => (&[3], false),
        8 => (&[2], false),
        9 | 17 | 35 => (&[1], false),
        15 | 33 | 51 | 83 => (&[3, 5], false),
        16 | 34 | 52 | 84 => (&[2, 4, 6], false),
        50 | 82 => (&[2, 4], false),
        53 | 85 => (&[1, 3, 5], false),
        54 => (&[0, 2, 4, 6], false),
        _ => (&[], true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_points_leave_unknown_site_counts_without_overwriting_explicit_hydrogens() {
        let m = super::super::super::molfile(include_str!(
            "../../../tests/fixtures/molecules/attachment-points-v3000.mol"
        ))
        .unwrap();
        let mut c = m.chemistry.clone().unwrap();
        c.atoms[0].hydrogens = Some(1);
        infer(&mut c, &m);
        assert_eq!(c.atoms[0].displayed_hydrogens(), Some(1));
        assert!(c.atoms[3].displayed_hydrogens().is_none());
        assert!(c.atoms[4].displayed_hydrogens().is_none());
        assert_eq!(c.atoms[1].displayed_hydrogens(), Some(2));
    }
    #[test]
    fn dative_hydrogens_use_acceptor_valence_and_exclude_coordinate_ring_closures() {
        for (source, h) in [
            ("N->[Cu+2]", 3),
            ("N<-[Cu+2]", 2),
            ("CN->[Cu+2]", 2),
            ("CN<-[Cu+2]", 1),
        ] {
            let model = crate::molecules::parse("dative.smi", source).unwrap();
            let n = model.atoms.iter().position(|a| a.element == "N").unwrap();
            assert_eq!(
                model.chemistry.unwrap().atoms[n].displayed_hydrogens(),
                Some(h),
                "{source}"
            );
        }
        let model =
            crate::molecules::parse("bipy.smi", "c1cccn->2c1-c1n->3cccc1.[Cu]23(Cl)Cl").unwrap();
        for (atom, label) in model
            .atoms
            .iter()
            .zip(&model.chemistry.as_ref().unwrap().atoms)
        {
            if atom.element == "N" {
                assert_eq!(label.displayed_hydrogens(), Some(0));
            }
        }
        // A dative closure must not turn an otherwise open aromatic chain into
        // a covalent aromatic ring for structural hydrogen inference.
        let edges = [(0, 1), (1, 2), (2, 0)];
        let marks = bridges(3, &edges, &[4, 4, DATIVE]);
        assert_eq!(marks[..2], [true, true]);
    }
    #[cfg(feature = "svg")]
    use crate::molecules::{
        diagram,
        raster::{render_png, Camera, Style},
    };
    use crate::molecules::{parse, Notice};
    fn counts(m: &Structure) -> Vec<Option<u8>> {
        m.chemistry
            .as_ref()
            .unwrap()
            .atoms
            .iter()
            .map(Label::displayed_hydrogens)
            .collect()
    }
    fn smiles(s: &str) -> Vec<Option<u8>> {
        counts(&parse("model.smi", s).unwrap())
    }
    fn file(atoms: &[&str], bonds: &[(usize, usize, u8)]) -> Structure {
        let mut text=format!("hydrogen fixture\n\n\n  0  0  0     0  0            999 V3000\nM  V30 BEGIN CTAB\nM  V30 COUNTS {} {} 0 0 0\nM  V30 BEGIN ATOM\n",atoms.len(),bonds.len());
        for (i, value) in atoms.iter().enumerate() {
            let (element, props) = value.split_once(' ').unwrap_or((value, ""));
            text += &format!(
                "M  V30 {} {element} {} 0 0 0 {props}\n",
                i + 1,
                i as f32 * 1.5
            );
        }
        text += "M  V30 END ATOM\nM  V30 BEGIN BOND\n";
        for (i, &(a, b, o)) in bonds.iter().enumerate() {
            text += &format!("M  V30 {} {o} {} {}\n", i + 1, a + 1, b + 1);
        }
        text += "M  V30 END BOND\nM  V30 END CTAB\nM  END\n";
        // Exercise the structural rules independently of optional native
        // chemistry, whose validated aromatic refinement has its own tests.
        crate::molecules::molfile(&text).unwrap()
    }
    #[test]
    fn multi_attachment_hydrogens_stay_unknown_and_carriers_do_not_close_aromatic_rings() {
        use crate::molecules::chemistry::{AttachmentMode, MultiAttachment};
        let mut m = file(
            &["C", "C", "C", "N", "O"],
            &[(0, 1, 4), (1, 2, 4), (2, 0, 1)],
        );
        let mut c = m.chemistry.take().unwrap();
        c.attachments = vec![MultiAttachment {
            bond: 2,
            mode: AttachmentMode::Any,
            atoms: vec![3],
        }];
        c.atoms[0].hydrogens = Some(2);
        infer(&mut c, &m);
        assert_eq!(
            c.atoms
                .iter()
                .map(|a| a.displayed_hydrogens())
                .collect::<Vec<_>>(),
            [Some(2), None, None, None, Some(2)]
        );
    }
    #[test]
    fn hydrogen_bonds_do_not_change_valence_or_close_aromatic_rings() {
        assert_eq!(
            counts(&file(&["N", "O"], &[(0, 1, HYDROGEN)])),
            [Some(3), Some(2)]
        );
        assert_eq!(
            counts(&file(&["O", "H", "O"], &[(0, 1, 1), (1, 2, HYDROGEN)])),
            [Some(1), Some(0), Some(2)]
        );
        let edges = [(0, 1), (1, 2), (2, 0)];
        let flags = bridges(3, &edges, &[4, 4, HYDROGEN]);
        assert_eq!(&flags[..2], &[true, true]);
        assert!(counts(&file(
            &["C", "C", "C"],
            &[(0, 1, 4), (1, 2, 4), (2, 0, HYDROGEN)]
        ))
        .iter()
        .all(Option::is_none));
    }
    #[test]
    fn query_bonds_hydrogens_are_unknown_only_at_affected_atoms() {
        for order in 5..=8 {
            let mut m = file(&["C VAL=4", "C", "C"], &[(0, 1, order), (1, 2, 1)]);
            assert_eq!(counts(&m), [None, None, Some(3)]);
            let mut c = m.chemistry.take().unwrap();
            c.atoms[0].hydrogens = Some(2);
            infer(&mut c, &m);
            assert_eq!(c.atoms[0].displayed_hydrogens(), Some(2));
            assert_eq!(c.atoms[1].displayed_hydrogens(), None);
            assert_eq!(c.atoms[2].displayed_hydrogens(), Some(3));
        }
    }
    #[test]
    fn hydrogens_smiles_organic_subset_uses_bond_orders_and_next_valence() {
        for (source, expected) in [
            ("C", vec![4]),
            ("N", vec![3]),
            ("Cl", vec![1]),
            ("CCO", vec![3, 2, 1]),
            ("CC(=O)O", vec![3, 0, 0, 1]),
            ("C=C", vec![2, 2]),
            ("C#N", vec![1, 0]),
            ("O=S=O", vec![0, 0, 0]),
            ("P(=O)(O)O", vec![1, 0, 1, 1]),
            ("N(=O)=O", vec![1, 0, 0]),
            ("*C", vec![0, 3]),
        ] {
            assert_eq!(
                smiles(source),
                expected.into_iter().map(Some).collect::<Vec<_>>(),
                "{source}"
            );
        }
    }
    #[test]
    fn hydrogens_smiles_brackets_and_explicit_hydrogen_atoms_take_priority() {
        for (source, expected) in [
            ("[C]", vec![0]),
            ("[NH4+]", vec![4]),
            ("[N+]", vec![0]),
            ("[13CH3][OH]", vec![3, 1]),
            ("[H]O[H]", vec![0, 0, 0]),
            ("[2H][CH2]C", vec![0, 2, 3]),
            ("C([H])([H])([H])[H]", vec![0, 0, 0, 0, 0]),
            ("[nH]1cccc1", vec![1, 1, 1, 1, 1]),
        ] {
            assert_eq!(
                smiles(source),
                expected.into_iter().map(Some).collect::<Vec<_>>(),
                "{source}"
            );
        }
        let model = parse("bracket.smi", "[NH4+]").unwrap();
        let label = &model.chemistry.as_ref().unwrap().atoms[0];
        assert_eq!(label.hydrogens, Some(4));
        assert_eq!(label.inferred_hydrogens, None);
        let model = parse("implicit.smi", "N").unwrap();
        let label = &model.chemistry.as_ref().unwrap().atoms[0];
        assert_eq!(label.hydrogens, None);
        assert_eq!(label.inferred_hydrogens, Some(3));
    }
    #[test]
    fn hydrogens_aromatic_rings_fusions_and_heteroatoms_keep_their_hydrogenation() {
        for (source, total) in [
            ("c1ccccc1", 6),
            ("c1ccc2ccccc2c1", 8),
            ("c1ccccc1-c2ccccc2", 10),
            ("Oc1ccccc1", 6),
            ("n1ccccc1", 5),
            ("o1cccc1", 4),
            ("[nH]1cccc1", 5),
            ("O=c1cc[nH]cc1", 5),
        ] {
            let values = smiles(source);
            assert!(values.iter().all(Option::is_some), "{source}");
            assert_eq!(
                values.into_iter().flatten().map(u32::from).sum::<u32>(),
                total,
                "{source}"
            );
        }
        for source in ["c", "CccccC", "c1ccccc1:c2ccccc2"] {
            let m = parse("nonring.smi", source).unwrap();
            assert!(m.chemistry.unwrap().unresolved_hydrogens() > 0, "{source}");
        }
    }
    #[test]
    fn hydrogens_ctfile_charge_radicals_and_default_valences_reach_labels() {
        let m = file(
            &["C", "C", "O", "O CHG=-1"],
            &[(0, 1, 1), (1, 2, 2), (1, 3, 1)],
        );
        assert_eq!(counts(&m), [Some(3), Some(0), Some(0), Some(0)]);
        assert!(!m
            .chemistry
            .as_ref()
            .unwrap()
            .notice_needed(Notice::ChemicalAnnotations, true));
        assert!(m.notices.contains(&Notice::ChemicalAnnotations));
        for (atom, h) in [
            ("N CHG=1", 4),
            ("O CHG=-1", 1),
            ("B CHG=-1", 4),
            ("S CHG=-1", 1),
            ("P CHG=-2", 1),
            ("C RAD=2", 3),
            ("C RAD=1", 2),
            ("C RAD=3", 2),
            ("Fe CHG=3", 0),
            ("Na CHG=1", 0),
            ("He", 0),
            ("H CHG=1", 0),
            ("H RAD=2", 0),
            ("Mg", 2),
        ] {
            assert_eq!(counts(&file(&[atom], &[])), [Some(h)], "{atom}");
        }
        assert_eq!(
            counts(&file(
                &["P", "F", "F", "F", "F", "F"],
                &[(0, 1, 1), (0, 2, 1), (0, 3, 1), (0, 4, 1), (0, 5, 1)]
            )),
            vec![Some(0); 6]
        );
        assert_eq!(
            counts(&file(
                &["Mg", "C", "C", "C"],
                &[(0, 1, 1), (0, 2, 1), (0, 3, 1)]
            ))[0],
            Some(0)
        );
    }
    #[test]
    fn hydrogens_ctfile_explicit_valence_and_queries_do_not_get_reinterpreted() {
        for (atom, h) in [
            ("N VAL=4", Some(3)),
            ("N VAL=-1", Some(0)),
            ("N VAL=1", Some(0)),
            ("N HCOUNT=3", None),
            ("N HCOUNT=-1", None),
            ("N UNSAT=1", None),
            ("N VAL=4 HCOUNT=1", None),
            ("O CHG=15", None),
        ] {
            assert_eq!(counts(&file(&[atom, "C"], &[(0, 1, 1)]))[0], h, "{atom}");
        }
        // Explicit valence includes the requested H count; radical correction
        // applies only when a default valence is being selected.
        assert_eq!(
            counts(&file(&["C RAD=2 VAL=4", "C"], &[(0, 1, 1)]))[0],
            Some(3)
        );
        let source = include_str!("../../../tests/fixtures/molecules/labels-v2000.mol");
        let change = |value: &str| {
            let mut lines: Vec<_> = source.lines().map(str::to_owned).collect();
            lines[4].replace_range(48..51, value);
            lines.join("\n") + "\n"
        };
        for (value, h) in [
            ("  0", Some(1)),
            ("  3", Some(0)),
            (" 15", Some(0)),
            ("  1", None),
        ] {
            assert_eq!(counts(&parse("v2000.mol", &change(value)).unwrap())[0], h);
        }
        assert!(parse("v2000.mol", &change(" 16")).is_none());
        assert!(parse("v2000.mol", &change(" -1")).is_none());
    }
    #[test]
    fn hydrogens_ambiguous_aromatic_ctfiles_and_impossible_valences_are_disclosed() {
        let bonds = [
            (0, 1, 4),
            (1, 2, 4),
            (2, 3, 4),
            (3, 4, 4),
            (4, 5, 4),
            (5, 0, 4),
        ];
        let m = file(&["C", "C", "C", "C", "C", "C"], &bonds);
        assert_eq!(counts(&m), vec![Some(1); 6]);
        let m = file(&["N", "C", "C", "C", "C", "C"], &bonds);
        assert_eq!(counts(&m)[0], None);
        assert_eq!(m.chemistry.as_ref().unwrap().unresolved_hydrogens(), 1);
        assert!(m
            .chemistry
            .as_ref()
            .unwrap()
            .notice_needed(Notice::ChemicalAnnotations, true));
        let m = file(
            &["N", "F", "F", "F", "F"],
            &[(0, 1, 1), (0, 2, 1), (0, 3, 1), (0, 4, 1)],
        );
        assert_eq!(counts(&m)[0], None);
        let mut bad = m.clone();
        let mut chem = bad.chemistry.take().unwrap();
        bad.bonds[0].1 = usize::MAX;
        infer(&mut chem, &bad);
        assert!(chem.atoms.iter().all(|a| a.inferred_hydrogens.is_none()));
    }
    #[test]
    fn hydrogens_ring_membership_handles_bridges_disconnected_and_large_models() {
        assert_eq!(
            bridges(
                7,
                &[(0, 1), (1, 2), (2, 0), (2, 3), (4, 5), (5, 6)],
                &[1; 6]
            ),
            [false, false, false, true, true, true]
        );
        let mut edges: Vec<_> = (1..50_000).map(|i| (i - 1, i)).collect();
        assert!(bridges(50_000, &edges, &vec![1; edges.len()])
            .iter()
            .all(|b| *b));
        edges.push((49_999, 0));
        assert!(bridges(50_000, &edges, &vec![1; edges.len()])
            .iter()
            .all(|b| !*b));
    }
    #[cfg(feature = "svg")]
    #[test]
    fn hydrogens_inferred_and_explicit_diagrams_agree_without_adding_geometry() {
        let implicit = parse("ethanol.smi", "CCO").unwrap();
        let explicit = parse("ethanol.smi", "[CH3][CH2][OH]").unwrap();
        assert_eq!(implicit.atoms, explicit.atoms);
        assert_eq!(implicit.bonds, explicit.bonds);
        assert_eq!(
            diagram::svg(&implicit, Camera::default(), 640, 480).unwrap(),
            diagram::svg(&explicit, Camera::default(), 640, 480).unwrap()
        );
        for (name, m) in [
            ("ethanol", implicit),
            ("aromatic", parse("pyrrole.smi", "[nH]1cccc1").unwrap()),
        ] {
            let png = render_png(&m, Camera::default(), Style::Diagram, 640, 480).unwrap();
            let image = image::load_from_memory(&png).unwrap().into_rgba8();
            assert!(image.pixels().filter(|p| p.0[0] < 150).count() > 200);
            if std::env::var_os("WISP_HYDROGEN_PREVIEW").is_some() {
                std::fs::write(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join(format!("../../target/native-implicit-hydrogen-{name}.png")),
                    png,
                )
                .unwrap();
            }
        }
    }
}

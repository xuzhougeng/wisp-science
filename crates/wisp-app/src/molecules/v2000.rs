//! Fixed-field CTfile input with first-record isolation and annotation precedence.
use super::{
    chemistry::{
        self, AtomList, AtomQuery, BondMark, BondTopology, Chemistry, Convention, Label, LinkNode,
    },
    field, Atom, Structure,
};
use std::collections::HashSet;

fn integer(line: &str, range: std::ops::Range<usize>) -> Option<i32> {
    let value = field(line, range);
    if value.is_empty() {
        Some(0)
    } else {
        value.parse().ok()
    }
}
pub(super) fn read(counts: &str, mut lines: std::str::Lines<'_>) -> Option<Structure> {
    if !field(counts, 33..39).is_empty() && field(counts, 33..39) != "V2000" {
        return None;
    }
    let na = integer(counts, 0..3)?;
    let nb = integer(counts, 3..6)?;
    let lists = integer(counts, 6..9)?;
    if !(1..=999).contains(&na) || !(0..=999).contains(&nb) || !(0..=na).contains(&lists) {
        return None;
    }
    let chiral = integer(counts, 12..15)?;
    if !(0..=1).contains(&chiral) {
        return None;
    }
    let mut chem = Chemistry {
        convention: Convention::Ctfile,
        undrawn_stereo: chiral == 1,
        ..Default::default()
    };
    let mut atoms = Vec::new();
    for _ in 0..na {
        let line = lines.next()?;
        let symbol = field(line, 31..34);
        let query = AtomQuery::from_symbol(symbol);
        let element = if query.is_some() {
            "*".to_owned()
        } else if matches!(symbol, "D" | "T") {
            "H".to_owned()
        } else {
            chemistry::element(symbol)?
        };
        let position = [
            field(line, 0..10).parse().ok()?,
            field(line, 10..20).parse().ok()?,
            field(line, 20..30).parse().ok()?,
        ];
        let delta = integer(line, 34..36)?;
        let charge = integer(line, 36..39)?;
        let parity = integer(line, 39..42)?;
        if !(-3..=4).contains(&delta) || !(0..=7).contains(&charge) || !(0..=3).contains(&parity) {
            return None;
        }
        let mapping = u32::try_from(integer(line, 60..63)?).ok()?;
        let valence = integer(line, 48..51)?;
        let hydrogen_query = integer(line, 42..45)?;
        let h0 = integer(line, 51..54)?;
        if !(0..=15).contains(&valence)
            || !(0..=5).contains(&hydrogen_query)
            || !(0..=1).contains(&h0)
        {
            return None;
        }
        chem.atoms.push(Label {
            query,
            r_groups: chemistry::rgroup_number(symbol).into_iter().collect(),
            isotope: match symbol {
                _ if delta != 0 => None,
                "D" => Some(2.),
                "T" => Some(3.),
                _ => None,
            },
            mass_difference: delta as i8,
            charge: match charge {
                1..=3 => (4 - charge) as i8,
                5..=7 => (4 - charge) as i8,
                _ => 0,
            },
            radical: if charge == 4 { 2 } else { 0 },
            mapping,
            valence: match valence {
                0 => None,
                15 => Some(0),
                n => Some(n as u8),
            },
            hydrogen_query: hydrogen_query != 0 || h0 != 0,
            ..Default::default()
        });
        chem.undrawn_stereo |= parity != 0;
        for range in [42..45, 45..48, 51..54, 54..57, 57..60, 63..66, 66..69] {
            chem.undrawn_labels |= integer(line, range)? != 0;
        }
        atoms.push(Atom {
            element,
            position,
            chain: String::new(),
        });
    }
    let mut bonds = Vec::new();
    let mut orders = Vec::new();
    let mut edges = HashSet::new();
    for _ in 0..nb {
        let line = lines.next()?;
        let (a, b, order, stereo) = (
            integer(line, 0..3)?,
            integer(line, 3..6)?,
            integer(line, 6..9)?,
            integer(line, 9..12)?,
        );
        if !(1..=na).contains(&a)
            || !(1..=na).contains(&b)
            || a == b
            || !edges.insert((a.min(b), a.max(b)))
        {
            return None;
        }
        let mark = match (order, stereo) {
            (1..=9, 0) => BondMark::None,
            (1, 1) => BondMark::Up,
            (1, 6) => BondMark::Down,
            (1, 4) => BondMark::Either,
            (2, 3) => BondMark::Crossed,
            _ => return None,
        };
        chem.bond_topology
            .push(BondTopology::from_code(integer(line, 15..18)?)?);
        chem.undrawn_labels |= integer(line, 18..21)? != 0;
        bonds.push((a as usize - 1, b as usize - 1));
        orders.push(order as u8);
        chem.bonds.push(mark);
    }
    let mut old_lists = HashSet::new();
    for _ in 0..lists {
        let line = lines.next()?;
        let index = usize::try_from(integer(line, 0..3)?).ok()?.checked_sub(1)?;
        let count = usize::try_from(integer(line, 9..10)?).ok()?;
        if !(1..=5).contains(&count)
            || !old_lists.insert(index)
            || line.len() < 10 + count * 4
            || !field(line, 10 + count * 4..line.len()).is_empty()
        {
            return None;
        }
        let exclude = match line.get(4..5)? {
            "T" => true,
            "F" => false,
            _ => return None,
        };
        let elements = (0..count)
            .map(|i| u8::try_from(integer(line, 11 + i * 4..14 + i * 4)?).ok())
            .collect::<Option<Vec<_>>>()?;
        let label = chem.atoms.get_mut(index)?;
        if label.query != Some(AtomQuery::ElementList) {
            return None;
        }
        label.atom_list = Some(AtomList { elements, exclude });
        if !label.valid_atom_list() {
            return None;
        }
    }
    let (mut charge_override, mut isotope_override) = (false, false);
    let mut assigned = HashSet::new();
    let mut text_bytes = 0usize;
    loop {
        let line = lines.next()?;
        if line.trim_end() == "M  END" {
            break;
        }
        if line.starts_with("A  ") || line.starts_with("V  ") {
            let index = line.get(3..line.len().min(6))?.trim();
            if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let index = index.parse::<usize>().ok()?.checked_sub(1)?;
            let label = chem.atoms.get_mut(index)?;
            let alias = line.starts_with('A');
            let text = if alias {
                if !line.get(6..).unwrap_or_default().trim().is_empty() {
                    return None;
                }
                let value = lines.next()?;
                // Never consume the next SD record as an alias payload. M END
                // itself is valid text here and requires a later terminator.
                if value.trim() == "$$$$" {
                    return None;
                }
                value
            } else {
                if line.len() > 6 && line.get(6..7) != Some(" ") {
                    return None;
                }
                line.get(7..).unwrap_or_default()
            };
            text_bytes = text_bytes.checked_add(line.len() + if alias { text.len() } else { 0 })?;
            if text_bytes > 32 * 1024 || !chemistry::valid_atom_text(text) {
                return None;
            }
            let value = (!text.is_empty()).then(|| text.to_owned());
            if alias {
                label.ctfile_alias = value;
            } else {
                label.value = value;
            }
            continue;
        }
        let key = field(line, 0..6);
        if key == "M  AAL" {
            let atom = usize::try_from(integer(line, 7..10)?)
                .ok()?
                .checked_sub(1)?;
            let count = usize::try_from(integer(line, 10..13)?).ok()?;
            if !(1..=2).contains(&count)
                || line.len() < 13 + count * 8
                || !field(line, 13 + count * 8..line.len()).is_empty()
            {
                return None;
            }
            let mut sites = Vec::new();
            for i in 0..count {
                let neighbour = usize::try_from(integer(line, 13 + i * 8..17 + i * 8)?)
                    .ok()?
                    .checked_sub(1)?;
                let number = u32::try_from(integer(line, 17 + i * 8..21 + i * 8)?).ok()?;
                if !(1..=2).contains(&number) {
                    return None;
                }
                sites.push((neighbour, number));
            }
            chem.add_attachment_order(chemistry::AttachmentOrder { atom, sites })?;
            continue;
        }
        if key == "M  LIN" {
            let count = usize::try_from(integer(line, 6..9)?).ok()?;
            if !(1..=4).contains(&count)
                || line.len() < 9 + count * 16
                || !field(line, 9 + count * 16..line.len()).is_empty()
            {
                return None;
            }
            for i in 0..count {
                let offset = 9 + i * 16;
                let atom = usize::try_from(integer(line, offset..offset + 4)?)
                    .ok()?
                    .checked_sub(1)?;
                let max = u32::try_from(integer(line, offset + 4..offset + 8)?).ok()?;
                if max < 2 {
                    return None;
                }
                let mut outside = Vec::new();
                for at in [offset + 8, offset + 12] {
                    let value = usize::try_from(integer(line, at..at + 4)?).ok()?;
                    if value > 0 {
                        outside.push(value - 1);
                    }
                }
                chem.add_link_node(LinkNode {
                    atom,
                    min: 1,
                    max,
                    outside,
                })?;
            }
            continue;
        }
        if key == "M  ALS" {
            let index = usize::try_from(integer(line, 7..10)?)
                .ok()?
                .checked_sub(1)?;
            let count = usize::try_from(integer(line, 10..13)?).ok()?;
            if !(1..=16).contains(&count)
                || !assigned.insert((key.to_owned(), index as i32 + 1))
                || line.len() < 16 + count * 4
                || !field(line, 16 + count * 4..line.len()).is_empty()
            {
                return None;
            }
            let exclude = match line.get(14..15)? {
                "T" => true,
                "F" => false,
                _ => return None,
            };
            let elements = (0..count)
                .map(|i| chemistry::element_number(field(line, 16 + i * 4..20 + i * 4)))
                .collect::<Option<Vec<_>>>()?;
            let label = chem.atoms.get_mut(index)?;
            if label.query != Some(AtomQuery::ElementList) {
                return None;
            }
            label.atom_list = Some(AtomList { elements, exclude });
            if !label.valid_atom_list() {
                return None;
            }
            continue;
        }
        if !matches!(key, "M  CHG" | "M  RAD" | "M  ISO" | "M  RGP" | "M  APO") {
            return None;
        }
        let count = integer(line, 6..9)?;
        if !(1..=8).contains(&count)
            || (key == "M  APO" && count > 2)
            || line.len() < 9 + count as usize * 8
            || !field(line, 9 + count as usize * 8..line.len()).is_empty()
        {
            return None;
        }
        if key == "M  ISO" && !isotope_override {
            for a in &mut chem.atoms {
                a.isotope = None;
                a.mass_difference = 0;
            }
            isotope_override = true;
        } else if matches!(key, "M  CHG" | "M  RAD") && !charge_override {
            for a in &mut chem.atoms {
                a.charge = 0;
                a.radical = 0;
            }
            charge_override = true;
        }
        for i in 0..count as usize {
            let index = integer(line, 9 + i * 8..13 + i * 8)?;
            let value = integer(line, 13 + i * 8..17 + i * 8)?;
            if !(1..=na).contains(&index) || !assigned.insert((key.to_owned(), index)) {
                return None;
            }
            let label = &mut chem.atoms[index as usize - 1];
            match key {
                "M  CHG" if (-15..=15).contains(&value) => label.charge = value as i8,
                "M  RAD" if (0..=3).contains(&value) => label.radical = value as u8,
                "M  ISO" if (1..=999).contains(&value) => label.isotope = Some(value as f32),
                "M  RGP" if (1..=32).contains(&value) && label.query == Some(AtomQuery::RGroup) => {
                    label.r_groups = vec![value as u32];
                }
                "M  APO" if (0..=3).contains(&value) => {
                    label.attachment_point =
                        chemistry::AttachmentPoint::from_v3000(if value == 3 {
                            -1
                        } else {
                            value
                        })?;
                }
                _ => return None,
            }
        }
    }
    if !chem.atoms.iter().all(Label::valid_atom_list)
        || !chem.valid_link_nodes(atoms.len(), &bonds)
        || !chem.valid_attachment_points(atoms.len())
        || !chem.valid_attachment_orders(atoms.len(), &bonds)
    {
        return None;
    }
    let mut model = Structure::plain(atoms, bonds, false, na as usize);
    model.orders = orders;
    chem.finish(&mut model);
    Some(model)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_orders_v2000_preserve_mappings_across_records_and_reject_invalid_sites() {
        let source = include_str!("../../tests/fixtures/molecules/attachment-orders-v2000.mol");
        for input in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&input).unwrap();
            let c = m.chemistry.unwrap();
            assert_eq!(
                c.attachment_orders
                    .iter()
                    .map(|g| (g.atom, g.sites.clone()))
                    .collect::<Vec<_>>(),
                [(1, vec![(0, 2), (2, 1)]), (3, vec![(2, 1), (4, 2)])]
            );
            assert_eq!(m.atoms.len(), 5);
            assert_eq!(m.bonds.len(), 4);
            assert_eq!(c.atoms[1].r_groups, [7]);
        }
        let row = "M  AAL   2  2   1   2   3   1";
        for bad in [
            "M  AAL   2  0",
            "M  AAL   0  1   1   1",
            "M  AAL   6  1   1   1",
            "M  AAL   1  1   2   1",
            "M  AAL   2  1   4   1",
            "M  AAL   2  1   2   1",
            "M  AAL   2  1   1   3",
            "M  AAL   2  2   1   1   3   1",
            "M  AAL   2  2   1   1   1   2",
            "M  AAL   2  1   1   1 extra",
            "M  AAL   2  3   1   1   3   2   4   1",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace(row, bad)).is_none(),
                "{bad}"
            );
        }
        assert!(
            crate::molecules::molfile(&source.replace(row, &format!("{row}\n{row}"))).is_none()
        );
        assert!(crate::molecules::molfile(&source.replace(row, "M  AAL   2  1   1   2")).is_some());
    }
    #[test]
    fn attachment_points_v2000_keep_all_sites_and_refuse_invalid_records() {
        use chemistry::AttachmentPoint::{Both, First, Second};
        let source = include_str!("../../tests/fixtures/molecules/attachment-points-v2000.mol");
        for input in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&input).unwrap();
            let c = m.chemistry.unwrap();
            assert_eq!(
                c.atoms
                    .iter()
                    .map(|a| a.attachment_point)
                    .collect::<Vec<_>>(),
                [Some(First), None, None, Some(Both), Some(Second)]
            );
            assert_eq!(
                c.atoms
                    .iter()
                    .map(Label::displayed_hydrogens)
                    .collect::<Vec<_>>(),
                [None, Some(2), Some(2), None, None]
            );
            assert_eq!(m.bonds.len(), 4);
            assert_eq!(m.atoms[1].position, [-1.5, 0., 1.]);
        }
        for row in [
            "M  APO  0",
            "M  APO  1   0   1",
            "M  APO  1   6   1",
            "M  APO  1   5  -1",
            "M  APO  1   5   4",
            "M  APO  1   5   2 extra",
            "M  APO  2   5   1   5   2",
            "M  APO  1   1   1",
            "M  APO  3   2   1   3   2   5   3",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("M  APO  1   5   2", row)).is_none(),
                "{row}"
            );
        }
        let zero =
            crate::molecules::molfile(&source.replace("M  APO  1   5   2", "M  APO  1   5   0"))
                .unwrap();
        assert!(zero.chemistry.unwrap().atoms[4].attachment_point.is_none());
        // A two-site link atom can have no explicit outside atom at either end.
        let linked = source.replace("M  END", "M  LIN  1   4   3   0   0\nM  END");
        assert!(crate::molecules::molfile(&linked)
            .unwrap()
            .chemistry
            .unwrap()
            .link_nodes[0]
            .outside
            .is_empty());
        assert!(crate::molecules::molfile(&linked.replace("   4   3\n", "   4   1\n")).is_none());
    }
    #[test]
    fn link_nodes_v2000_keep_separate_records_and_source_graph() {
        let source = include_str!("../../tests/fixtures/molecules/link-nodes-v2000.mol");
        let combined = source.replace(
            "M  LIN  1   2   4   1   3\nM  LIN  1   4   3   3   5",
            "M  LIN  2   2   4   1   3   4   3   3   5",
        );
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            combined,
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&source).unwrap();
            assert_eq!(m.atoms.len(), 5);
            assert_eq!(m.bonds, [(0, 1), (1, 2), (2, 3), (3, 4)]);
            let c = m.chemistry.unwrap();
            assert_eq!(
                c.link_nodes,
                [
                    LinkNode {
                        atom: 1,
                        min: 1,
                        max: 4,
                        outside: vec![0, 2]
                    },
                    LinkNode {
                        atom: 3,
                        min: 1,
                        max: 3,
                        outside: vec![2, 4]
                    }
                ]
            );
            assert_eq!(
                c.atoms
                    .iter()
                    .map(|a| a.displayed_hydrogens())
                    .collect::<Vec<_>>(),
                [Some(1), Some(2), Some(2), Some(1), Some(0)]
            );
        }
        for bad in [
            "M  LIN  0",
            "M  LIN  5",
            "M  LIN  1   2   1   1   3",
            "M  LIN  1   0   4   1   3",
            "M  LIN  1   2   4   1   1",
            "M  LIN  1   2   4   1   5",
            "M  LIN  1   2   4   0   0",
            "M  LIN  1   2   4   1   3 extra",
            "M  LIN  1   2   4   1   3\nM  LIN  1   2   4   1   3",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("M  LIN  1   2   4   1   3", bad))
                    .is_none(),
                "{bad}"
            );
        }
        let m = crate::molecules::molfile(
            &source.replace("M  LIN  1   2   4   1   3", "M  LIN  1   2   4   0   3"),
        )
        .unwrap();
        assert_eq!(m.chemistry.unwrap().link_nodes[0].outside, [2]);
    }
    #[test]
    fn bond_topology_v2000_retains_constraints_without_inventing_rings() {
        let source = include_str!("../../tests/fixtures/molecules/bond-topology-v2000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{FILE}"),
        ] {
            let m = crate::molecules::molfile(&source).unwrap();
            assert_eq!(m.bonds, [(0, 1), (2, 3), (4, 5), (6, 7), (8, 9)]);
            assert_eq!(m.orders, [5, 6, 7, 8, 1]);
            let c = m.chemistry.unwrap();
            assert_eq!(
                c.bond_topology,
                [
                    BondTopology::Ring,
                    BondTopology::Chain,
                    BondTopology::Ring,
                    BondTopology::Chain,
                    BondTopology::Ring
                ]
            );
            assert!(!c.undrawn_labels);
            assert!(c.notice_needed(Notice::ChemicalAnnotations, false));
            assert_eq!(c.atoms[8].displayed_hydrogens(), Some(3));
        }
        for value in ["  3", " -1", "  x"] {
            assert!(crate::molecules::molfile(
                &source.replace("  1  2  5  0  0  1", &format!("  1  2  5  0  0{value}"))
            )
            .is_none());
        }
    }
    #[test]
    fn query_bonds_v2000_preserve_types_endpoints_and_first_record() {
        let source = include_str!("../../tests/fixtures/molecules/query-bonds-v2000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{FILE}"),
        ] {
            let m = crate::molecules::molfile(&source).unwrap();
            assert_eq!(m.orders, [5, 6, 7, 8, 1]);
            assert_eq!(m.bonds, [(0, 1), (2, 3), (4, 5), (6, 7), (8, 9)]);
            let c = m.chemistry.unwrap();
            assert!(c.atoms[..8]
                .iter()
                .all(|a| a.displayed_hydrogens().is_none()));
            assert!(c.atoms[8..]
                .iter()
                .all(|a| a.displayed_hydrogens() == Some(3)));
            assert_eq!(c.bonds, [BondMark::None; 5]);
            assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
        }
        for bond in [
            "  1  2  5  1",
            "  1  2  6  4",
            "  1  2  7  6",
            "  1  2  8  3",
            "  1  2  0  0",
            "  1  2 10  0",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("  1  2  5  0", bond)).is_none(),
                "{bond}"
            );
        }
    }
    #[test]
    fn atom_list_v2000_reads_old_and_new_lists_with_als_precedence() {
        let source = include_str!("../../tests/fixtures/molecules/atom-list-v2000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{FILE}"),
        ] {
            let m = crate::molecules::molfile(&source).unwrap();
            let c = m.chemistry.unwrap();
            for (i, (elements, exclude)) in [
                (vec![6, 7], false),
                (vec![7, 8], true),
                (vec![17], false),
                (vec![9], true),
            ]
            .into_iter()
            .enumerate()
            {
                let a = &c.atoms[i + 1];
                assert_eq!(a.query, Some(AtomQuery::ElementList));
                assert_eq!(a.atom_list, Some(AtomList { elements, exclude }));
                assert_eq!(a.displayed_hydrogens(), None);
                assert_eq!(m.atoms[i + 1].element, "*");
            }
        }
        let old = source.replace("M  ALS   2  2 F C   N   \n", "");
        let c = crate::molecules::molfile(&old).unwrap().chemistry.unwrap();
        assert_eq!(
            c.atoms[1].atom_list,
            Some(AtomList {
                elements: vec![8, 9],
                exclude: true
            })
        );
    }
    #[test]
    fn atom_list_v2000_refuses_invalid_lists_and_record_borrowing() {
        let source = include_str!("../../tests/fixtures/molecules/atom-list-v2000.mol");
        for line in [
            "M  ALS   0  2 F C   N   ",
            "M  ALS   6  2 F C   N   ",
            "M  ALS   2  0 F ",
            "M  ALS   2  3 F C   N   ",
            "M  ALS   2  2 X C   N   ",
            "M  ALS   2  2 F C   A   ",
            "M  ALS   2  2 F C   N   extra",
            "M  ALS   2  2 F C   N   \nM  ALS   2  2 F N   O   ",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("M  ALS   2  2 F C   N   ", line))
                    .is_none(),
                "{line}"
            );
        }
        for line in [
            "  0 T    2   8   9",
            "  2 T    6   8   9",
            "  2 T    2   0   9",
            "  2 T    2 119   9",
            "  2 X    2   8   9",
            "  2 T    2   8",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("  2 T    2   8   9", line)).is_none(),
                "{line}"
            );
        }
        assert!(crate::molecules::molfile(&source.replace("M  ALS   4  1 F Cl  \n", "")).is_none());
        assert!(
            crate::molecules::molfile(&source.replace("M  ALS   4", "$$$$\nM  ALS   4")).is_none()
        );
    }
    #[test]
    fn rgroup_v2000_usage_keeps_numbers_unknown_hydrogens_and_charge_precedence() {
        let source = include_str!("../../tests/fixtures/molecules/rgroup-v2000.mol");
        let source = atom_field(source, 0, 36..39, "  3");
        for source in [source.clone(), source.replace('\n', "\r\n")] {
            let m = crate::molecules::molfile(&source).unwrap();
            let c = m.chemistry.unwrap();
            assert_eq!(c.atoms[0].charge, 1); // RGP must not reset atom-block charge.
            assert_eq!(c.atoms[1].r_groups, [7]);
            assert_eq!(c.atoms[2].r_groups, [12]);
            assert!(c.atoms[3].r_groups.is_empty());
            assert_eq!(c.atoms[4].r_groups, [7]);
            for a in &c.atoms[1..] {
                assert_eq!(a.query, Some(AtomQuery::RGroup));
                assert_eq!(a.isotope, None);
                assert_eq!(a.displayed_hydrogens(), None);
            }
        }
        for line in [
            "M  RGP  1   2   0",
            "M  RGP  1   2  33",
            "M  RGP  1   0   7",
            "M  RGP  1   1   7",
            "M  RGP  2   2   7",
            "M  RGP  2   2   7   2   8",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("M  RGP  2   2   7   3  12", line))
                    .is_none(),
                "{line}"
            );
        }
    }
    #[test]
    fn dative_v2000_type_nine_preserves_direction_and_refuses_stereo_marks() {
        let source = include_str!("../../tests/fixtures/molecules/dative-v2000.mol");
        let model = crate::molecules::parse("dative.mol", source).unwrap();
        assert_eq!(model.bonds, [(0, 1)]);
        assert_eq!(model.orders, [9]);
        assert_eq!(
            model.chemistry.as_ref().unwrap().atoms[0].displayed_hydrogens(),
            Some(3)
        );
        let reverse = crate::molecules::parse(
            "reverse.mol",
            &source.replace("  1  2  9  0", "  2  1  9  0"),
        )
        .unwrap();
        assert_eq!(reverse.bonds, [(1, 0)]);
        assert_eq!(
            reverse.chemistry.unwrap().atoms[0].displayed_hydrogens(),
            Some(2)
        );
        for bond in [
            "  1  2  9  1",
            "  1  2  9  6",
            "  1  2  8  1",
            "  1  2 10  0",
        ] {
            assert!(
                crate::molecules::parse("invalid.mol", &source.replace("  1  2  9  0", bond))
                    .is_none()
            );
        }
    }
    use crate::molecules::{parse, Notice};
    const FILE: &str = include_str!("../../tests/fixtures/molecules/labels-v2000.mol");
    fn atom_field(source: &str, atom: usize, range: std::ops::Range<usize>, value: &str) -> String {
        let mut lines: Vec<String> = source.lines().map(str::to_owned).collect();
        lines[4 + atom].replace_range(range, value);
        lines.join("\n") + "\n"
    }
    #[test]
    fn query_atoms_v2000_keep_symbols_fields_and_unknown_hydrogens() {
        for symbol in ["*", "A", "Q", "R"] {
            let source = atom_field(FILE, 0, 31..34, &format!("{symbol:3}"));
            let source = atom_field(&source, 0, 60..63, "  7");
            // Explicit ordinary valence must not invent H for a query atom.
            let source = atom_field(&source, 0, 48..51, "  4");
            for source in [source.clone(), source.replace('\n', "\r\n")] {
                let m = parse("query.sdf", &format!("{source}$$$$\n{FILE}")).unwrap();
                assert_eq!(m.records, 2);
                assert_eq!(m.atoms[0].element, "*");
                let c = m.chemistry.unwrap();
                let q = &c.atoms[0];
                assert_eq!(q.query.unwrap().symbol(), symbol);
                assert_eq!(q.isotope, Some(13.));
                assert_eq!(q.mapping, 7);
                assert_eq!(q.displayed_hydrogens(), None);
                assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
            }
        }
        for symbol in ["L", "LP", "R0", "Ala", "Xxx"] {
            assert!(parse(
                "query.mol",
                &atom_field(FILE, 0, 31..34, &format!("{symbol:3}"))
            )
            .is_none());
        }
    }
    #[test]
    fn ctfile_text_v2000_aliases_and_values_keep_literal_data_and_first_record() {
        let source = FILE.replace(
            "M  END",
            "A    1\nM  END\nA    2\n  氧 &amp; <sub>O</sub>  \nV    2 value &#59;  \nM  END",
        );
        for source in [
            source.clone(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{FILE}"),
        ] {
            let model = parse("labels.sdf", &source).unwrap();
            let chem = model.chemistry.as_ref().unwrap();
            assert_eq!(chem.atoms[0].ctfile_alias.as_deref(), Some("M  END"));
            assert_eq!(
                chem.atoms[1].ctfile_alias.as_deref(),
                Some("  氧 &amp; <sub>O</sub>  ")
            );
            assert_eq!(chem.atoms[1].value.as_deref(), Some("value &#59;  "));
            assert!(chem.atoms.iter().all(|a| a.alias.is_none()));
            assert_eq!(chem.atoms[0].isotope, Some(13.));
            assert_eq!(chem.atoms[1].charge, -1);
            assert_eq!(model.atoms[1].element, "O");
            assert!(chem.notice_needed(Notice::ChemicalAnnotations, true));
            assert!(!chem.undrawn_labels);
            assert_eq!(model.records, if source.contains("$$$$") { 2 } else { 1 });
        }
    }

    #[test]
    fn ctfile_text_v2000_repeated_records_replace_and_empty_values_clear_metadata() {
        let source = FILE.replace(
            "M  END",
            "A    1\nFirst\nA   1\nLast\nV    1 old\nV    1 new\nM  END",
        );
        let model = parse("repeated.mol", &source).unwrap();
        let c = model.chemistry.unwrap();
        assert_eq!(c.atoms[0].ctfile_alias.as_deref(), Some("Last"));
        assert_eq!(c.atoms[0].value.as_deref(), Some("new"));
        let source = source.replace("M  END", "A    1\n\nV    1 \nM  END");
        let c = parse("empty.mol", &source).unwrap().chemistry.unwrap();
        assert!(c.atoms[0].ctfile_alias.is_none() && c.atoms[0].value.is_none());
        assert!(!c.notice_needed(Notice::ChemicalAnnotations, true));
    }

    #[test]
    fn ctfile_text_v2000_bounds_invalid_ids_records_and_missing_payloads() {
        for properties in [
            "A    0\nbad\n",
            "A    7\nbad\n",
            "A   -1\nbad\n",
            "A    x\nbad\n",
            "A    1 extra\nbad\n",
            "A    1\n$$$$\n",
            "V    0 bad\n",
            "V    7 bad\n",
            "V    1Xbad\n",
            "A    1\nbad\u{7}text\n",
            "V    1 bad\ttext\n",
        ] {
            assert!(
                parse(
                    "bad.sdf",
                    &FILE.replace("M  END", &format!("{properties}M  END"))
                )
                .is_none(),
                "{properties}"
            );
        }
        for text in ["x".repeat(257), "值".repeat(86)] {
            for field in [format!("A    1\n{text}\n"), format!("V    1 {text}\n")] {
                assert!(parse("large.mol", &FILE.replace("M  END", &(field + "M  END"))).is_none());
            }
        }
        assert!(parse(
            "many.mol",
            &FILE.replace("M  END", &("A    1\nx\n".repeat(5000) + "M  END"))
        )
        .is_none());
        for end in [
            "A    1",
            "A    1\n",
            "A    1\nM  END",
            "A    1\nM  END\n$$$$\n",
        ] {
            assert!(
                parse("incomplete.sdf", &FILE.replace("M  END\n", end)).is_none(),
                "{end}"
            );
        }
        let incomplete = format!("{}$$$$\n{FILE}", FILE.replace("M  END\n", "A    1\n"));
        assert!(parse("incomplete.sdf", &incomplete).is_none());
    }
    #[test]
    fn v2000_keeps_charge_isotope_radical_mapping_and_directed_marks() {
        let m = parse("labels.mol", FILE).unwrap();
        let c = m.chemistry.as_ref().unwrap();
        assert_eq!(c.atoms[0].isotope, Some(13.));
        assert_eq!(c.atoms[1].charge, -1);
        assert_eq!(c.atoms[2].radical, 2);
        assert_eq!(c.atoms[2].mapping, 7);
        assert_eq!(
            c.bonds,
            [
                BondMark::Up,
                BondMark::Down,
                BondMark::Either,
                BondMark::Crossed
            ]
        );
        assert_eq!(m.bonds, [(0, 1), (0, 2), (0, 3), (4, 5)]);
        assert_eq!(
            m.notices,
            [Notice::ChemicalAnnotations, Notice::Stereochemistry]
        );
        assert!(!c.notice_needed(Notice::ChemicalAnnotations, true));
        assert!(!c.notice_needed(Notice::Stereochemistry, true));
        assert!(c.notice_needed(Notice::ChemicalAnnotations, false));
    }
    #[test]
    fn v2000_properties_override_all_old_atom_fields_not_just_listed_atoms() {
        let source = atom_field(FILE, 3, 34..39, " 1  3");
        let m = parse("labels.mol", &source).unwrap();
        let c = m.chemistry.unwrap();
        assert_eq!(c.atoms[3].isotope, None);
        assert_eq!(c.atoms[3].mass_difference, 0);
        assert_eq!(c.atoms[3].charge, 0);
        let source = source
            .replace("M  CHG  1   2  -1\n", "")
            .replace("M  ISO  1   1  13\n", "");
        let c = parse("labels.mol", &source).unwrap().chemistry.unwrap();
        assert_eq!(c.atoms[3].mass_difference, 1);
        assert_eq!(c.atoms[3].charge, 0); // RAD also clears the old charge.
        assert_eq!(
            c.notice_needed(Notice::ChemicalAnnotations, true),
            !cfg!(feature = "native-chemistry")
        );
        let source = source.replace("M  RAD  1   3   2\n", "");
        let c = parse("labels.mol", &source).unwrap().chemistry.unwrap();
        assert_eq!(c.atoms[3].charge, 1);
    }
    #[test]
    fn v2000_query_hydrogen_counts_are_not_explicit_hydrogens() {
        let source = atom_field(FILE, 0, 42..45, "  4");
        let c = parse("query.mol", &source).unwrap().chemistry.unwrap();
        assert_eq!(c.atoms[0].hydrogens, None);
        assert!(c.undrawn_labels);
    }
    #[test]
    fn v2000_bad_bonds_counts_properties_and_later_record_terminators_are_refused() {
        for source in [
            FILE.replace("M  END", ""),
            format!("{}$$$$\n{FILE}", FILE.replace("M  END", "")),
            FILE.replace("  1  2  1  1", "  1  9  1  1"),
            FILE.replace("  1  2  1  1", "  1  1  1  1"),
            FILE.replace("  1  2  1  1", "  1  2  5  1"),
            FILE.replace("  1  2  1  1", "  1  3  1  1"),
            FILE.replace("M  CHG  1", "M  CHG  2"),
            FILE.replace("M  CHG  1   2  -1", "M  CHG  1   2 -16"),
            FILE.replace("M  END", "M  STY  1   1 SUP\nM  END"),
            atom_field(FILE, 0, 31..34, "R0 "),
            atom_field(FILE, 0, 0..10, "       NaN"),
        ] {
            assert!(parse("bad.sdf", &source).is_none(), "{source}");
        }
        let source = format!("{FILE}$$$$\ninvalid later molecule");
        let m = parse("good.sdf", &source).unwrap();
        assert_eq!(m.records, 2);
        assert_eq!(m.atoms.len(), 6);
        assert!(parse("crlf.mol", &FILE.replace('\n', "\r\n")).is_some());
    }
}

//! Native chemistry lays out bounded SMILES/CTfile graphs. Only coordinates,
//! directed bond marks, radical labels and validated missing hydrogen counts
//! cross this boundary. Source atom order, bonds, explicit isotope/charge/H
//! labels and record identity remain authoritative.
//! No browser, JS, WASM, subprocess, network or file access is involved.
use super::{
    chemistry::{
        AtomStereo, BondDisplay, BondMark, BondQuery, BondTopology, Chemistry, Convention, DATIVE,
        HYDROGEN,
    },
    diagram, molfile,
    smiles::MAX_ATOMS,
    Geometry, Notice, Structure,
};
use cosmolkit::{
    BondOrder, BondQueryPredicate, BondStereo, ChiralTag, MolBlockWriteParams,
    MolCoordinateSelection, Molecule, QueryNode, SdfFormat, SdfReadParams, SdfRecord,
    SmilesParseParams,
};
use std::collections::HashMap;

/// Failure leaves the complete original model untouched. The caller discloses
/// that its fallback layout was not validated by the native chemistry engine.
pub(super) fn smiles(source: &str, model: &mut Structure) -> Option<()> {
    // The shared parser bounds the base token to 32 KiB and accepts only
    // validated, bounded coordinates/C: pairs here; groups stay in the shared model.
    if source.len() > 64 * 1024
        || model.atoms.is_empty()
        || model.atoms.len() > MAX_ATOMS
        || model.bonds.len() > 900
    {
        return None;
    }
    let molecule = Molecule::from_smiles_with_params(
        source,
        &SmilesParseParams {
            remove_hs: false,
            parse_name: false,
            allow_cxsmiles: true,
            ..Default::default()
        },
    )
    .ok()?;
    if molecule.num_atoms() != model.atoms.len()
        || molecule.num_bonds() != model.bonds.len()
        // MOL's radical multiplicity cannot faithfully carry three or more
        // radical electrons. Refuse this projection rather than losing dots.
        || molecule.atoms().iter().any(|a| a.radical_electrons() > 2)
    {
        return None;
    }
    let source_coordinates = molecule.conformers_3d().first();
    if let Some(coordinates) = source_coordinates {
        if coordinates.coordinates().len() != model.atoms.len()
            || coordinates
                .coordinates()
                .iter()
                .zip(&model.atoms)
                .any(|(p, atom)| p.map(|v| v as f32) != atom.position)
        {
            return None;
        }
    }
    let preserve = source_coordinates.is_some_and(|c| !c.is_3d()) && diagram::available(model);
    let laid_out = if preserve {
        molecule.clone()
    } else {
        molecule.with_2d_coordinates().ok()?
    };
    // The writer assigns directed tetrahedral wedges from the chosen layout.
    // Reading its bounded MOL output also checks the supported mark vocabulary.
    let output = laid_out
        .to_mol_with_params(&MolBlockWriteParams {
            format: SdfFormat::V3000,
            coordinate_selection: if preserve {
                MolCoordinateSelection::ThreeD {
                    id: source_coordinates?.id(),
                }
            } else {
                MolCoordinateSelection::TwoD { id: 0 }
            },
            ..Default::default()
        })
        .ok()?;
    if output.len() > 512 * 1024 {
        return None;
    }
    let generated = molfile(&output)?;
    let double_stereo = laid_out
        .bonds()
        .iter()
        .filter(|b| checked_double_stereo(b, &generated))
        .count();
    let inconsistent_double_stereo = laid_out.bonds().iter().any(|bond| {
        matches!(
            bond.stereo(),
            BondStereo::E | BondStereo::Z | BondStereo::Cis | BondStereo::Trans
        ) && !checked_double_stereo(bond, &generated)
    });
    let original = source_coordinates.map(|_| Geometry {
        atoms: model.atoms.clone(),
        bonds: model.bonds.clone(),
        orders: model.orders.clone(),
    });
    install(source, model, generated, double_stereo)?;
    if let Some(original) = original {
        if preserve {
            // MOL output rounds its numbers; source coordinate precision remains
            // authoritative after the writer's identity/geometry checks pass.
            model.atoms = original.atoms;
        } else {
            model.spatial = Some(original);
        }
    }
    let centres = checked_square_planar(&laid_out, model);
    let chemistry = model.chemistry.as_mut()?;
    chemistry.square_planar_centres = centres;
    chemistry.generated_layout = !preserve;
    chemistry.undrawn_stereo =
        inconsistent_double_stereo || smiles_stereo_missing(source, chemistry, double_stereo);
    Some(())
}

/// Source CX coordinates take display precedence. Clear a directional-SMILES
/// omission notice only when the two explicit stereo references agree with
/// the supplied/generated ligand arrangement, never on a collinear drawing.
fn checked_double_stereo(bond: &cosmolkit::Bond, model: &Structure) -> bool {
    let opposite = match bond.stereo() {
        BondStereo::E | BondStereo::Trans => true,
        BondStereo::Z | BondStereo::Cis => false,
        _ => return false,
    };
    let Some([first, second]) = bond.stereo_atoms() else {
        return false;
    };
    let Some(a) = model.atoms.get(bond.begin().index()).map(|a| a.position) else {
        return false;
    };
    let Some(b) = model.atoms.get(bond.end().index()).map(|a| a.position) else {
        return false;
    };
    let side = |index: usize, origin: [f32; 3]| -> Option<f64> {
        let p = model.atoms.get(index)?.position;
        let axis = [f64::from(b[0] - a[0]), f64::from(b[1] - a[1])];
        let reference = [f64::from(p[0] - origin[0]), f64::from(p[1] - origin[1])];
        let scale = axis[0].hypot(axis[1]) * reference[0].hypot(reference[1]);
        (scale > 0.).then_some((axis[0] * reference[1] - axis[1] * reference[0]) / scale)
    };
    let Some((left, right)) = side(first.index(), a).zip(side(second.index(), b)) else {
        return false;
    };
    left.abs() > 0.001 && right.abs() > 0.001 && (left.signum() != right.signum()) == opposite
}

/// Square-planar configurations are fully expressible in 2D, without wedges.
/// Check all ligand pairs against the perceived source permutation before
/// claiming that a source centre was depicted. Incomplete/implicit ligands
/// and distorted layouts keep their omission notice.
fn checked_square_planar(molecule: &Molecule, model: &Structure) -> Vec<usize> {
    let Some(chemistry) = &model.chemistry else {
        return Vec::new();
    };
    let topology = molecule.topology();
    if model.atoms.len() != molecule.num_atoms() || chemistry.atoms.len() != model.atoms.len() {
        return Vec::new();
    }
    molecule
        .atoms()
        .iter()
        .enumerate()
        .filter_map(|(centre, atom)| {
            if atom.chiral_tag() != ChiralTag::SquarePlanar
                || !matches!(atom.chiral_permutation(), Some(1..=3))
                || (chemistry.convention == Convention::Smiles
                    && !matches!(
                        chemistry.atoms[centre].stereo,
                        Some(AtomStereo::SquarePlanar(_))
                    ))
                || atom.total_hydrogens().ok() != Some(0)
            {
                return None;
            }
            let neighbours = topology.adjacency.neighbors_of(centre);
            if neighbours.len() != 4
                || neighbours.iter().any(|n| {
                    let bond = &topology.bonds[n.bond.index()];
                    bond.order() != BondOrder::Single
                        && !(bond.order() == BondOrder::Dative && bond.end().index() == centre)
                })
            {
                return None;
            }
            let p = model.atoms[centre].position;
            let vector = |index: usize| -> Option<[f64; 2]> {
                let q = model.atoms.get(index)?.position;
                let v = [f64::from(q[0] - p[0]), f64::from(q[1] - p[1])];
                let length = v[0].hypot(v[1]);
                (length.is_finite() && length > 0.0001).then_some([v[0] / length, v[1] / length])
            };
            for (i, first) in neighbours.iter().enumerate() {
                let across = cosmolkit_core::non_tetrahedral_across_ligand(
                    topology,
                    centre,
                    first.atom_index,
                )?;
                if across == first.atom_index || !neighbours.iter().any(|n| n.atom_index == across)
                {
                    return None;
                }
                let a = vector(first.atom_index)?;
                for second in neighbours.iter().skip(i + 1) {
                    let b = vector(second.atom_index)?;
                    let expected = if second.atom_index == across { -1. } else { 0. };
                    if (a[0] * b[0] + a[1] * b[1] - expected).abs() > 0.035 {
                        return None;
                    }
                }
            }
            Some(centre)
        })
        .collect()
}

fn smiles_stereo_missing(source: &str, chemistry: &Chemistry, double_stereo: usize) -> bool {
    let mut tetrahedral = 0;
    for (index, atom) in chemistry.atoms.iter().enumerate() {
        match atom.stereo {
            None => {}
            Some(AtomStereo::Tetrahedral(_)) => tetrahedral += 1,
            Some(AtomStereo::SquarePlanar(_))
                if chemistry.square_planar_centres.contains(&index) => {}
            Some(_) => return true,
        }
    }
    let wedges = chemistry
        .bonds
        .iter()
        .filter(|m| matches!(m, BondMark::Up | BondMark::Down))
        .count();
    let directions = source.bytes().filter(|b| matches!(b, b'/' | b'\\')).count();
    tetrahedral > wedges || directions > 2 * double_stereo
}

/// Isolate the complete first CTAB, excluding potentially large SD properties
/// and following molecules. A title or V2000 alias equal to M END is text.
fn first_ctab(source: &str) -> Option<&str> {
    let mut end = 0;
    let mut alias_payload = false;
    for (row, line) in source.split_inclusive('\n').enumerate() {
        end += line.len();
        if end > 512 * 1024 {
            return None;
        }
        if alias_payload {
            alias_payload = false;
            continue;
        }
        if row >= 4 && line.starts_with("A  ") {
            alias_payload = true;
            continue;
        }
        if row >= 4 && line.trim_end() == "M  END" {
            return Some(&source[..end]);
        }
        if row >= 4 && line.trim() == "$$$$" {
            return None;
        }
    }
    None
}

/// Enrich isotope and missing aromatic hydrogen labels. Only when source
/// coordinates cannot form a diagram, create a separate 2D view; keep the
/// original geometry available throughout.
pub(super) fn ctfile(source: &str, model: &mut Structure) {
    let Some(chemistry) = &model.chemistry else {
        return;
    };
    let layout = !diagram::available(model);
    let isotopes = chemistry.atoms.iter().any(|a| a.mass_difference != 0);
    let hydrogens = chemistry.unresolved_hydrogens() > 0
        && model.orders.contains(&4)
        && chemistry.attachments.is_empty()
        && !chemistry.has_bond_topology()
        && !model
            .orders
            .iter()
            .any(|o| BondQuery::from_order(*o).is_some())
        && !chemistry.undrawn_labels
        && !chemistry
            .atoms
            .iter()
            .any(|a| a.hydrogen_query || a.query.is_some());
    if isotopes {
        // Independent of valence, query interpretation and layout limits.
        resolve_isotopes(model);
    }
    if !layout && !hydrogens {
        return;
    }
    let result = (|| {
        if model.atoms.len() > diagram::MAX_ATOMS || model.bonds.len() > 6000 {
            return None;
        }
        let source = first_ctab(source)?;
        let params = SdfReadParams {
            remove_hs: false,
            sanitize: true,
            process_property_lists: false,
            ..Default::default()
        };
        if model.bonds.is_empty() {
            // Unconnected atoms need only display spacing, not ring/stereo
            // perception or canonical ranking. Keep this linear for ion lists.
            let original = Geometry {
                atoms: model.atoms.clone(),
                bonds: Vec::new(),
                orders: Vec::new(),
            };
            let columns = (model.atoms.len() as f32).sqrt().ceil() as usize;
            for (i, atom) in model.atoms.iter_mut().enumerate() {
                atom.position = [(i % columns) as f32 * 2., -((i / columns) as f32) * 2., 0.];
            }
            model.spatial = Some(original);
            model.chemistry.as_mut()?.generated_layout = true;
            return Some(());
        }
        let graph_source = if model.chemistry.as_ref()?.stereo_groups.is_empty() {
            std::borrow::Cow::Borrowed(source)
        } else {
            std::borrow::Cow::Owned(super::v3000::without_collections(source)?)
        };
        let graph_source = if model.chemistry.as_ref()?.link_nodes.is_empty()
            && model.chemistry.as_ref()?.attachment_orders.is_empty()
        {
            graph_source
        } else {
            std::borrow::Cow::Owned(super::v3000::without_layout_annotations(
                &graph_source,
                true,
            )?)
        };
        let graph_source = if model.chemistry.as_ref()?.attachments.is_empty() {
            graph_source
        } else {
            std::borrow::Cow::Owned(super::v3000::layout_attachments(
                &graph_source,
                model.chemistry.as_ref()?,
            )?)
        };
        let molecule = match Molecule::from_mol_with_params(&graph_source, &params) {
            Ok(molecule) => molecule,
            Err(cosmolkit::SdfError::QueryRecord)
                if model
                    .chemistry
                    .as_ref()?
                    .atoms
                    .iter()
                    .any(|a| a.query.is_some())
                    || model
                        .orders
                        .iter()
                        .any(|o| BondQuery::from_order(*o).is_some())
                    || model.chemistry.as_ref()?.has_bond_topology() =>
            {
                return query_layout(&graph_source, model, &params);
            }
            Err(_) => return None,
        };
        if molecule.num_atoms() != model.atoms.len()
            || molecule.num_bonds() != model.bonds.len()
            || molecule.atoms().iter().any(|a| a.radical_electrons() > 2)
        {
            return None;
        }
        if hydrogens {
            // Independent of layout: a supplied 2D diagram needs the same
            // chemistry as a generated one. Failure retains the omission note.
            let _ = resolve_hydrogens(&molecule, model);
        }
        if !layout {
            return Some(());
        }
        let atoms = molecule.atoms();
        let centres = atoms
            .iter()
            .filter(|a| {
                matches!(
                    a.chiral_tag(),
                    ChiralTag::TetrahedralCw | ChiralTag::TetrahedralCcw
                )
            })
            .count();
        let laid_out = molecule.with_2d_coordinates().ok()?;
        let output = laid_out
            .to_mol_with_params(&MolBlockWriteParams {
                format: if model.atoms.len() > 999
                    || model.bonds.len() > 999
                    || model.orders.contains(&HYDROGEN)
                    || !model.chemistry.as_ref()?.attachments.is_empty()
                    || model
                        .chemistry
                        .as_ref()?
                        .atoms
                        .iter()
                        .any(|a| a.attachment_point.is_some())
                {
                    SdfFormat::V3000
                } else {
                    SdfFormat::V2000
                },
                coordinate_selection: MolCoordinateSelection::TwoD { id: 0 },
                ..Default::default()
            })
            .ok()?;
        if output.len() > 512 * 1024 {
            return None;
        }
        let generated = molfile(&output)?;
        let generated_stereo_notice = generated.chemistry.as_ref()?.undrawn_stereo;
        let original = Geometry {
            atoms: model.atoms.clone(),
            bonds: model.bonds.clone(),
            orders: model.orders.clone(),
        };
        let mut projected = model.clone();
        let old_stereo_notice = projected.chemistry.as_ref()?.undrawn_stereo;
        install_ctfile(&mut projected, generated)?;
        if !diagram::available(&projected) {
            return None;
        }
        let square_planar = checked_square_planar(&molecule, &projected);
        let non_tetrahedral = atoms.iter().enumerate().any(|(i, a)| {
            !matches!(
                a.chiral_tag(),
                ChiralTag::Unspecified | ChiralTag::TetrahedralCw | ChiralTag::TetrahedralCcw
            ) && !square_planar.contains(&i)
        });
        let c = projected.chemistry.as_mut()?;
        c.square_planar_centres = square_planar;
        let wedges = c
            .bonds
            .iter()
            .filter(|m| matches!(m, BondMark::Up | BondMark::Down))
            .count();
        c.undrawn_stereo =
            old_stereo_notice || generated_stereo_notice || non_tetrahedral || centres > wedges;
        if (c.undrawn_stereo
            || !c.square_planar_centres.is_empty()
            || c.bonds.iter().any(|m| *m != BondMark::None))
            && !projected.notices.contains(&Notice::Stereochemistry)
        {
            projected.notices.push(Notice::Stereochemistry);
        }
        projected.spatial = Some(original);
        *model = projected;
        Some(())
    })();
    if layout && result.is_none() && !model.notices.contains(&Notice::DiagramUnavailable) {
        model.notices.push(Notice::DiagramUnavailable);
    }
}

/// The pinned writer loses an alternative-order predicate when it is combined
/// with IsInRing. Check that constraint against the source, then omit only that
/// predicate from the detached layout copy. Source topology is never replaced.
fn without_bond_topology(
    node: &QueryNode<BondQueryPredicate>,
    topology: BondTopology,
    order: u8,
) -> Option<QueryNode<BondQueryPredicate>> {
    if topology == BondTopology::Any {
        return Some(node.clone());
    }
    let ring = |node: &QueryNode<BondQueryPredicate>| match node {
        QueryNode::Predicate(BondQueryPredicate::IsInRing(value)) => Some(*value),
        QueryNode::Not(child) => match child.as_ref() {
            QueryNode::Predicate(BondQueryPredicate::IsInRing(value)) => Some(!*value),
            _ => None,
        },
        _ => None,
    };
    let expected = topology == BondTopology::Ring;
    if ring(node) == Some(expected) && order == 8 {
        return Some(QueryNode::Predicate(BondQueryPredicate::Any));
    }
    if let QueryNode::And(children) = node {
        if children.len() == 2 {
            for i in 0..2 {
                if ring(&children[i]) == Some(expected) && ring(&children[1 - i]).is_none() {
                    return Some(children[1 - i].clone());
                }
            }
        }
    }
    None
}

/// Query records have a separate native graph type: never lower them to a
/// concrete molecule. Its writer generates 2D coordinates while retaining the
/// predicates; the shared projection then checks each source query identity.
fn query_layout(source: &str, model: &mut Structure, params: &SdfReadParams) -> Option<()> {
    let record = SdfRecord::from_sdf_with_params(source, params).ok()?;
    let query = record.query_graph().ok()?;
    let chemistry = model.chemistry.as_ref()?;
    if !chemistry.valid_bond_topology(model.bonds.len()) || model.orders.len() != model.bonds.len()
    {
        return None;
    }
    let edge = |a: usize, b: usize| (a.min(b), a.max(b));
    let mut constraints: HashMap<_, _> = model
        .bonds
        .iter()
        .enumerate()
        .map(|(i, &(a, b))| (edge(a, b), (chemistry.topology(i), model.orders[i])))
        .collect();
    let mut bonds = query.bonds().to_vec();
    for bond in &mut bonds {
        let (a, b) = bond.endpoints();
        let (topology, order) = constraints.remove(&edge(a, b))?;
        bond.set_predicate(without_bond_topology(bond.predicate(), topology, order)?);
    }
    if !constraints.is_empty() {
        return None;
    }
    // The writer generates coordinates only when none are present. Use a
    // detached copy of its query rows; the source 3D geometry stays in Wisp.
    // S-groups/templates are already refused by the shared reader.
    let query = cosmolkit::QueryGraph::from_parts(
        query.atoms().to_vec(),
        bonds,
        query
            .props()
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
        Vec::new(),
        Vec::new(),
        query.stereo_groups().to_vec(),
    )
    .ok()?;
    let record = SdfRecord::from_query_graph(query, record.properties().clone()).ok()?;
    let output = record
        .to_mol_with_params(&MolBlockWriteParams {
            format: SdfFormat::V3000,
            force_2d: true,
            ..Default::default()
        })
        .ok()?;
    if output.len() > 512 * 1024 {
        return None;
    }
    let generated = molfile(&output)?;
    if generated.chemistry.as_ref()?.has_bond_topology() {
        return None;
    }
    let original = Geometry {
        atoms: model.atoms.clone(),
        bonds: model.bonds.clone(),
        orders: model.orders.clone(),
    };
    let old = model.chemistry.as_ref()?;
    // Query geometry cannot establish an elemental stereocentre. Keep a
    // warning for 3D input rather than claiming full stereochemical validation.
    let spatial = model.atoms.first().is_some_and(|a| {
        model
            .atoms
            .iter()
            .any(|b| (b.position[2] - a.position[2]).abs() >= 0.001)
    });
    let missing_stereo =
        old.undrawn_stereo || generated.chemistry.as_ref()?.undrawn_stereo || spatial;
    let mut projected = model.clone();
    let topology = std::mem::take(&mut projected.chemistry.as_mut()?.bond_topology);
    install_ctfile(&mut projected, generated)?;
    projected.chemistry.as_mut()?.bond_topology = topology;
    if !diagram::available(&projected) {
        return None;
    }
    projected.chemistry.as_mut()?.undrawn_stereo = missing_stereo;
    if missing_stereo && !projected.notices.contains(&Notice::Stereochemistry) {
        projected.notices.push(Notice::Stereochemistry);
    }
    projected.spatial = Some(original);
    *model = projected;
    Some(())
}

/// Resolve only missing aromatic CTfile counts. Sanitization may normalize a
/// molecule, so validate identity/connectivity before accepting any count.
/// Atom-stored H plus implicit H excludes separate hydrogen vertices.
fn resolve_hydrogens(molecule: &Molecule, model: &mut Structure) -> Option<()> {
    let chemistry = model.chemistry.as_ref()?;
    let atoms = molecule.atoms();
    if atoms.len() != model.atoms.len()
        || chemistry.atoms.len() != model.atoms.len()
        || molecule.num_bonds() != model.bonds.len()
        || model.orders.len() != model.bonds.len()
        || chemistry.undrawn_labels
        || chemistry.has_bond_topology()
        || !chemistry.attachments.is_empty()
        || chemistry
            .atoms
            .iter()
            .any(|a| a.hydrogen_query || a.query.is_some())
    {
        return None;
    }
    for (i, atom) in atoms.iter().enumerate() {
        let label = &chemistry.atoms[i];
        let radicals = match label.radical {
            0 => 0,
            2 => 1,
            1 | 3 => 2,
            _ => return None,
        };
        if atom.id().index() != i
            || model.atoms[i].element == "*"
            || atom.element().symbol() != model.atoms[i].element
            || atom.formal_charge() != label.charge
            || f32::from(atom.isotope().unwrap_or(0)) != label.isotope.unwrap_or(0.)
            || atom.atom_map().unwrap_or(0) != label.mapping
            || atom.radical_electrons() != radicals
        {
            return None;
        }
    }
    let edge = |a: usize, b: usize| (a.min(b), a.max(b));
    let mut source = HashMap::new();
    let mut aromatic = vec![false; atoms.len()];
    for (&(a, b), &order) in model.bonds.iter().zip(&model.orders) {
        if a >= atoms.len()
            || b >= atoms.len()
            || a == b
            || source.insert(edge(a, b), (a, b, order)).is_some()
        {
            return None;
        }
        if order == 4 {
            aromatic[a] = true;
            aromatic[b] = true;
        }
    }
    for bond in molecule.bonds() {
        let (a, b, order) = source.remove(&edge(bond.begin().index(), bond.end().index()))?;
        if order == DATIVE && (a, b) != (bond.begin().index(), bond.end().index()) {
            return None;
        }
        let native = match bond.order() {
            BondOrder::Single => 1,
            BondOrder::Double => 2,
            BondOrder::Triple => 3,
            BondOrder::Aromatic => 4,
            BondOrder::Dative => DATIVE,
            BondOrder::Hydrogen => HYDROGEN,
            _ => return None,
        };
        // Sanitization can aromatize a Kekule ring or expose a Kekule form of
        // aromatic bonds; no other bond-order conversion is accepted.
        if order != native
            && !(matches!((order, native), (1 | 2, 4) | (4, 1 | 2)) && bond.is_aromatic())
        {
            return None;
        }
    }
    if !source.is_empty() {
        return None;
    }
    let mut counts = Vec::new();
    for (i, atom) in atoms.iter().enumerate() {
        if aromatic[i]
            && chemistry.atoms[i].displayed_hydrogens().is_none()
            && chemistry.atoms[i].attachment_point.is_none()
        {
            counts.push((i, u8::try_from(atom.total_hydrogens().ok()?).ok()?));
        }
    }
    let chemistry = model.chemistry.as_mut()?;
    for (i, count) in counts {
        chemistry.atoms[i].inferred_hydrogens = Some(count);
    }
    Some(())
}

fn resolve_isotopes(model: &mut Structure) {
    let Some(chemistry) = &mut model.chemistry else {
        return;
    };
    for (atom, label) in model.atoms.iter().zip(&mut chemistry.atoms) {
        if label.mass_difference == 0 {
            continue;
        }
        let Some(element) = cosmolkit::Element::from_symbol(&atom.element) else {
            continue;
        };
        let base = cosmolkit_core::most_common_isotope(element) as i32;
        let mass = base + i32::from(label.mass_difference);
        if base > 0 && (1..=999).contains(&mass) {
            label.isotope = Some(mass as f32);
        }
    }
}

/// Retain source annotations the engine drops only after its base graph passes
/// atomic projection checks; unexpected generated annotations are refused.
fn install_ctfile(model: &mut Structure, generated: Structure) -> Option<()> {
    let chemistry = model.chemistry.as_ref()?;
    if chemistry.link_nodes.is_empty() && chemistry.attachment_orders.is_empty() {
        return install("", model, generated, 0);
    }
    if !chemistry.valid_link_nodes(model.atoms.len(), &model.bonds)
        || !chemistry.valid_attachment_orders(model.atoms.len(), &model.bonds)
    {
        return None;
    }
    let mut projected = model.clone();
    let nodes = std::mem::take(&mut projected.chemistry.as_mut()?.link_nodes);
    let orders = std::mem::take(&mut projected.chemistry.as_mut()?.attachment_orders);
    install("", &mut projected, generated, 0)?;
    projected.chemistry.as_mut()?.link_nodes = nodes;
    projected.chemistry.as_mut()?.attachment_orders = orders;
    *model = projected;
    Some(())
}

fn install(
    source: &str,
    model: &mut Structure,
    generated: Structure,
    double_stereo: usize,
) -> Option<()> {
    let original = model.chemistry.as_ref()?;
    let new = generated.chemistry.as_ref()?;
    if generated.atoms.len() != model.atoms.len()
        || generated.bonds.len() != model.bonds.len()
        || original.atoms.len() != model.atoms.len()
        || new.atoms.len() != model.atoms.len()
        || new.bonds.len() != generated.bonds.len()
        || generated.orders.len() != generated.bonds.len()
        || model.orders.len() != model.bonds.len()
        || !original.valid_attachment_points(model.atoms.len())
        || !new.valid_attachment_points(generated.atoms.len())
        || !original.valid_attachment_orders(model.atoms.len(), &model.bonds)
        || !new.valid_attachment_orders(generated.atoms.len(), &generated.bonds)
        || original.attachment_orders.len() != new.attachment_orders.len()
        || !original
            .attachment_orders
            .iter()
            .zip(&new.attachment_orders)
            .all(|(a, b)| a.equivalent(b))
        || !original.valid_bond_topology(model.bonds.len())
        || !new.valid_bond_topology(generated.bonds.len())
        || !original.valid_bond_display(&model.orders)
        || !new.valid_bond_display(&generated.orders)
        || !original.valid_attachments(model.atoms.len(), model.bonds.len())
        || !new.valid_attachments(generated.atoms.len(), generated.bonds.len())
        || !original.valid_link_nodes(model.atoms.len(), &model.bonds)
        || !new.valid_link_nodes(generated.atoms.len(), &generated.bonds)
        || original.link_nodes.len() != new.link_nodes.len()
        || !original
            .link_nodes
            .iter()
            .zip(&new.link_nodes)
            .all(|(a, b)| a.equivalent(b))
    {
        return None;
    }
    for (i, (old, atom)) in model.atoms.iter().zip(&generated.atoms).enumerate() {
        if !original.atoms[i].valid_atom_list() || !new.atoms[i].valid_atom_list() {
            return None;
        }
        let query_matches = if let Some(list) = original.atoms[i].element_query() {
            new.atoms[i]
                .element_query()
                .is_some_and(|other| list.equivalent(&other))
        } else {
            match (original.atoms[i].query, new.atoms[i].query) {
                // Native MOL writers spell a SMILES dummy or CTfile * as R.
                // Preserve the source symbol and permit only that equivalence.
                (None, Some(query)) if old.element == "*" => query.unrestricted(),
                (Some(a), Some(b)) => a == b || (a.unrestricted() && b.unrestricted()),
                (a, b) => a == b,
            }
        };
        // The native reader encodes bare R7-style labels as dummy isotope 7.
        // That transport detail is not a physical isotope. Permit it only for
        // a matching source R-group without an explicit source mass.
        let isotope_matches = original.atoms[i].isotope.unwrap_or(0.)
            == new.atoms[i].isotope.unwrap_or(0.)
            || (original.atoms[i].query == Some(super::chemistry::AtomQuery::RGroup)
                && original.atoms[i].isotope.is_none()
                && new.atoms[i].isotope.is_some()
                && new.atoms[i].isotope == original.atoms[i].r_groups.last().map(|n| *n as f32));
        if old.element != atom.element
            || !query_matches
            // The native query writer retains only the last R-group usage
            // label. Accept that projection for coordinates, while retaining
            // the full source list for drawing and source inspection.
            || (original.atoms[i].r_groups != new.atoms[i].r_groups
                && !(new.atoms[i].r_groups.len() == 1
                    && original.atoms[i].r_groups.last() == new.atoms[i].r_groups.last()))
            || !atom
                .position
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 1_000_000.)
            || atom.position[2].abs() > 0.001
            || original.atoms[i].charge != new.atoms[i].charge
            || !isotope_matches
            || original.atoms[i].mapping != new.atoms[i].mapping
            || original.atoms[i].attachment_point != new.atoms[i].attachment_point
        {
            return None;
        }
    }
    let edge = |a: usize, b: usize| (a.min(b), a.max(b));
    let mut edges = HashMap::new();
    for (i, &(a, b)) in generated.bonds.iter().enumerate() {
        if a == b
            || a >= model.atoms.len()
            || b >= model.atoms.len()
            || edges
                .insert(
                    edge(a, b),
                    (
                        a,
                        b,
                        new.bonds[i],
                        generated.orders[i],
                        new.topology(i),
                        new.display(i),
                        new.attachment(i),
                    ),
                )
                .is_some()
        {
            return None;
        }
        let (p, q) = (generated.atoms[a].position, generated.atoms[b].position);
        if (p[0] - q[0]).hypot(p[1] - q[1]) <= 0.0001 {
            return None;
        }
    }
    let mut marks = Vec::with_capacity(model.bonds.len());
    let mut directed = Vec::with_capacity(model.bonds.len());
    for (i, &(a, b)) in model.bonds.iter().enumerate() {
        let (from, to, mark, order, topology, display, attachment) = edges.remove(&edge(a, b))?;
        let attachments_match = match (original.attachment(i), attachment) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_members(b),
            _ => false,
        };
        // Preserve the original bond order (including aromaticity). A wedge
        // always starts at its source centre; reversing it would invert meaning.
        if (mark != BondMark::None && model.orders[i] != 1)
            // The native writer omits DISP. Keep a validated source option;
            // a conflicting emitted option is never accepted.
            || (display != BondDisplay::Default && display != original.display(i))
            || topology != original.topology(i)
            || !attachments_match
            || (model.orders[i] == DATIVE && (from, to) != (a, b))
            || (order != model.orders[i] && !(model.orders[i] == 4 && matches!(order, 1 | 2 | 4)))
        {
            return None;
        }
        marks.push(mark);
        directed.push((from, to));
    }
    if !edges.is_empty() {
        return None;
    }
    for (atom, generated) in model.atoms.iter_mut().zip(generated.atoms) {
        atom.position = generated.position;
    }
    model.bonds = directed;
    let original = model.chemistry.as_mut()?;
    original.bonds = marks;
    original.square_planar_centres.clear();
    original.undrawn_group_stereo = original.group_centres_missing(&model.bonds);
    original.undrawn_stereo = smiles_stereo_missing(source, original, double_stereo);
    original.generated_layout = true;
    for (label, generated) in original.atoms.iter_mut().zip(&new.atoms) {
        label.radical = generated.radical;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::molecules::{parse, Notice};
    const THREE_D: &str = include_str!("../../tests/fixtures/molecules/tetrahedral-3d.mol");
    #[test]
    fn attachment_orders_native_projection_is_atomic_and_compares_neighbour_site_pairs() {
        let mut m = molfile(include_str!(
            "../../tests/fixtures/molecules/attachment-orders-v3000.mol"
        ))
        .unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        for change in 0..3 {
            let mut generated = m.clone();
            let groups = &mut generated.chemistry.as_mut().unwrap().attachment_orders;
            match change {
                0 => groups.clear(),
                1 => groups[0].sites[0].1 = 3,
                _ => {
                    groups[0].sites[0].1 = 1;
                    groups[0].sites[1].1 = 2;
                }
            }
            let mut original = m.clone();
            assert!(install("", &mut original, generated, 0).is_none());
            assert_eq!(original, m);
        }
        let mut reordered = m.clone();
        reordered.chemistry.as_mut().unwrap().attachment_orders[0]
            .sites
            .reverse();
        assert!(install("", &mut m.clone(), reordered, 0).is_some());
        let mut generated = m.clone();
        generated
            .chemistry
            .as_mut()
            .unwrap()
            .attachment_orders
            .clear();
        let mut original = m.clone();
        assert!(install_ctfile(&mut original, generated.clone()).is_some());
        assert_eq!(
            original.chemistry.unwrap().attachment_orders,
            m.chemistry.as_ref().unwrap().attachment_orders
        );
        generated.orders[0] = 2;
        let mut original = m.clone();
        assert!(install_ctfile(&mut original, generated).is_none());
        assert_eq!(original, m);
        assert!(install_ctfile(&mut original, m).is_none());
    }
    #[test]
    fn attachment_orders_native_layout_preserves_all_sites_queries_and_original_space() {
        let v3 = include_str!("../../tests/fixtures/molecules/attachment-orders-v3000.mol");
        for source in [
            include_str!("../../tests/fixtures/molecules/attachment-orders-v2000.mol").to_owned(),
            v3.to_owned(),
            v3.replace("30 C ", "30 \"NOT [N,O]\" "),
            v3.replace("22 1 20 30", "22 5 20 30 TOPO=1"),
            v3.replace(
                "M  V30 END CTAB",
                "M  V30 LINKNODE 1 4 2 20 10 20 30\nM  V30 END CTAB",
            ),
            v3.replace("(4 10 2 30 1)", "(2 10 4294967295)"),
        ] {
            let raw = molfile(&source).unwrap();
            let m = parse("orders.mol", &source).unwrap();
            let c = m.chemistry.as_ref().unwrap();
            assert!(
                c.generated_layout && diagram::available(&m),
                "{:?}",
                m.notices
            );
            assert_eq!(
                c.attachment_orders,
                raw.chemistry.as_ref().unwrap().attachment_orders
            );
            assert_eq!(c.link_nodes, raw.chemistry.as_ref().unwrap().link_nodes);
            assert_eq!(m.spatial.as_ref().unwrap().atoms, raw.atoms);
            assert_eq!(m.orders, raw.orders);
        }
    }

    #[test]
    fn attachment_points_native_aromatic_refinement_does_not_invent_site_hydrogens() {
        let source = include_str!("../../tests/fixtures/molecules/aromatic-pyridinium-v3000.mol")
            .replace("CHG=1 VAL=4 MASS=15", "CHG=1 VAL=4 MASS=15 ATTCHPT=1");
        let m = parse("aromatic-site.mol", &source).unwrap();
        let c = m.chemistry.as_ref().unwrap();
        assert!(c.atoms[0].displayed_hydrogens().is_none());
        assert!(c.atoms[1..]
            .iter()
            .all(|a| a.displayed_hydrogens() == Some(1)));
        assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
        assert!(!c.generated_layout);
        assert_eq!(m.atoms, molfile(&source).unwrap().atoms);
    }

    #[test]
    fn attachment_points_native_layout_retains_sites_queries_and_source_coordinates() {
        let v3 = include_str!("../../tests/fixtures/molecules/attachment-points-v3000.mol");
        let v2 = include_str!("../../tests/fixtures/molecules/attachment-points-v2000.mol");
        for source in [
            v2.to_owned(),
            v3.to_owned(),
            v3.replace("10 O ", "10 [N,O] "),
            v3.replace("22 1 20 30", "22 5 20 30 TOPO=1"),
            v2.replace("M  END", "M  LIN  1   4   3   0   0\nM  END"),
        ] {
            let raw = molfile(&source).unwrap();
            let m = parse("sites.mol", &source).unwrap();
            let c = m.chemistry.as_ref().unwrap();
            assert!(
                c.generated_layout && diagram::available(&m),
                "{:?}",
                m.notices
            );
            assert_eq!(
                c.atoms
                    .iter()
                    .map(|a| a.attachment_point)
                    .collect::<Vec<_>>(),
                raw.chemistry
                    .as_ref()
                    .unwrap()
                    .atoms
                    .iter()
                    .map(|a| a.attachment_point)
                    .collect::<Vec<_>>()
            );
            assert_eq!(c.link_nodes, raw.chemistry.as_ref().unwrap().link_nodes);
            assert_eq!(m.spatial.as_ref().unwrap().atoms, raw.atoms);
            assert_eq!(m.spatial.as_ref().unwrap().bonds, raw.bonds);
            for a in c.atoms.iter().filter(|a| a.attachment_point.is_some()) {
                assert!(a.displayed_hydrogens().is_none());
            }
        }
    }

    #[test]
    fn attachment_points_native_projection_rejects_changed_or_invented_sites_atomically() {
        use super::super::chemistry::AttachmentPoint;
        let mut m = molfile(include_str!(
            "../../tests/fixtures/molecules/attachment-points-v3000.mol"
        ))
        .unwrap();
        for a in &mut m.atoms {
            a.position[2] = 0.;
        }
        for change in 0..3 {
            let mut generated = m.clone();
            let atoms = &mut generated.chemistry.as_mut().unwrap().atoms;
            match change {
                0 => atoms[0].attachment_point = None,
                1 => atoms[0].attachment_point = Some(AttachmentPoint::Second),
                _ => atoms[1].attachment_point = Some(AttachmentPoint::First),
            }
            let mut actual = m.clone();
            assert!(install("", &mut actual, generated, 0).is_none());
            assert_eq!(actual, m);
        }
        assert!(install("", &mut m.clone(), m, 0).is_some());
    }

    #[test]
    fn link_nodes_native_layout_preserves_all_records_queries_and_original_space() {
        let v3 = include_str!("../../tests/fixtures/molecules/link-nodes-v3000.mol");
        let multi = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol")
            .replace(
                "M  V30 END CTAB",
                "M  V30 LINKNODE 1 3 2 400 300 400 500\nM  V30 END CTAB",
            );
        for source in [
            include_str!("../../tests/fixtures/molecules/link-nodes-v2000.mol").to_owned(),
            v3.to_owned(),
            v3.replace("22 1 20 30", "22 5 20 30 TOPO=1"),
            v3.replace(
                "LINKNODE 1 4 2 20 10 20 30",
                "LINKNODE 1 4294967295 1 20 30",
            ),
            multi,
        ] {
            let raw = molfile(&source).unwrap();
            let m = parse("links.mol", &source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            let c = m.chemistry.as_ref().unwrap();
            assert!(c.generated_layout, "{:?}", m.notices);
            assert_eq!(c.link_nodes, raw.chemistry.as_ref().unwrap().link_nodes);
            assert_eq!(c.attachments, raw.chemistry.as_ref().unwrap().attachments);
            assert_eq!(m.spatial.as_ref().unwrap().atoms, raw.atoms);
            assert_eq!(m.spatial.as_ref().unwrap().bonds, raw.bonds);
            assert_eq!(m.orders, raw.orders);
        }
        let flat = v3
            .replace("20 C -1.5 0 1", "20 C -1.5 0 0")
            .replace("40 N 1.5 0 -1", "40 N 1.5 0 0");
        let m = parse("flat.mol", &flat).unwrap();
        assert!(!m.chemistry.as_ref().unwrap().generated_layout);
        assert_eq!(m.atoms, molfile(&flat).unwrap().atoms);
    }

    #[test]
    fn link_nodes_native_projection_is_atomic_and_keeps_exact_repeat_semantics() {
        let source = include_str!("../../tests/fixtures/molecules/link-nodes-v3000.mol");
        let mut base = molfile(source).unwrap();
        for atom in &mut base.atoms {
            atom.position[2] = 0.;
        }
        for mutation in 0..4 {
            let mut output = base.clone();
            let c = output.chemistry.as_mut().unwrap();
            match mutation {
                0 => c.link_nodes.clear(),
                1 => c.link_nodes[0].max += 1,
                2 => c.link_nodes[0].outside.pop().map(|_| ()).unwrap(),
                _ => c.link_nodes[0].min += 1,
            }
            let mut m = base.clone();
            assert!(install("", &mut m, output, 0).is_none());
            assert_eq!(m, base);
        }
        let mut output = base.clone();
        output.chemistry.as_mut().unwrap().link_nodes[0]
            .outside
            .reverse();
        assert!(install("", &mut base.clone(), output, 0).is_some());
        let mut generated = base.clone();
        generated.chemistry.as_mut().unwrap().link_nodes.clear();
        let mut m = base.clone();
        assert!(install_ctfile(&mut m, generated.clone()).is_some());
        assert_eq!(
            m.chemistry.unwrap().link_nodes,
            base.chemistry.as_ref().unwrap().link_nodes
        );
        generated.orders[0] = 2;
        let mut m = base.clone();
        assert!(install_ctfile(&mut m, generated).is_none());
        assert_eq!(m, base);
        assert!(install_ctfile(&mut m, base.clone()).is_none()); // unexpected engine annotations
    }

    #[test]
    fn multi_attachment_native_layout_preserves_modes_membership_and_source_geometry() {
        let source = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace("ATTACH=ANY", "ATTACH=ANY TOPO=2"),
            source.replace(" * ", " C "),
        ] {
            let raw = molfile(&source).unwrap();
            let m = parse("multi.mol", &source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            let c = m.chemistry.as_ref().unwrap();
            assert!(c.generated_layout, "{:?}", m.notices);
            assert_eq!(c.attachments, raw.chemistry.as_ref().unwrap().attachments);
            assert_eq!(m.orders, raw.orders);
            let spatial = m.spatial.as_ref().unwrap();
            assert_eq!(spatial.atoms, raw.atoms);
            assert_eq!(spatial.bonds, raw.bonds);
            assert_eq!(spatial.orders, raw.orders);
        }
        let flat = source
            .replace("200 Fe -3 3 1", "200 Fe -3 3 0")
            .replace("700 N 3 3 -1", "700 N 3 3 0");
        let raw = molfile(&flat).unwrap();
        let m = parse("flat.mol", &flat).unwrap();
        assert_eq!(m.atoms, raw.atoms);
        assert!(!m.chemistry.unwrap().generated_layout);
    }

    #[test]
    fn multi_attachment_native_projection_refuses_changed_missing_or_invented_membership() {
        let source = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol");
        let mut base = molfile(source).unwrap();
        for atom in &mut base.atoms {
            atom.position[2] = 0.;
        }
        for mutation in 0..4 {
            let mut output = base.clone();
            let c = output.chemistry.as_mut().unwrap();
            match mutation {
                0 => c.attachments.clear(),
                1 => c.attachments[0].mode = super::super::chemistry::AttachmentMode::Any,
                2 => c.attachments[0].atoms[0] = 10,
                _ => c.attachments[0].bond = 1,
            }
            let mut input = base.clone();
            assert!(install("", &mut input, output, 0).is_none());
            assert_eq!(input, base);
        }
        let mut reordered = base.clone();
        reordered.chemistry.as_mut().unwrap().attachments[0]
            .atoms
            .reverse();
        reordered.bonds.swap(0, 3);
        reordered.orders.swap(0, 3);
        let c = reordered.chemistry.as_mut().unwrap();
        c.bonds.swap(0, 3);
        c.bond_display.swap(0, 3);
        c.bond_topology.swap(0, 3);
        c.attachments.swap(0, 1);
        c.attachments[0].bond = 0;
        c.attachments[1].bond = 3;
        let mut input = base.clone();
        assert!(install("", &mut input, reordered, 0).is_some());
        assert_eq!(
            input.chemistry.unwrap().attachments,
            base.chemistry.unwrap().attachments
        );
    }

    #[test]
    fn hydrogen_bonds_native_layout_keeps_non_covalent_type_options_and_original_space() {
        let source = include_str!("../../tests/fixtures/molecules/hydrogen-bonds-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace("11 10 10 20", "11 10 10 20 TOPO=2"),
        ] {
            let original = molfile(&source).unwrap();
            let m = parse("hydrogen.mol", &source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            assert!(!m.notices.contains(&Notice::DiagramUnavailable));
            assert_eq!(m.spatial.as_ref().unwrap().atoms, original.atoms);
            assert_eq!(m.spatial.as_ref().unwrap().orders, [10, 10, 10]);
            assert_eq!(m.orders, original.orders);
            let c = m.chemistry.unwrap();
            let old = original.chemistry.unwrap();
            assert!(c.generated_layout);
            assert_eq!(c.bond_display, old.bond_display);
            assert_eq!(c.bond_topology, old.bond_topology);
            assert_eq!(
                c.atoms
                    .iter()
                    .map(|a| a.displayed_hydrogens())
                    .collect::<Vec<_>>(),
                [Some(3), Some(2), Some(3), Some(2), Some(3), Some(2)]
            );
        }
    }

    #[test]
    fn hydrogen_bonds_native_projection_rejects_covalent_lowering_and_conflicting_options() {
        let source = include_str!("../../tests/fixtures/molecules/hydrogen-bonds-v3000.mol");
        let input = molfile(source).unwrap();
        let output = parse("hydrogen.mol", source).unwrap();
        for change in 0..4 {
            let mut modified = output.clone();
            match change {
                0 => modified.orders[0] = 1,
                1 => modified.orders[0] = 8,
                2 => modified.chemistry.as_mut().unwrap().bond_display[1] = BondDisplay::Hydrogen2,
                _ => modified.chemistry.as_mut().unwrap().bonds[0] = BondMark::Up,
            }
            let mut m = input.clone();
            assert!(install("", &mut m, modified, 0).is_none());
            assert_eq!(m.atoms, input.atoms);
            assert_eq!(m.chemistry, input.chemistry);
        }
        let mut omitted = output.clone();
        omitted.chemistry.as_mut().unwrap().bond_display.clear();
        let mut m = input.clone();
        install("", &mut m, omitted, 0).unwrap();
        assert_eq!(
            m.chemistry.unwrap().bond_display,
            input.chemistry.unwrap().bond_display
        );
    }

    #[test]
    fn bond_topology_native_layout_preserves_combined_predicates_and_source_geometry() {
        let topology_only = include_str!("../../tests/fixtures/molecules/bond-topology-v3000.mol")
            .replace("11 5 10 20", "11 1 10 20")
            .replace("22 6 30 40", "22 1 30 40")
            .replace("33 7 50 60", "33 1 50 60")
            .replace("44 8 70 80", "44 1 70 80");
        for source in [
            include_str!("../../tests/fixtures/molecules/bond-topology-v2000.mol"),
            include_str!("../../tests/fixtures/molecules/bond-topology-v3000.mol"),
            &topology_only,
        ] {
            let original = molfile(source).unwrap();
            let m = parse("topology.mol", source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            assert!(!m.notices.contains(&Notice::DiagramUnavailable));
            assert_eq!(m.spatial.as_ref().unwrap().atoms, original.atoms);
            assert_eq!(m.spatial.as_ref().unwrap().orders, original.orders);
            assert_eq!(m.bonds, original.bonds);
            assert_eq!(m.orders, original.orders);
            let c = m.chemistry.unwrap();
            assert!(c.generated_layout);
            assert_eq!(c.bond_topology, original.chemistry.unwrap().bond_topology);
        }
    }

    #[test]
    fn bond_topology_native_projection_refuses_constraint_changes_atomically() {
        let source = include_str!("../../tests/fixtures/molecules/bond-topology-v3000.mol");
        let input = molfile(source).unwrap();
        let output = parse("topology.mol", source).unwrap();
        for changed in [
            Vec::new(),
            vec![BondTopology::Any; 5],
            vec![BondTopology::Chain; 5],
            vec![BondTopology::Ring; 1],
        ] {
            let mut output = output.clone();
            output.chemistry.as_mut().unwrap().bond_topology = changed;
            let mut m = input.clone();
            assert!(install("", &mut m, output, 0).is_none());
            assert_eq!(m.atoms, input.atoms);
            assert_eq!(m.chemistry, input.chemistry);
        }
        let mut shuffled = output.clone();
        shuffled.bonds.reverse();
        shuffled.orders.reverse();
        shuffled.chemistry.as_mut().unwrap().bonds.reverse();
        shuffled.chemistry.as_mut().unwrap().bond_topology.reverse();
        let mut m = input.clone();
        install("", &mut m, shuffled, 0).unwrap();
        assert_eq!(
            m.chemistry.unwrap().bond_topology,
            input.chemistry.unwrap().bond_topology
        );
    }

    #[test]
    fn bond_topology_layout_adapter_removes_only_the_verified_constraint() {
        use cosmolkit::{BondQueryPredicate as P, QueryNode as N};
        let order = N::Predicate(P::OrderIn(vec![BondOrder::Single, BondOrder::Double]));
        let ring = N::Predicate(P::IsInRing(true));
        let query = N::And(vec![order.clone(), ring.clone()]);
        assert_eq!(
            without_bond_topology(&query, BondTopology::Ring, 5),
            Some(order.clone())
        );
        assert!(without_bond_topology(&query, BondTopology::Chain, 5).is_none());
        assert!(without_bond_topology(&ring, BondTopology::Ring, 1).is_none());
        assert_eq!(
            without_bond_topology(&ring, BondTopology::Ring, 8),
            Some(N::Predicate(P::Any))
        );
        let chain = N::And(vec![N::Not(Box::new(ring.clone())), order.clone()]);
        assert_eq!(
            without_bond_topology(&chain, BondTopology::Chain, 5),
            Some(order.clone())
        );
        let unsupported = N::And(vec![order, ring, N::Predicate(P::IsConjugated)]);
        assert!(without_bond_topology(&unsupported, BondTopology::Ring, 5).is_none());
        assert_eq!(
            without_bond_topology(&query, BondTopology::Any, 5),
            Some(query)
        );
    }

    #[test]
    fn query_bonds_native_layout_preserves_predicates_and_original_space() {
        for source in [
            include_str!("../../tests/fixtures/molecules/query-bonds-v2000.mol"),
            include_str!("../../tests/fixtures/molecules/query-bonds-v3000.mol"),
        ] {
            let original = molfile(source).unwrap();
            let m = parse("query.mol", source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            assert!(!m.notices.contains(&Notice::DiagramUnavailable));
            assert_eq!(m.spatial.as_ref().unwrap().atoms, original.atoms);
            assert_eq!(m.spatial.as_ref().unwrap().orders, [5, 6, 7, 8, 1]);
            assert_eq!(m.orders, original.orders);
            assert_eq!(m.bonds, original.bonds);
            let c = m.chemistry.unwrap();
            assert!(c.generated_layout);
            assert!(c.atoms[..8]
                .iter()
                .all(|a| a.displayed_hydrogens().is_none()));
            assert!(c.atoms[8..]
                .iter()
                .all(|a| a.displayed_hydrogens() == Some(3)));
        }
    }

    #[test]
    fn query_bonds_native_projection_rejects_predicate_changes_without_partial_install() {
        let source = include_str!("../../tests/fixtures/molecules/query-bonds-v3000.mol");
        let input = molfile(source).unwrap();
        let output = parse("query.mol", source).unwrap();
        for index in 0..4 {
            for order in 1..=9 {
                if order == input.orders[index] {
                    continue;
                }
                let mut changed = output.clone();
                changed.orders[index] = order;
                let mut m = input.clone();
                assert!(install("", &mut m, changed, 0).is_none());
                assert_eq!(m.atoms, input.atoms);
                assert_eq!(m.chemistry, input.chemistry);
                assert_eq!(m.orders, input.orders);
            }
        }
    }

    #[test]
    fn atom_list_native_layout_keeps_members_exclusions_and_spatial_source() {
        for source in [
            include_str!("../../tests/fixtures/molecules/atom-list-v2000.mol"),
            include_str!("../../tests/fixtures/molecules/atom-list-v3000.mol"),
        ] {
            let original = molfile(source).unwrap();
            let m = parse("list.mol", source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            assert!(!m.notices.contains(&Notice::DiagramUnavailable));
            assert_eq!(m.spatial.as_ref().unwrap().atoms, original.atoms);
            let c = m.chemistry.as_ref().unwrap();
            assert!(c.generated_layout);
            for (a, old) in c.atoms.iter().zip(&original.chemistry.unwrap().atoms) {
                assert_eq!(a.atom_list, old.atom_list);
                assert_eq!(a.query, old.query);
            }
        }
    }

    #[test]
    fn atom_list_native_projection_compares_membership_not_only_the_query_kind() {
        let source = include_str!("../../tests/fixtures/molecules/atom-list-v3000.mol");
        let input = molfile(source).unwrap();
        let output = parse("list.mol", source).unwrap();
        for list in [
            None,
            Some(super::super::chemistry::AtomList {
                elements: vec![6, 7],
                exclude: true,
            }),
            Some(super::super::chemistry::AtomList {
                elements: vec![6, 8],
                exclude: false,
            }),
        ] {
            let mut changed = output.clone();
            changed.chemistry.as_mut().unwrap().atoms[1].atom_list = list;
            let mut m = input.clone();
            assert!(install("", &mut m, changed, 0).is_none());
            assert_eq!(m.atoms, input.atoms);
            assert_eq!(m.chemistry, input.chemistry);
        }
        let mut reordered = output.clone();
        reordered.chemistry.as_mut().unwrap().atoms[1]
            .atom_list
            .as_mut()
            .unwrap()
            .elements
            .reverse();
        let mut m = input.clone();
        install("", &mut m, reordered, 0).unwrap();
        assert_eq!(
            m.chemistry.unwrap().atoms[1].atom_list,
            input.chemistry.unwrap().atoms[1].atom_list
        );
    }

    #[test]
    fn atom_list_native_layout_accepts_equivalent_a_q_predicates_and_old_lists() {
        let source = include_str!("../../tests/fixtures/molecules/atom-list-v2000.mol");
        for source in [
            source.replace("M  ALS   2  2 F C   N   \n", ""),
            source.replace("M  ALS   2  2 F C   N   ", "M  ALS   2  1 T H   "),
            source.replace("M  ALS   2  2 F C   N   ", "M  ALS   2  2 T C   H   "),
            source.replace("M  ALS   2  2 F C   N   ", "M  ALS   2  3 F C   N   C   "),
        ] {
            let original = molfile(&source).unwrap();
            let m = parse("lists.mol", &source).unwrap();
            assert!(m.chemistry.as_ref().unwrap().generated_layout, "{source}");
            assert_eq!(
                m.chemistry.unwrap().atoms[1].atom_list,
                original.chemistry.unwrap().atoms[1].atom_list
            );
        }
    }

    #[test]
    fn rgroup_native_layout_preserves_members_labels_and_original_spatial_geometry() {
        for source in [
            include_str!("../../tests/fixtures/molecules/rgroup-v2000.mol"),
            include_str!("../../tests/fixtures/molecules/rgroup-v3000.mol"),
        ] {
            let original = molfile(source).unwrap();
            let m = parse("groups.mol", source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            assert!(!m.notices.contains(&Notice::DiagramUnavailable));
            assert_eq!(m.spatial.as_ref().unwrap().atoms, original.atoms);
            assert_eq!(m.spatial.as_ref().unwrap().bonds, original.bonds);
            let c = m.chemistry.as_ref().unwrap();
            assert!(c.generated_layout);
            for (a, old) in c
                .atoms
                .iter()
                .zip(&original.chemistry.as_ref().unwrap().atoms)
            {
                assert_eq!(a.query, old.query);
                assert_eq!(a.r_groups, old.r_groups);
                assert_eq!(a.isotope, old.isotope);
            }
            assert!(c.atoms[1..]
                .iter()
                .all(|a| a.displayed_hydrogens().is_none()));
        }
    }

    #[test]
    fn rgroup_native_projection_refuses_changed_or_missing_usage_numbers() {
        let source = include_str!("../../tests/fixtures/molecules/rgroup-v3000.mol");
        let input = molfile(source).unwrap();
        let output = parse("groups.mol", source).unwrap();
        for numbers in [vec![], vec![8], vec![7, 8]] {
            let mut changed = output.clone();
            changed.chemistry.as_mut().unwrap().atoms[1].r_groups = numbers;
            let mut m = input.clone();
            assert!(install("", &mut m, changed, 0).is_none());
            assert_eq!(m.atoms, input.atoms);
            assert_eq!(m.chemistry, input.chemistry);
        }
        let mut encoded_number = output.clone();
        encoded_number.chemistry.as_mut().unwrap().atoms[1].isotope = Some(7.);
        let mut m = input.clone();
        install("", &mut m, encoded_number.clone(), 0).unwrap();
        assert_eq!(m.chemistry.as_ref().unwrap().atoms[1].isotope, None);
        // A real source mass is never replaced by the library's R-label number.
        let mut explicit_mass = input.clone();
        explicit_mass.chemistry.as_mut().unwrap().atoms[1].isotope = Some(13.);
        let mut m = explicit_mass.clone();
        assert!(install("", &mut m, encoded_number.clone(), 0).is_none());
        assert_eq!(m.chemistry, explicit_mass.chemistry);
        encoded_number.chemistry.as_mut().unwrap().atoms[1].isotope = Some(8.);
        assert!(install("", &mut input.clone(), encoded_number, 0).is_none());
    }

    #[test]
    fn query_atoms_native_smiles_dummies_use_validated_layout_and_keep_stereo() {
        for source in ["*CCO", "[13*:7]C", "*[C@H](F)Cl", "*[C@@H](F)Cl"] {
            let m = parse("dummy.smi", source).unwrap();
            assert!(!m.notices.contains(&Notice::ApproximateLayout), "{source}");
            assert!(diagram::available(&m));
            assert_eq!(m.atoms[0].element, "*");
            let c = m.chemistry.as_ref().unwrap();
            assert!(c.generated_layout);
            assert!(c.atoms[0].query.is_none());
            assert_eq!(c.atoms[0].displayed_hydrogens(), Some(0));
            assert!(!c.notice_needed(Notice::Stereochemistry, true));
            assert!(m.notices.contains(&Notice::ChemicalAnnotations));
            if source.contains("13") {
                assert_eq!(c.atoms[0].isotope, Some(13.));
                assert_eq!(c.atoms[0].mapping, 7);
            }
            if source.contains('@') {
                assert!(c
                    .bonds
                    .iter()
                    .any(|b| matches!(b, BondMark::Up | BondMark::Down)));
            }
        }
    }

    #[test]
    fn query_atoms_native_ctfile_layout_preserves_distinct_symbols_and_original_space() {
        for source in [
            include_str!("../../tests/fixtures/molecules/query-atoms-v2000.mol"),
            include_str!("../../tests/fixtures/molecules/query-atoms-v3000.mol"),
        ] {
            let original = molfile(source).unwrap();
            let m = parse("query.mol", source).unwrap();
            assert!(diagram::available(&m), "{:?}", m.notices);
            assert!(!m.notices.contains(&Notice::DiagramUnavailable));
            assert_eq!(m.spatial.as_ref().unwrap().atoms, original.atoms);
            assert_eq!(m.spatial.as_ref().unwrap().bonds, original.bonds);
            let c = m.chemistry.unwrap();
            assert!(c.generated_layout);
            assert_eq!(
                c.atoms
                    .iter()
                    .filter_map(|a| a.query.map(|q| q.symbol()))
                    .collect::<Vec<_>>(),
                ["*", "A", "Q", "R"]
            );
            assert!(c.atoms[1..]
                .iter()
                .all(|a| a.displayed_hydrogens().is_none()));
            assert!(c.notice_needed(Notice::Stereochemistry, true));
        }
        let template = include_str!("../../tests/fixtures/molecules/query-atoms-v3000.mol");
        for symbol in ["*", "A", "Q", "R"] {
            let source = template
                .replace("20 *", &format!("20 {symbol}"))
                .replace("30 A", &format!("30 {symbol}"))
                .replace("40 Q", &format!("40 {symbol}"))
                .replace("50 R", &format!("50 {symbol}"));
            let m = parse("one-kind.mol", &source).unwrap();
            assert!(diagram::available(&m), "{symbol}: {:?}", m.notices);
            assert!(m.spatial.is_some());
            assert!(m.chemistry.as_ref().unwrap().atoms[1..].iter().all(|a| a
                .query
                .unwrap()
                .symbol()
                == symbol));
        }
        let collapsed = template
            .replace("* 1 1 1 0", "* 0 0 0 0")
            .replace("A -1 -1 1 0", "A 0 0 0 0")
            .replace("Q -1 1 -1 0", "Q 0 0 0 0")
            .replace("R 1 -1 -1 0", "R 0 0 0 0");
        let m = parse("collapsed.mol", &collapsed).unwrap();
        assert!(diagram::available(&m));
        assert!(m
            .spatial
            .unwrap()
            .atoms
            .iter()
            .all(|a| a.position == [0.; 3]));
    }

    #[test]
    fn query_atoms_native_projection_refuses_changed_query_meaning_without_partial_install() {
        use crate::molecules::chemistry::AtomQuery;
        let source = include_str!("../../tests/fixtures/molecules/query-atoms-v3000.mol");
        let original = molfile(source).unwrap();
        let generated = parse("query.mol", source).unwrap();
        for query in [None, Some(AtomQuery::Any), Some(AtomQuery::Hetero)] {
            let mut output = generated.clone();
            output.chemistry.as_mut().unwrap().atoms[2].query = query;
            let mut input = original.clone();
            assert!(install("", &mut input, output, 0).is_none());
            assert_eq!(input.atoms, original.atoms);
            assert_eq!(input.chemistry, original.chemistry);
        }
        let mut output = generated.clone();
        output.chemistry.as_mut().unwrap().atoms[1].query = Some(AtomQuery::UnspecifiedR);
        let mut input = original;
        assert!(install("", &mut input, output, 0).is_some());
        assert_eq!(
            input.chemistry.unwrap().atoms[1].query,
            Some(AtomQuery::Any)
        );
    }

    #[test]
    fn ctfile_text_native_layout_keeps_keyword_alias_and_source_geometry() {
        let source = THREE_D.replace("M  END", "A    1\nM  END\nV    1 sample\nM  END");
        let complete = format!("{source}$$$$\ninvalid later record");
        assert_eq!(first_ctab(&complete), Some(source.as_str()));
        let plain = parse("plain.mol", THREE_D).unwrap();
        let labelled = parse("labels.sdf", &complete).unwrap();
        assert_eq!(labelled.atoms, plain.atoms);
        assert_eq!(labelled.bonds, plain.bonds);
        assert_eq!(labelled.spatial, plain.spatial);
        assert_eq!(labelled.records, 2);
        let c = labelled.chemistry.unwrap();
        assert!(c.generated_layout);
        assert_eq!(c.atoms[0].ctfile_alias.as_deref(), Some("M  END"));
        assert_eq!(c.atoms[0].value.as_deref(), Some("sample"));
        assert_eq!(c.bonds, plain.chemistry.unwrap().bonds);
    }

    #[test]
    fn ctfile_text_metadata_does_not_block_valid_aromatic_hydrogen_refinement() {
        let source = aromatic_ctab("N", 6, false, "", 0.);
        let plain = parse("plain.mol", &source).unwrap();
        let annotated = parse(
            "annotated.mol",
            &source.replace("M  END", "A    1\npyridine\nV    1 source value\nM  END"),
        )
        .unwrap();
        let a = annotated.chemistry.unwrap();
        let b = plain.chemistry.unwrap();
        assert!(!a.undrawn_labels);
        assert_eq!(a.unresolved_hydrogens(), 0);
        assert_eq!(
            a.atoms
                .iter()
                .map(|a| a.displayed_hydrogens())
                .collect::<Vec<_>>(),
            b.atoms
                .iter()
                .map(|a| a.displayed_hydrogens())
                .collect::<Vec<_>>()
        );
        assert_eq!(annotated.atoms, plain.atoms);
        assert!(a.notice_needed(Notice::ChemicalAnnotations, true));
    }
    #[test]
    fn cx_labels_native_layout_keeps_source_metadata_without_changing_chemistry() {
        let source = "[15NH3+:7][C@H](O)F";
        let plain = parse("plain.smi", source).unwrap();
        let labelled = parse(
            "labelled.smi",
            &format!("{source} |$Ntag;centre;;$,$_AV:identity;;;$,&1:1|"),
        )
        .unwrap();
        assert_eq!(plain.atoms, labelled.atoms);
        assert_eq!(plain.bonds, labelled.bonds);
        assert_eq!(plain.orders, labelled.orders);
        let chem = labelled.chemistry.unwrap();
        assert!(chem.generated_layout);
        assert!(!chem.undrawn_stereo && !chem.undrawn_group_stereo);
        assert_eq!(chem.atoms[0].alias.as_deref(), Some("Ntag"));
        assert_eq!(chem.atoms[0].value.as_deref(), Some("identity"));
        assert_eq!(chem.atoms[0].displayed_hydrogens(), Some(3));
        assert_eq!(chem.atoms[0].isotope, Some(15.));
        assert_eq!(chem.atoms[0].charge, 1);
    }

    #[test]
    fn cx_coordinates_native_source_2d_keeps_precision_and_tetrahedral_wedges() {
        let coordinates = "(0,0,;1.2345678,0,;2,1,;2,-1,;1,-2,)";
        let first = parse("a.smi", &format!("N[C@](F)(Cl)Br |{coordinates},&1:1|")).unwrap();
        let second = parse("a.smi", &format!("N[C@@](F)(Cl)Br |&1:1,{coordinates}|")).unwrap();
        assert_eq!(first.atoms, second.atoms);
        assert_eq!(first.atoms[1].position[0], 1.2345678);
        for model in [&first, &second] {
            let chem = model.chemistry.as_ref().unwrap();
            assert!(!chem.generated_layout);
            assert!(!chem.undrawn_stereo);
            assert!(!chem.undrawn_group_stereo);
            assert!(model.spatial.is_none());
            assert!(!model.notices.contains(&Notice::DiagramUnavailable));
        }
        assert_ne!(
            first.chemistry.unwrap().bonds,
            second.chemistry.unwrap().bonds
        );
    }

    #[test]
    fn cx_coordinates_native_3d_or_collapsed_layout_preserves_original_geometry() {
        for (source, original) in [
            (
                "N[Cu] |(0,0,;0,0,2),C:0.0|",
                vec![[0., 0., 0.], [0., 0., 2.]],
            ),
            ("N[Cu] |(),C:0.0|", vec![[0.; 3]; 2]),
        ] {
            let model = parse("source.smi", source).unwrap();
            assert!(diagram::available(&model), "{source}");
            assert!(model.chemistry.as_ref().unwrap().generated_layout);
            let spatial = model.spatial.unwrap();
            assert_eq!(
                spatial.atoms.iter().map(|a| a.position).collect::<Vec<_>>(),
                original
            );
            assert_eq!(spatial.bonds, [(0, 1)]);
            assert_eq!(spatial.orders, [DATIVE]);
            assert_eq!(model.orders, [DATIVE]);
        }
        let invalid = parse("invalid.smi", "C(C)(C)(C)(C)C |(0,0,0;1,0,1;2;3;4;5)|").unwrap();
        assert!(invalid.notices.contains(&Notice::DiagramUnavailable));
        assert!(invalid.spatial.is_none());
        assert!(!invalid.chemistry.unwrap().generated_layout);
        assert_eq!(invalid.atoms[1].position, [1., 0., 1.]);
    }

    #[test]
    fn cx_coordinates_native_double_bond_geometry_must_match_before_clearing_notice() {
        for (smiles, coordinates, omitted) in [
            ("F/C=C\\F", "(0,1,;0,0,;1,0,;1,1,)", false),
            ("F/C=C/F", "(0,1,;0,0,;1,0,;1,-1,)", false),
            ("F/C=C/F", "(0,1,;0,0,;1,0,;1,1,)", true),
            ("F/C=C/F", "(-1,0,;0,0,;1,0,;2,0,)", true),
            (
                "F/C=C/C=C/C=C/F",
                "(-1,1,;0,0,;1,0,;2,-1,;3,-1,;4,-2,;5,-2,;6,-1,)",
                true,
            ),
            (
                "F/C=C/C=C/C=C/F",
                "(-1,1,;0,0,;1,0,;2,-1,;3,-1,;4,-2,;5,-2,;6,-3,)",
                false,
            ),
        ] {
            let model = parse("stereo.smi", &format!("{smiles} |{coordinates}|")).unwrap();
            let chem = model.chemistry.as_ref().unwrap();
            assert!(!chem.generated_layout);
            assert_eq!(chem.undrawn_stereo, omitted, "{smiles} |{coordinates}|");
            assert!(!model.notices.contains(&Notice::DiagramUnavailable));
        }
    }

    #[test]
    fn cx_dative_native_projection_agrees_with_explicit_arrows_and_preserves_groups() {
        for (cx, arrows) in [
            ("N[Cu+2] |C:0.0|", "N->[Cu+2]"),
            ("N[Cu+2] |C:1.0|", "N<-[Cu+2]"),
            ("N1CC1[Cu] |C:0.2|", "N->1CC1[Cu]"),
            ("N1CC1[Cu] |C:2.3|", "N1CC1->[Cu]"),
            ("N12CC1C[Cu]2 |C:0.5|", "N1->2CC1C[Cu]2"),
            (
                "Cl[Pt@SP1](Cl)([NH3])[NH3] |C:3.2,4.3|",
                "Cl[Pt@SP1](Cl)(<-[NH3])<-[NH3]",
            ),
            (
                "Cl[Pt@SP2](Cl)([NH3])[NH3] |C:3.2,4.3|",
                "Cl[Pt@SP2](Cl)(<-[NH3])<-[NH3]",
            ),
            ("N[Cu].C[C@H](O)F |C:0.0,&1:3|", "N->[Cu].C[C@H](O)F |&1:3|"),
        ] {
            let actual = parse("cx.smi", cx).unwrap();
            let expected = parse("arrows.smi", arrows).unwrap();
            assert!(!actual.notices.contains(&Notice::ApproximateLayout), "{cx}");
            assert!(
                !expected.notices.contains(&Notice::ApproximateLayout),
                "{arrows}"
            );
            assert_eq!(actual.orders, expected.orders, "{cx}");
            assert_eq!(actual.bonds, expected.bonds, "{cx}");
            assert_eq!(actual.atoms, expected.atoms, "{cx}");
            assert_eq!(actual.chemistry, expected.chemistry, "{cx}");
        }
    }

    #[test]
    fn dative_native_layout_preserves_direction_hydrogens_and_cis_trans_geometry() {
        for source in [
            "N->[Cu+2]",
            "[Cu+2]<-N",
            "N<-[Cu+2]",
            "N->1CC[Cu]1",
            "N1CC[Cu]<-1",
        ] {
            let model = parse("dative.smi", source).unwrap();
            assert!(
                model.chemistry.as_ref().unwrap().generated_layout,
                "{source}"
            );
            assert!(model.orders.contains(&DATIVE));
        }
        for (sp, cis) in [(1, true), (2, false)] {
            let source = format!("Cl[Pt@SP{sp}](Cl)(<-[NH3])<-[NH3]");
            let model = parse("platin.smi", &source).unwrap();
            let chemistry = model.chemistry.as_ref().unwrap();
            assert!(chemistry.generated_layout);
            assert_eq!(chemistry.square_planar_centres, [1]);
            assert!(!chemistry.undrawn_stereo);
            assert_eq!(model.orders, [1, 1, DATIVE, DATIVE]);
            assert_eq!(&model.bonds[2..], [(3, 1), (4, 1)]);
            assert_eq!(chemistry.atoms[3].displayed_hydrogens(), Some(3));
            assert_eq!(chemistry.atoms[4].displayed_hydrogens(), Some(3));
            let a = model.atoms[0].position;
            let b = model.atoms[2].position;
            let distance = (a[0] - b[0]).hypot(a[1] - b[1]);
            assert_eq!(distance < 2.2, cis);
        }
        let source = include_str!("../../tests/fixtures/molecules/cisplatin-dative-v3000.mol");
        let source = source.replace("2D", "3D").replace(
            "10 Cl -1.06066 -1.06066 0 0",
            "10 Cl -1.06066 -1.06066 0.1 0",
        );
        let model = parse("platin.mol", &source).unwrap();
        assert!(model.chemistry.as_ref().unwrap().generated_layout);
        assert_eq!(
            model.spatial.as_ref().unwrap().orders,
            [1, 1, DATIVE, DATIVE]
        );
        assert_eq!(model.geometry().0, molfile(&source).unwrap().atoms);
    }

    #[test]
    fn dative_native_hydrogen_refinement_and_layout_reject_reversed_coordinate_edges() {
        let source = aromatic_ctab("N", 6, true, "", 0.)
            .replace("COUNTS 6 6", "COUNTS 7 7")
            .replace("M  V30 END ATOM", "M  V30 70 Cu 3 3 0 0\nM  V30 END ATOM")
            .replace("M  V30 END BOND", "M  V30 7 9 10 70\nM  V30 END BOND");
        let molecule = Molecule::from_mol_with_params(
            &source,
            &SdfReadParams {
                remove_hs: false,
                ..Default::default()
            },
        )
        .unwrap();
        let mut model = molfile(&source).unwrap();
        assert!(resolve_hydrogens(&molecule, &mut model).is_some());
        assert_eq!(
            model.chemistry.as_ref().unwrap().atoms[0].displayed_hydrogens(),
            Some(0)
        );
        let mut reversed = molfile(&source).unwrap();
        *reversed.bonds.last_mut().unwrap() = (6, 0);
        let before = reversed.clone();
        assert!(resolve_hydrogens(&molecule, &mut reversed).is_none());
        assert_eq!(reversed, before);
        let source = "N->[Cu+2]";
        let original = parse("dative.smi", source).unwrap();
        let mut generated = original.clone();
        generated.bonds[0] = (1, 0);
        let mut projected = original.clone();
        assert!(install(source, &mut projected, generated, 0).is_none());
        assert_eq!(projected, original);
    }

    #[test]
    fn square_planar_permutations_keep_reference_trans_pairs_and_source_labels() {
        // OpenSMILES SP1/2/3 and the pinned legacy worker agree on these pairs.
        for (permutation, across) in [(1, 3), (2, 2), (3, 4)] {
            let source = format!("[195Pt@SP{permutation}:7](Cl)(F)(Br)I first\nCC second");
            let model = parse("planar.smi", &source).unwrap();
            let chemistry = model.chemistry.as_ref().unwrap();
            assert_eq!(chemistry.square_planar_centres, [0]);
            assert_eq!(
                chemistry.atoms[0].stereo,
                Some(AtomStereo::SquarePlanar(permutation))
            );
            assert_eq!(
                (chemistry.atoms[0].isotope, chemistry.atoms[0].mapping),
                (Some(195.), 7)
            );
            assert!(!chemistry.notice_needed(Notice::Stereochemistry, true));
            assert!(chemistry.notice_needed(Notice::Stereochemistry, false));
            assert_eq!((model.name.as_deref(), model.records), (Some("first"), 2));
            let p = model.atoms[0].position;
            let a = model.atoms[1].position;
            for second in 2..=4 {
                let b = model.atoms[second].position;
                let dot = (a[0] - p[0]) * (b[0] - p[0]) + (a[1] - p[1]) * (b[1] - p[1]);
                if second == across {
                    assert!(dot < -2.2);
                } else {
                    assert!(dot.abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn square_planar_validation_handles_duplicate_ligands_explicit_h_and_mixed_centres() {
        let cis = parse("cis.smi", "Cl[Pt@SP1](Cl)(N)N").unwrap();
        let trans = parse("trans.smi", "Cl[Pt@SP2](Cl)(N)N").unwrap();
        let cl_distance = |m: &Structure| {
            let a = m.atoms[0].position;
            let b = m.atoms[2].position;
            (a[0] - b[0]).hypot(a[1] - b[1])
        };
        assert!(cl_distance(&cis) < 2.2 && cl_distance(&trans) > 2.9);
        for source in [
            "[H][Pt@SP1](Cl)(F)C",
            "C[Pt@SP1](F)(Cl)[H]",
            "C[Pt@SP2](Cl)(F)[H]",
            "C[Pt@SP3](F)([H])Cl",
            "[Pt@SP1](Cl)(F)(Br)I.N[C@@H](C)O",
            "[Pt@SP1](Cl)(F)(Br)I.[Pt@SP3](Cl)(F)(Br)I",
        ] {
            let model = parse("planar.smi", source).unwrap();
            let chemistry = model.chemistry.unwrap();
            assert!(!chemistry.undrawn_stereo, "{source}");
            assert_eq!(
                chemistry.square_planar_centres.len(),
                source.matches("@SP").count()
            );
        }
    }

    #[test]
    fn square_planar_validation_keeps_incomplete_or_unrepresented_stereo_notices() {
        for source in [
            "C[Pt@SP1H](Cl)F",
            "C[Pt@SP1H2]Cl",
            "[Pt@SP1](Cl)(F)Br",
            "[Pt@SP1](Cl)(F)(Br)(I)N",
            "S[As@TB1](F)(Cl)(Br)N",
            "O[Co@OH1](Cl)(C)(N)(F)P",
            "[Pt@SP1](Cl)(F)(Br)I.C[C@](C)(F)F",
        ] {
            let model = parse("partial.smi", source).unwrap();
            assert!(model.chemistry.as_ref().unwrap().undrawn_stereo, "{source}");
        }
        let source = "[Pt@SP1](Cl)(F)(Br)I";
        let molecule = Molecule::from_smiles(source).unwrap();
        let original = parse("planar.smi", source).unwrap();
        for mutation in 0..4 {
            let mut model = original.clone();
            match mutation {
                0 => model.atoms[1].position = model.atoms[0].position,
                1 => model.atoms[1].position = [0.1, 1., 0.],
                2 => {
                    let p = model.atoms[2].position;
                    model.atoms[2].position = model.atoms[3].position;
                    model.atoms[3].position = p;
                }
                _ => model.chemistry.as_mut().unwrap().atoms[0].stereo = None,
            }
            assert!(
                checked_square_planar(&molecule, &model).is_empty(),
                "{mutation}"
            );
        }
    }

    #[test]
    fn square_planar_ctfile_3d_projection_keeps_original_geometry_and_all_atoms_notice() {
        let source = include_str!("../../tests/fixtures/molecules/square-planar-3d.mol");
        let original = molfile(source).unwrap();
        let model = parse("planar.mol", source).unwrap();
        let chemistry = model.chemistry.as_ref().unwrap();
        assert!(chemistry.generated_layout);
        assert_eq!(chemistry.square_planar_centres, [0]);
        assert!(!chemistry.notice_needed(Notice::Stereochemistry, true));
        assert!(chemistry.notice_needed(Notice::Stereochemistry, false));
        assert!(model.notices.contains(&Notice::Stereochemistry));
        assert_eq!(model.geometry().0, original.atoms);
        assert_eq!(model.geometry().1, original.bonds);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn square_planar_diagrams_keep_ligand_identity_through_native_pan_zoom() {
        use crate::molecules::raster::{self, Camera, Style};
        let source = include_str!("../../tests/fixtures/molecules/square-planar.smi");
        for (width, height) in [(320, 240), (640, 480)] {
            let mut previous = Vec::new();
            for permutation in 1..=3 {
                let model = parse(
                    "planar.smi",
                    &source.replace("SP1", &format!("SP{permutation}")),
                )
                .unwrap();
                let mut camera = Camera::default();
                let svg = diagram::svg(&model, camera, width, height).unwrap();
                for label in [
                    ">195</text>",
                    ">Pt</text>",
                    ">:7</text>",
                    ">Cl</text>",
                    ">F</text>",
                    ">Br</text>",
                    ">I</text>",
                ] {
                    assert!(svg.contains(label), "{label}");
                }
                camera.rotate(25., 20.);
                assert_eq!(svg, diagram::svg(&model, camera, width, height).unwrap());
                let png =
                    raster::render_png(&model, camera, Style::Diagram, width, height).unwrap();
                assert_eq!(image::load_from_memory(&png).unwrap().width(), width);
                assert_ne!(png, previous);
                if std::env::var_os("WISP_SQUARE_PLANAR_PREVIEW").is_some() {
                    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                        "../../target/native-square-planar-{permutation}-{width}.png"
                    ));
                    std::fs::write(path, &png).unwrap();
                }
                previous = png;
                camera.pan = [0.15, -0.1];
                camera.zoom = 1.5;
                assert_ne!(svg, diagram::svg(&model, camera, width, height).unwrap());
            }
        }
    }

    #[test]
    fn enhanced_stereo_native_layout_retains_groups_and_recomputes_missing_centres() {
        let source = include_str!("../../tests/fixtures/molecules/enhanced-stereo-v3000.mol");
        // Force generation from collapsed coordinates while keeping the source
        // graph and marks. The generated model must not replace group identity.
        let mut model = molfile(source).unwrap();
        let original_groups = model.chemistry.as_ref().unwrap().stereo_groups.clone();
        for atom in &mut model.atoms {
            atom.position = [0.; 3];
        }
        model.chemistry.as_mut().unwrap().undrawn_group_stereo = true;
        ctfile(source, &mut model);
        let chemistry = model.chemistry.as_ref().unwrap();
        assert!(chemistry.generated_layout);
        assert_eq!(chemistry.stereo_groups, original_groups);
        assert!(!chemistry.undrawn_group_stereo);
        assert!(model
            .spatial
            .unwrap()
            .atoms
            .iter()
            .all(|a| a.position == [0.; 3]));
        let spatial_source = source
            .replace("2D", "3D")
            .replace("30 O 0 1.5 0 0", "30 O 0 1.5 1 0");
        let spatial = parse("spatial.mol", &spatial_source).unwrap();
        assert!(spatial.chemistry.as_ref().unwrap().generated_layout);
        assert_eq!(
            spatial.chemistry.as_ref().unwrap().stereo_groups,
            original_groups
        );
        assert_eq!(
            spatial.geometry().0,
            molfile(&spatial_source).unwrap().atoms
        );
        let original = parse("a.smi", "C[C@H](O)[C@@H](C)F |&7:1,3|").unwrap();
        let opposite = parse("b.smi", "C[C@@H](O)[C@H](C)F |&7:1,3|").unwrap();
        assert_eq!(
            original.chemistry.as_ref().unwrap().stereo_groups,
            opposite.chemistry.as_ref().unwrap().stereo_groups
        );
        assert_ne!(
            diagram::svg(&original, Default::default(), 640, 480).unwrap(),
            diagram::svg(&opposite, Default::default(), 640, 480).unwrap()
        );
    }

    fn aromatic_ctab(element: &str, n: usize, v3000: bool, extra: &str, z: f32) -> String {
        let mut text = "aromatic fixture\nWisp\n\n".to_owned();
        if v3000 {
            text += &format!("  0  0  0     0  0            999 V3000\nM  V30 BEGIN CTAB\nM  V30 COUNTS {n} {n} 0 0 0\nM  V30 BEGIN ATOM\n");
        } else {
            text += &format!("{n:>3}{n:>3}  0  0  0  0  0  0  0  0999 V2000\n");
        }
        for i in 0..n {
            let angle = std::f32::consts::TAU * i as f32 / n as f32;
            let (x, y, z) = (
                1.5 * angle.cos(),
                1.5 * angle.sin(),
                if i == 0 { z } else { 0. },
            );
            let symbol = if i == 0 { element } else { "C" };
            if v3000 {
                text += &format!(
                    "M  V30 {} {symbol} {x:.4} {y:.4} {z:.4} 0 {}\n",
                    (i + 1) * 10,
                    if i == 0 { extra } else { "" }
                );
            } else {
                text += &format!(
                    "{x:10.4}{y:10.4}{z:10.4} {symbol:<3} 0  0  0  0  0  0  0  0  0  0  0  0\n"
                );
            }
        }
        if v3000 {
            text += "M  V30 END ATOM\nM  V30 BEGIN BOND\n";
        }
        for i in 0..n {
            let (a, b) = (i + 1, (i + 1) % n + 1);
            if v3000 {
                text += &format!("M  V30 {} 4 {} {}\n", i + 1, a * 10, b * 10);
            } else {
                text += &format!("{a:>3}{b:>3}  4  0  0  0  0\n");
            }
        }
        if v3000 {
            text += "M  V30 END BOND\nM  V30 END CTAB\n";
        } else {
            text += extra;
        }
        text + "M  END\n"
    }

    #[test]
    fn native_ctfile_hydrogens_resolve_aromatic_heteroatoms_without_replacing_geometry() {
        for (element, n) in [("N", 6), ("O", 5), ("S", 5)] {
            for v3000 in [false, true] {
                let source = aromatic_ctab(element, n, v3000, "", 0.);
                let raw = molfile(&source).unwrap();
                assert_eq!(
                    raw.chemistry.as_ref().unwrap().atoms[0].displayed_hydrogens(),
                    None
                );
                let model = parse("aromatic.mol", &source).unwrap();
                let chemistry = model.chemistry.as_ref().unwrap();
                assert_eq!(
                    chemistry.atoms[0].displayed_hydrogens(),
                    Some(0),
                    "{element} V3000={v3000}"
                );
                assert_eq!(chemistry.unresolved_hydrogens(), 0);
                assert!(!chemistry.notice_needed(Notice::ChemicalAnnotations, true));
                assert!(chemistry.notice_needed(Notice::ChemicalAnnotations, false));
                assert_eq!(model.atoms, raw.atoms);
                assert_eq!(model.bonds, raw.bonds);
                assert_eq!(model.orders, raw.orders);
                assert!(!chemistry.generated_layout);
                assert_eq!(model.name, raw.name);
            }
        }
        let source = aromatic_ctab("N", 6, true, "CHG=1 VAL=4 MASS=15", 0.);
        let model = parse("pyridinium.mol", &source).unwrap();
        let atom = &model.chemistry.as_ref().unwrap().atoms[0];
        assert_eq!(atom.displayed_hydrogens(), Some(1));
        assert_eq!((atom.charge, atom.isotope), (1, Some(15.)));
    }

    #[test]
    fn native_ctfile_hydrogens_exclude_explicit_h_vertices_and_preserve_existing_counts() {
        let source = aromatic_ctab("N", 6, true, "CHG=1", 0.)
            .replace("COUNTS 6 6", "COUNTS 7 7")
            .replace("M  V30 END ATOM", "M  V30 70 H 3 0 0 0\nM  V30 END ATOM")
            .replace("M  V30 END BOND", "M  V30 7 1 10 70\nM  V30 END BOND");
        let model = parse("explicit-H.mol", &source).unwrap();
        assert_eq!(model.atoms.len(), 7);
        assert_eq!(model.atoms[6].element, "H");
        assert_eq!(
            model.chemistry.as_ref().unwrap().atoms[0].displayed_hydrogens(),
            Some(0)
        );
        let source = aromatic_ctab("N", 6, true, "", 0.);
        let molecule = Molecule::from_mol_with_params(
            &source,
            &SdfReadParams {
                remove_hs: false,
                ..Default::default()
            },
        )
        .unwrap();
        let mut model = molfile(&source).unwrap();
        model.chemistry.as_mut().unwrap().atoms[0].hydrogens = Some(0);
        let before = model.clone();
        assert!(resolve_hydrogens(&molecule, &mut model).is_some());
        assert_eq!(model, before);
    }

    #[test]
    fn native_ctfile_hydrogens_leave_queries_invalid_chemistry_and_oversized_input_unresolved() {
        for source in [
            aromatic_ctab("N", 5, true, "", 0.),
            aromatic_ctab("N", 6, true, "HCOUNT=1", 0.),
            aromatic_ctab("N", 6, true, "", 0.).replace("Wisp", &"x".repeat(512 * 1024)),
        ] {
            let raw = molfile(&source).unwrap();
            let model = parse("unsupported.mol", &source).unwrap();
            assert_eq!(model, raw);
            assert_eq!(
                model.chemistry.as_ref().unwrap().atoms[0].displayed_hydrogens(),
                None
            );
            assert!(model
                .chemistry
                .as_ref()
                .unwrap()
                .notice_needed(Notice::ChemicalAnnotations, true));
        }
    }

    #[test]
    fn native_ctfile_hydrogens_validate_identity_before_installing_any_counts() {
        let source = aromatic_ctab("N", 6, true, "", 0.);
        let molecule = Molecule::from_mol_with_params(
            &source,
            &SdfReadParams {
                remove_hs: false,
                ..Default::default()
            },
        )
        .unwrap();
        for mutation in 0..9 {
            let mut model = molfile(&source).unwrap();
            match mutation {
                0 => model.atoms[1].element = "N".into(),
                1 => model.chemistry.as_mut().unwrap().atoms[1].charge = 1,
                2 => model.chemistry.as_mut().unwrap().atoms[1].isotope = Some(13.),
                3 => model.chemistry.as_mut().unwrap().atoms[1].mapping = 4,
                4 => model.bonds[1] = (1, 4),
                5 => model.orders[1] = 3,
                6 => model.chemistry.as_mut().unwrap().atoms[1].hydrogen_query = true,
                7 => model.atoms[1].element = "*".into(),
                _ => model.chemistry.as_mut().unwrap().atoms[1].radical = 2,
            }
            let before = model.clone();
            assert!(
                resolve_hydrogens(&molecule, &mut model).is_none(),
                "{mutation}"
            );
            assert_eq!(model, before);
        }
    }

    #[test]
    fn native_ctfile_hydrogens_survive_layout_and_do_not_read_later_sd_records() {
        let source = aromatic_ctab("N", 6, true, "", 1.);
        let model = parse(
            "pyridine.sdf",
            &(source.clone() + "$$$$\n" + &aromatic_ctab("N", 5, true, "", 0.)),
        )
        .unwrap();
        let chemistry = model.chemistry.as_ref().unwrap();
        assert_eq!(model.records, 2);
        assert_eq!(chemistry.atoms[0].displayed_hydrogens(), Some(0));
        assert!(chemistry.generated_layout);
        assert_eq!(
            model.spatial.as_ref().unwrap().atoms,
            molfile(&source).unwrap().atoms
        );
        assert_eq!(model.orders, vec![4; 6]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn native_ctfile_hydrogens_reach_diagram_labels_and_native_pixels() {
        use crate::molecules::raster::{self, Camera, Style};
        let source = include_str!("../../tests/fixtures/molecules/aromatic-pyridinium-v3000.mol");
        let model = parse("pyridinium.mol", source).unwrap();
        let mut explicit = model.clone();
        let labels = &mut explicit.chemistry.as_mut().unwrap().atoms;
        labels[0].hydrogens = Some(1);
        labels[0].inferred_hydrogens = None;
        for (width, height) in [(320, 240), (640, 480)] {
            let svg = diagram::svg(&model, Camera::default(), width, height).unwrap();
            assert_eq!(
                svg,
                diagram::svg(&explicit, Camera::default(), width, height).unwrap()
            );
            for label in [">15</text>", ">N</text>", ">H</text>", ">+</text>"] {
                assert!(svg.contains(label), "{label}");
            }
            let png = raster::render_png(&model, Camera::default(), Style::Diagram, width, height)
                .unwrap();
            let image = image::load_from_memory(&png).unwrap().into_rgba8();
            assert_eq!(image.dimensions(), (width, height));
            assert!(image.pixels().filter(|p| p.0[0] < 150).count() > 200);
            if std::env::var_os("WISP_AROMATIC_H_PREVIEW").is_some() {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("../../target/native-aromatic-h-{width}.png"));
                std::fs::write(path, png).unwrap();
            }
        }
    }

    fn isotope_file(element: &str, delta: i8, properties: &str) -> String {
        format!("isotope\nWisp                2D\n\n  1  0  0  0  0  0  0  0  0  0999 V2000\n{:10.4}{:10.4}{:10.4} {element:<3}{delta:>2}  0  0  0  0 15  0  0  0  0  0  0\n{properties}M  END\n", 0., 0., 0.)
    }

    #[test]
    fn native_ctfile_relative_isotopes_use_most_common_mass_and_explicit_precedence() {
        for (element, delta, mass) in [
            ("C", 1, 13.),
            ("Cu", 1, 64.),
            ("Br", 2, 81.),
            ("Cl", -1, 34.),
            ("D", 2, 3.),
            ("T", 1, 2.),
        ] {
            let source = isotope_file(element, delta, "");
            let raw = molfile(&source).unwrap();
            let m = parse("isotope.mol", &source).unwrap();
            let c = m.chemistry.as_ref().unwrap();
            assert_eq!(c.atoms[0].isotope, Some(mass), "{element}");
            assert_eq!(c.atoms[0].mass_difference, delta);
            assert!(!c.notice_needed(Notice::ChemicalAnnotations, true));
            assert!(c.notice_needed(Notice::ChemicalAnnotations, false));
            assert_eq!(m.atoms, raw.atoms);
            assert_eq!(m.bonds, raw.bonds);
            assert!(!c.generated_layout);
        }
        let source = isotope_file("C", 1, "M  ISO  1   1  14\n");
        let m = parse("isotope.sdf", &source).unwrap();
        assert_eq!(m.chemistry.as_ref().unwrap().atoms[0].isotope, Some(14.));
        assert_eq!(m.chemistry.as_ref().unwrap().atoms[0].mass_difference, 0);
        let m = parse("invalid.mol", &isotope_file("H", -3, "")).unwrap();
        let c = m.chemistry.as_ref().unwrap();
        assert_eq!(c.atoms[0].isotope, None);
        assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
        let mut query = isotope_file("C", 1, "")
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        query[4].replace_range(42..45, "  4");
        let model = parse("query.mol", &query.join("\n")).unwrap();
        let c = model.chemistry.as_ref().unwrap();
        assert_eq!(c.atoms[0].isotope, Some(13.));
        assert!(c.atoms[0].hydrogen_query);
        assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
    }

    #[test]
    fn native_ctfile_3d_layout_retains_exact_original_geometry_and_stereo() {
        let original = molfile(THREE_D).unwrap();
        let model = parse("stereo.mol", THREE_D).unwrap();
        let c = model.chemistry.as_ref().unwrap();
        assert!(c.generated_layout);
        assert!(diagram::available(&model));
        assert_eq!(model.atoms.len(), 5);
        assert!(model.atoms.iter().all(|a| a.position[2] == 0.));
        let spatial = model.spatial.as_ref().unwrap();
        assert_eq!(spatial.atoms, original.atoms);
        assert_eq!(spatial.bonds, original.bonds);
        assert_eq!(spatial.orders, original.orders);
        assert!(c
            .bonds
            .iter()
            .any(|m| matches!(m, BondMark::Up | BondMark::Down)));
        assert!(model.notices.contains(&Notice::Stereochemistry));
        assert!(c.notice_needed(Notice::Stereochemistry, false));
        assert_eq!(model.name, original.name);
    }

    #[test]
    fn native_ctfile_generated_wedges_preserve_tetrahedron_handedness_and_its_mirror() {
        fn handedness(p: &[[f32; 3]]) -> f32 {
            let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
            let (a, b, c) = (sub(p[1], p[4]), sub(p[2], p[4]), sub(p[3], p[4]));
            a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0])
        }
        let mut source = THREE_D.to_owned();
        let mut signs = Vec::new();
        for _ in 0..2 {
            let raw = molfile(&source).unwrap();
            let model = parse("stereo.mol", &source).unwrap();
            let mut depiction = model.atoms.iter().map(|a| a.position).collect::<Vec<_>>();
            for (&(a, b), mark) in model
                .bonds
                .iter()
                .zip(&model.chemistry.as_ref().unwrap().bonds)
            {
                if matches!(mark, BondMark::Up | BondMark::Down) {
                    assert_eq!(a, 0);
                    depiction[b][2] = if *mark == BondMark::Up { 1. } else { -1. };
                }
            }
            let original = handedness(&raw.atoms.iter().map(|a| a.position).collect::<Vec<_>>());
            assert!(original * handedness(&depiction) > 0.1);
            signs.push(original.signum());
            let mut lines = source.lines().map(str::to_owned).collect::<Vec<_>>();
            for (line, atom) in lines[4..9].iter_mut().zip(&raw.atoms) {
                line.replace_range(20..30, &format!("{:10.4}", -atom.position[2]));
            }
            source = lines.join("\n");
        }
        assert_eq!(signs[0], -signs[1]);
    }

    #[test]
    fn native_ctfile_isolated_atom_layout_scales_past_999_and_keeps_its_upper_bound() {
        fn ions(n: usize) -> String {
            let mut source = format!("ions\nWisp                2D\n\n  0  0  0     0  0            999 V3000\nM  V30 BEGIN CTAB\nM  V30 COUNTS {n} 0 0 0 0\nM  V30 BEGIN ATOM\n");
            for i in 1..=n {
                source.push_str(&format!("M  V30 {i} Na 0 0 0 0 CHG=1\n"));
            }
            source.push_str("M  V30 END ATOM\nM  V30 END CTAB\nM  END\n");
            source
        }
        let model = parse("ions.mol", &ions(1000)).unwrap();
        assert!(model.chemistry.as_ref().unwrap().generated_layout);
        assert!(diagram::available(&model));
        assert_eq!(model.atoms.len(), 1000);
        assert!(model
            .spatial
            .as_ref()
            .unwrap()
            .atoms
            .iter()
            .all(|a| a.position == [0.; 3]));
        let large = parse("large.mol", &ions(diagram::MAX_ATOMS + 1)).unwrap();
        assert!(!large.chemistry.as_ref().unwrap().generated_layout);
        assert!(large.notices.contains(&Notice::DiagramUnavailable));
        assert_eq!(large.atoms.len(), diagram::MAX_ATOMS + 1);
        assert!(large.spatial.is_none());
    }

    #[test]
    fn native_ctfile_missing_coordinates_and_v3000_get_separate_2d_diagrams() {
        let mut lines: Vec<String> = THREE_D.lines().map(str::to_owned).collect();
        lines[1] = "Wisp                2D".into();
        for line in &mut lines[4..9] {
            line.replace_range(..30, "    0.0000    0.0000    0.0000");
        }
        let collapsed = lines.join("\n");
        let raw = molfile(&collapsed).unwrap();
        assert!(!diagram::available(&raw));
        let model = parse("missing.sdf", &collapsed).unwrap();
        assert!(diagram::available(&model));
        assert!(model.chemistry.as_ref().unwrap().generated_layout);
        assert_eq!(model.spatial.as_ref().unwrap().atoms, raw.atoms);
        let source = include_str!("../../tests/fixtures/molecules/acetate-v3000.mol")
            .replace("30 O 0.7 1.2 0", "30 O 0.7 1.2 1");
        let raw = molfile(&source).unwrap();
        let model = parse("acetate.sdf", &source).unwrap();
        assert!(model.chemistry.as_ref().unwrap().generated_layout);
        assert_eq!(model.spatial.as_ref().unwrap().atoms, raw.atoms);
        assert_eq!(model.spatial.as_ref().unwrap().orders, [1, 2, 1]);
        assert_eq!(
            model.chemistry.as_ref().unwrap().atoms[0].isotope,
            Some(13.)
        );
        assert_eq!(model.chemistry.as_ref().unwrap().atoms[3].charge, -1);
    }

    #[test]
    fn native_ctfile_never_relayouts_valid_2d_or_borrows_following_records() {
        let source = include_str!("../../tests/fixtures/molecules/labels-v2000.mol");
        assert_eq!(
            parse("labels.mol", source).unwrap(),
            molfile(source).unwrap()
        );
        let input = format!("{THREE_D}$$$$\n{}", "not a molecule".repeat(100_000));
        let model = parse("first.sdf", &input).unwrap();
        assert!(model.chemistry.as_ref().unwrap().generated_layout);
        assert_eq!(model.records, 2);
        assert_eq!(
            model.spatial.as_ref().unwrap().atoms,
            molfile(THREE_D).unwrap().atoms
        );
        assert_eq!(first_ctab(&input), Some(THREE_D));
        assert!(first_ctab(&format!("{}$$$$\n{THREE_D}", THREE_D.replace("M  END", ""))).is_none());
        let mut title = THREE_D.lines().collect::<Vec<_>>();
        title[0] = "M  END";
        let title = title.join("\r\n");
        assert_eq!(first_ctab(&title), Some(title.as_str()));
        assert!(
            parse("title.mol", &title)
                .unwrap()
                .chemistry
                .unwrap()
                .generated_layout
        );
    }

    #[test]
    fn native_ctfile_failed_generation_retains_original_coordinates_and_visible_notice() {
        // Pentavalent neutral carbon: structurally readable but invalid chemistry.
        let source = THREE_D.replace("  1  2  1  0", "  1  2  2  0");
        let original = molfile(&source).unwrap();
        let model = parse("invalid.mol", &source).unwrap();
        assert_eq!(model.atoms, original.atoms);
        assert_eq!(model.bonds, original.bonds);
        assert_eq!(model.orders, original.orders);
        assert!(model.spatial.is_none());
        assert!(!model.chemistry.as_ref().unwrap().generated_layout);
        assert!(model.notices.contains(&Notice::DiagramUnavailable));
        let source = THREE_D.replace(
            "Authored tetrahedron; the first atom is bonded to four distinct halogens.",
            &"x".repeat(512 * 1024),
        );
        assert!(first_ctab(&source).is_none());
        assert!(parse("large.mol", &source)
            .unwrap()
            .notices
            .contains(&Notice::DiagramUnavailable));
    }

    #[cfg(feature = "svg")]
    #[test]
    fn native_ctfile_diagram_and_original_space_share_native_rendering() {
        use crate::molecules::raster::{self, Camera, Style};
        let model = parse("stereo.mol", THREE_D).unwrap();
        assert_eq!(Style::initial(&model), Style::Diagram);
        let png = raster::render_png(&model, Camera::default(), Style::Diagram, 640, 480).unwrap();
        let spatial =
            raster::render_png(&model, Camera::default(), Style::BallAndStick, 640, 480).unwrap();
        assert_ne!(png, spatial);
        assert_eq!(image::load_from_memory(&png).unwrap().width(), 640);
        let isotope = parse("Cu.mol", &isotope_file("Cu", 1, "")).unwrap();
        assert!(diagram::svg(&isotope, Camera::default(), 300, 240)
            .unwrap()
            .contains(">64</text>"));
        if std::env::var_os("WISP_CTFILE_PREVIEW").is_some() {
            let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
            std::fs::write(target.join("native-ctfile-diagram.png"), png).unwrap();
            std::fs::write(target.join("native-ctfile-original.png"), spatial).unwrap();
        }
    }

    #[test]
    fn native_smiles_layout_distinguishes_enantiomers_without_dropping_source_labels() {
        let a = parse("a.smi", "N[C@@H](C)C(=O)O alanine\nCCO second").unwrap();
        let b = parse("b.smi", "N[C@H](C)C(=O)O").unwrap();
        let ac = a.chemistry.as_ref().unwrap();
        let bc = b.chemistry.as_ref().unwrap();
        assert!(ac.generated_layout && bc.generated_layout);
        assert!(ac.bonds.contains(&BondMark::Down));
        assert!(bc.bonds.contains(&BondMark::Up));
        assert_eq!(a.atoms, b.atoms);
        assert_eq!(a.bonds, b.bonds);
        assert_eq!(a.name.as_deref(), Some("alanine"));
        assert_eq!(a.records, 2);
        assert_eq!(ac.atoms[1].hydrogens, Some(1));
        assert!(!ac.notice_needed(Notice::Stereochemistry, true));
        assert!(ac.notice_needed(Notice::Stereochemistry, false));
        for (i, m) in ac.bonds.iter().enumerate() {
            if *m != BondMark::None {
                assert_eq!(a.bonds[i].0, 1);
            }
        }
    }

    #[test]
    fn native_smiles_layout_places_cis_and_trans_substituents_on_correct_sides() {
        fn side(m: &Structure, index: usize) -> f32 {
            let p = m.atoms[1].position;
            let q = m.atoms[2].position;
            let r = m.atoms[index].position;
            (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
        }
        for (source, sign) in [("F/C=C/F", -1.), ("F/C=C\\F", 1.)] {
            let m = parse("alkene.smi", source).unwrap();
            assert!(m.chemistry.as_ref().unwrap().generated_layout);
            assert!(side(&m, 0) * side(&m, 3) * sign > 0.1);
            assert!(!m.chemistry.as_ref().unwrap().undrawn_stereo);
        }
    }

    #[test]
    fn native_smiles_layout_keeps_fused_rings_and_explicit_hydrogen_atoms() {
        let m = parse("fused.smi", "c1ccc2ccccc2c1").unwrap();
        assert!(m.chemistry.as_ref().unwrap().generated_layout);
        assert_eq!((m.atoms.len(), m.bonds.len()), (10, 11));
        assert!(m.orders.iter().all(|v| *v == 4));
        for &(a, b) in &m.bonds {
            let (p, q) = (m.atoms[a].position, m.atoms[b].position);
            assert!(((p[0] - q[0]).hypot(p[1] - q[1]) - 1.5).abs() < 0.001);
        }
        let m = parse("isotope.smi", "[H][13C@](F)(Cl)Br labelled").unwrap();
        let c = m.chemistry.as_ref().unwrap();
        assert!(c.generated_layout);
        assert_eq!(m.atoms.len(), 5);
        assert_eq!(m.atoms[0].element, "H");
        assert_eq!(c.atoms[1].isotope, Some(13.));
        assert_eq!(c.atoms[1].hydrogens, Some(0));
    }

    #[test]
    fn native_smiles_layout_discloses_invalid_chemistry_and_unrendered_stereo() {
        for source in ["c", "C(C)(C)(C)(C)C", "[CH]", "[C]"] {
            let m = parse("invalid.smi", source).unwrap();
            let c = m.chemistry.as_ref().unwrap();
            assert!(!c.generated_layout);
            assert!(m.notices.contains(&Notice::ApproximateLayout));
            assert!(c.notice_needed(Notice::ApproximateLayout, true));
        }
        for source in [
            "S[As@TB1](F)(Cl)(Br)N",
            "C[C@](C)(F)F",
            "C/C",
            "F/C(F)=C/F",
            "F/C=C/F.C/C",
        ] {
            let m = parse("stereo.smi", source).unwrap();
            assert!(m.chemistry.as_ref().unwrap().undrawn_stereo);
        }
        assert!(parse("invalid.smi", "[Cgarbage]\nCCO second").is_none());
    }

    #[test]
    fn native_smiles_layout_preserves_representable_radical_electron_counts() {
        for (source, multiplicity) in [("[CH3]", 2), ("[CH2]", 3)] {
            let model = parse("radical.smi", source).unwrap();
            let c = model.chemistry.as_ref().unwrap();
            assert!(c.generated_layout);
            assert_eq!(c.atoms[0].radical, multiplicity);
            assert!(model.notices.contains(&Notice::ChemicalAnnotations));
            assert!(!c.notice_needed(Notice::ChemicalAnnotations, true));
        }
    }

    #[test]
    fn native_smiles_layout_never_partially_installs_a_different_or_invalid_graph() {
        let original = parse("a.smi", "CCO").unwrap();
        for mutation in 0..7 {
            let mut generated = original.clone();
            match mutation {
                0 => generated.atoms[0].element = "N".into(),
                1 => generated.atoms[0].position[0] = f32::NAN,
                2 => generated.bonds[0] = (0, 2),
                3 => generated.chemistry.as_mut().unwrap().atoms[0].charge = 1,
                4 => generated.chemistry.as_mut().unwrap().bonds.clear(),
                5 => generated.orders[0] = 2,
                _ => generated.atoms[0].position = generated.atoms[1].position,
            }
            let mut model = original.clone();
            assert!(install("CCO", &mut model, generated, 0).is_none());
            assert_eq!(model, original);
        }
        let mut model = original.clone();
        assert!(smiles(&"C".repeat(32769), &mut model).is_none());
        assert_eq!(model, original);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn native_smiles_layout_renders_stereo_with_existing_pan_zoom_pipeline() {
        use crate::molecules::{
            diagram,
            raster::{self, Camera, Style},
        };
        for (name, source) in [
            ("chiral-a", "N[C@@H](C)C(=O)O"),
            ("chiral-b", "N[C@H](C)C(=O)O"),
            ("cis", "F/C=C\\F"),
            ("trans", "F/C=C/F"),
        ] {
            let m = parse("stereo.smi", source).unwrap();
            let mut camera = Camera::default();
            assert_eq!(Style::initial(&m), Style::Diagram);
            let svg = diagram::svg(&m, camera, 640, 480).unwrap();
            camera.rotate(10., 20.);
            assert_eq!(diagram::svg(&m, camera, 640, 480).unwrap(), svg);
            let png = raster::render_png(&m, camera, Style::Diagram, 640, 480).unwrap();
            assert_eq!(image::load_from_memory(&png).unwrap().width(), 640);
            if std::env::var_os("WISP_STEREO_PREVIEW").is_some() {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("../../target/native-stereo-{name}.png"));
                std::fs::write(path, png).unwrap();
            }
        }
    }
}

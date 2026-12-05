//! Presentation labels for the shared native molecular geometry.
use crate::i18n::{fill, tr};
pub use wisp_app::molecules::*;

pub fn notice_text(notice: Notice) -> &'static str {
    match notice {
        Notice::ChemicalAnnotations => tr(
            "Some chemical labels or query annotations are not drawn; use Show as text for all details.",
        ),
        Notice::Stereochemistry => {
            tr("Some stereochemical information is not drawn; use Show as text for all details.")
        }
        Notice::ApproximateLayout => tr(
            "This is an approximate layout; native chemical validation or layout failed. Use Show as text to inspect the source.",
        ),
        Notice::DiagramUnavailable => tr(
            "A 2D chemical layout could not be generated; showing the file's original coordinates. Use Show as text for details.",
        ),
    }
}

pub fn diagram_note(structure: &Structure) -> String {
    let mut parts: Vec<String> = structure.name.iter().cloned().collect();
    if structure.records > 1 {
        parts.push(fill(tr("the first of {} molecules"), &[&structure.records]));
    }
    parts.push(fill(
        tr("{} atoms · {} bonds · 2D diagram · drag to pan · wheel to zoom"),
        &[&structure.atoms.len(), &structure.bonds.len()],
    ));
    parts.join(" · ")
}

pub fn hydrogen_note(structure: &Structure) -> String {
    let unresolved = structure
        .chemistry
        .as_ref()
        .map(|c| c.unresolved_hydrogens())
        .unwrap_or(0);
    if unresolved == 0 {
        tr("Hydrogen counts follow the source format's valence rules; explicit counts take priority.").into()
    } else {
        fill(
            tr(
                "{} atoms have unresolved hydrogen counts; their hydrogens are omitted. Use Show as text for details.",
            ),
            &[&unresolved],
        )
    }
}

pub fn diagram_details_note(structure: &Structure) -> String {
    let mut note = hydrogen_note(structure);
    if let Some(legend) = attachment_orders_note(structure) {
        note.push(' ');
        note.push_str(legend);
    }
    if let Some(legend) = attachment_points_note(structure) {
        note.push(' ');
        note.push_str(legend);
    }
    if let Some(legend) = link_nodes_note(structure) {
        note.push(' ');
        note.push_str(legend);
    }
    if let Some(legend) = multi_attachment_note(structure) {
        note.push(' ');
        note.push_str(legend);
    }
    if let Some(legend) = hydrogen_bond_note(structure) {
        note.push(' ');
        note.push_str(legend);
    }
    if let Some(legend) = query_bond_note(structure) {
        note.push(' ');
        note.push_str(legend);
    }
    if let Some(legend) = topology_note(structure) {
        note.push(' ');
        note.push_str(legend);
    }
    if structure
        .chemistry
        .as_ref()
        .is_some_and(|c| c.atoms.iter().any(|a| a.alias.is_some()))
    {
        note.push(' ');
        note.push_str(tr("Custom atom labels replace chemical symbols; use Show as text for the underlying chemical details."));
    }
    if structure.orders.contains(&chemistry::DATIVE) {
        note.push(' ');
        note.push_str(tr("Coordinate-bond arrows point from donor to acceptor."));
    }
    if let Some(chemistry) = structure
        .chemistry
        .as_ref()
        .filter(|c| !c.square_planar_centres.is_empty())
    {
        note.push(' ');
        note.push_str(&fill(tr("{} square-planar centres are shown by their ligand arrangement; wedges are not needed."), &[&chemistry.square_planar_centres.len()]));
    }
    if structure
        .chemistry
        .as_ref()
        .is_some_and(|c| !c.stereo_groups.is_empty())
    {
        note.push(' ');
        note.push_str(tr("Enhanced stereo: ABS specifies a configuration; AND is a mixture; OR is one unknown configuration. Numbers identify independent groups."));
    }
    if structure.spatial.is_some()
        && structure
            .chemistry
            .as_ref()
            .is_some_and(|c| c.generated_layout)
    {
        note.push(' ');
        note.push_str(tr(
            "Generated 2D layout; All atoms retains the file's original coordinates.",
        ));
    }
    note
}

pub fn cartoon_note(structure: &Structure) -> Option<String> {
    use polymer::{Secondary, SecondarySource};
    let polymer = structure.polymer.as_ref()?;
    let helices = polymer
        .residues
        .iter()
        .filter(|r| r.secondary == Secondary::Helix)
        .count();
    let sheets = polymer
        .residues
        .iter()
        .filter(|r| r.secondary == Secondary::Sheet)
        .count();
    let counts = fill(
        tr("{} residues · {} helix residues · {} sheet residues"),
        &[&polymer.residues.len(), &helices, &sheets],
    );
    let source = match polymer.source {
        SecondarySource::File => {
            tr("Secondary structure from file annotations; unassigned residues use a coil.")
        }
        SecondarySource::Estimated => tr(
            "Secondary structure estimated from backbone contacts; this is a display approximation.",
        ),
        SecondarySource::Unassigned => {
            tr("No secondary-structure assignment is available; showing the continuous backbone.")
        }
    };
    Some(format!("{counts} · {source}"))
}

fn attachment_orders_note(structure: &Structure) -> Option<&'static str> {
    structure.chemistry.as_ref().is_some_and(|c|!c.attachment_orders.is_empty()).then(|| tr("Rose AP labels or boxed numbers beside R-group bonds identify the member attachment site for each neighbour; they do not change bond order."))
}

fn attachment_points_note(structure: &Structure) -> Option<&'static str> {
    structure.chemistry.as_ref().is_some_and(|c| c.atoms.iter().any(|a| a.attachment_point.is_some())).then(|| tr("Rose AP labels or numbered circles mark R-group attachment sites (1, 2 or both); no atom or bond is added."))
}

fn link_nodes_note(structure: &Structure) -> Option<&'static str> {
    structure.chemistry.as_ref().is_some_and(|c| !c.link_nodes.is_empty()).then(|| tr("Purple brackets mark repeating link atoms; the range is the permitted number of copies. The preview shows one source copy, including its substituents."))
}

fn multi_attachment_note(structure: &Structure) -> Option<&'static str> {
    structure.chemistry.as_ref().is_some_and(|c| !c.attachments.is_empty()).then(|| tr("Endpoint guides: solid teal = ALL endpoints; dashed amber = ANY candidate endpoint. Guides annotate the source bond without adding chemical bonds."))
}

fn hydrogen_bond_note(structure: &Structure) -> Option<&'static str> {
    structure.orders.contains(&chemistry::HYDROGEN).then(|| {
        tr("Dotted blue bonds are hydrogen bonds; they do not contribute to covalent valence.")
    })
}

fn topology_note(structure: &Structure) -> Option<&'static str> {
    structure.chemistry.as_ref().is_some_and(|c| c.has_bond_topology())
        .then(|| tr("Hexagon: ring-bond constraint; linked circles: chain-bond constraint. These marks do not add bonds."))
}

fn query_bond_note(structure: &Structure) -> Option<&'static str> {
    structure.orders.iter().any(|o| chemistry::BondQuery::from_order(*o).is_some()).then(|| tr("Grey query bonds show single/double/aromatic alternatives; a fully dashed grey bond means any order."))
}

pub fn spatial_note(structure: &Structure) -> String {
    let (atoms, bonds) = structure.geometry();
    let mut parts: Vec<String> = structure.name.iter().cloned().collect();
    if structure.records > 1 {
        parts.push(fill(tr("the first of {} molecules"), &[&structure.records]));
    }
    parts.push(fill(
        tr("{} atoms · {} bonds · drag to rotate · wheel to zoom · Shift-drag to pan"),
        &[&atoms.len(), &bonds.len()],
    ));
    if let Some(legend) = link_nodes_note(structure) {
        parts.push(legend.into());
    }
    if let Some(legend) = attachment_points_note(structure) {
        parts.push(legend.into());
    }
    if let Some(legend) = attachment_orders_note(structure) {
        parts.push(legend.into());
    }
    if let Some(legend) = multi_attachment_note(structure) {
        parts.push(legend.into());
    }
    if let Some(legend) = hydrogen_bond_note(structure) {
        parts.push(legend.into());
    }
    if let Some(legend) = query_bond_note(structure) {
        parts.push(legend.into());
    }
    if let Some(legend) = topology_note(structure) {
        parts.push(legend.into());
    }
    parts.join(" · ")
}

/// The line over the drawing.
pub fn note(structure: &Structure) -> String {
    let chains = {
        let mut seen: Vec<&str> = structure
            .atoms
            .iter()
            .map(|atom| atom.chain.as_str())
            .collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    };
    let counts = if structure.trace {
        fill(
            tr("{} chains · {} residues traced · drag to turn"),
            &[&chains, &structure.atoms.len()],
        )
    } else if structure.total_atoms > structure.atoms.len() {
        fill(
            tr("The first {} of {} atoms · drag to turn"),
            &[&structure.atoms.len(), &structure.total_atoms],
        )
    } else {
        fill(
            tr("{} atoms · {} bonds · drag to turn"),
            &[&structure.atoms.len(), &structure.bonds.len()],
        )
    };
    let mut parts: Vec<String> = structure.name.iter().cloned().collect();
    if structure.records > 1 {
        parts.push(fill(tr("the first of {} molecules"), &[&structure.records]));
    }
    parts.push(counts);
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_structure_attachment_orders_explain_member_sites_in_both_views() {
        let source = include_str!(
            "../../../crates/wisp-app/tests/fixtures/molecules/attachment-orders-v3000.mol"
        );
        let m = parse("orders.mol", source).unwrap();
        let legend = attachment_orders_note(&m).unwrap();
        assert!(diagram_details_note(&m).contains(legend));
        assert!(spatial_note(&m).contains(legend));
        assert!(attachment_orders_note(&parse("plain.smi", "CCN").unwrap()).is_none());
    }
    #[test]
    fn native_structure_attachment_points_have_a_legend_in_both_views() {
        let source = include_str!(
            "../../../crates/wisp-app/tests/fixtures/molecules/attachment-points-v3000.mol"
        );
        let m = parse("sites.mol", source).unwrap();
        let legend = attachment_points_note(&m).unwrap();
        assert!(diagram_details_note(&m).contains(legend));
        assert!(spatial_note(&m).contains(legend));
        assert!(attachment_points_note(&parse("plain.smi", "CCN").unwrap()).is_none());
    }
    #[test]
    fn native_structure_link_nodes_have_a_repeat_legend_in_both_views() {
        let source =
            include_str!("../../../crates/wisp-app/tests/fixtures/molecules/link-nodes-v3000.mol");
        let m = parse("links.mol", source).unwrap();
        let legend = link_nodes_note(&m).unwrap();
        assert!(diagram_details_note(&m).contains(legend));
        assert!(spatial_note(&m).contains(legend));
        assert!(link_nodes_note(&parse("ordinary.smi", "CCN").unwrap()).is_none());
    }
    #[test]
    fn native_structure_multi_attachment_guides_have_a_legend_in_both_views() {
        let source = include_str!(
            "../../../crates/wisp-app/tests/fixtures/molecules/multi-attachment-v3000.mol"
        );
        let m = parse("multi.mol", source).unwrap();
        let legend = multi_attachment_note(&m).unwrap();
        assert!(diagram_details_note(&m).contains(legend));
        assert!(spatial_note(&m).contains(legend));
        assert!(multi_attachment_note(&parse("simple.smi", "CCN").unwrap()).is_none());
    }
    #[test]
    fn native_structure_hydrogen_bonds_have_a_non_covalent_legend_in_both_views() {
        let source = include_str!(
            "../../../crates/wisp-app/tests/fixtures/molecules/hydrogen-bonds-v3000.mol"
        );
        let m = parse("hydrogen-bonds.mol", source).unwrap();
        let legend = hydrogen_bond_note(&m).unwrap();
        assert!(diagram_details_note(&m).contains(legend));
        assert!(spatial_note(&m).contains(legend));
        assert!(hydrogen_bond_note(&parse("water.smi", "O").unwrap()).is_none());
        assert!(query_bond_note(&m).is_none());
    }
    #[test]
    fn native_structure_bond_topology_has_a_constraint_legend_in_both_views() {
        let source = include_str!(
            "../../../crates/wisp-app/tests/fixtures/molecules/bond-topology-v3000.mol"
        );
        let m = parse("topology.mol", source).unwrap();
        let legend = topology_note(&m).unwrap();
        assert!(diagram_details_note(&m).contains(legend));
        assert!(spatial_note(&m).contains(legend));
        assert!(topology_note(&parse("plain.smi", "C1CC1").unwrap()).is_none());
    }
    #[test]
    fn native_structure_query_bonds_have_a_legend_in_both_views() {
        let source =
            include_str!("../../../crates/wisp-app/tests/fixtures/molecules/query-bonds-v3000.mol");
        let m = parse("query.mol", source).unwrap();
        let legend = query_bond_note(&m).unwrap();
        assert!(diagram_details_note(&m).contains(legend));
        assert!(spatial_note(&m).contains(legend));
        assert!(query_bond_note(&parse("ordinary.smi", "CC").unwrap()).is_none());
    }
    #[test]
    fn native_structure_hydrogen_notes_distinguish_resolved_and_omitted_counts() {
        let resolved = parse("ethanol.smi", "CCO").unwrap();
        let unresolved = parse("aromatic.smi", "c").unwrap();
        assert_ne!(hydrogen_note(&resolved), hydrogen_note(&unresolved));
        assert!(hydrogen_note(&unresolved).contains("1"));
        assert_eq!(
            hydrogen_note(&resolved),
            hydrogen_note(&parse("explicit.smi", "[CH3][CH2][OH]").unwrap())
        );
    }
    #[test]
    fn native_structure_diagram_caption_retains_identity_and_record_count() {
        let m = parse("labels.smi", "[Na+].[Cl-] salt\nCCO other").unwrap();
        let text = diagram_note(&m);
        assert!(text.contains("salt") && text.contains("2") && text.contains("0"));
        assert_ne!(text, spatial_note(&m));
    }
    #[test]
    fn native_structure_cartoon_labels_report_counts_and_assignment_source() {
        let source = include_str!("../../../crates/wisp-app/tests/fixtures/molecules/cartoon.pdb");
        let mut model = parse("cartoon.pdb", source).unwrap();
        let file_note = cartoon_note(&model).unwrap();
        assert!(file_note.contains("22") && file_note.contains("8"));
        model.polymer.as_mut().unwrap().source = polymer::SecondarySource::Estimated;
        let estimated = cartoon_note(&model).unwrap();
        assert_ne!(file_note, estimated);
        model.polymer.as_mut().unwrap().source = polymer::SecondarySource::Unassigned;
        assert_ne!(cartoon_note(&model).unwrap(), estimated);
        assert!(cartoon_note(&parse("ethanol.smi", "CCO").unwrap()).is_none());
    }
    #[test]
    fn native_structure_notes_keep_record_identity_and_full_atom_count() {
        let mut model = parse("models.smi", "CCO ethanol\nC methane").unwrap();
        let note = spatial_note(&model);
        assert!(note.contains("ethanol") && note.contains("2") && note.contains("3"));
        let atoms = model.atoms.clone();
        model.spatial = Some(Geometry {
            orders: model.orders.clone(),
            atoms,
            bonds: model.bonds.clone(),
        });
        model.atoms.truncate(1);
        model.trace = true;
        assert!(spatial_note(&model).contains("3"));
        assert_eq!(model.geometry().0.len(), 3);
    }

    #[test]
    fn native_structure_preview_notices_have_distinct_translatable_text() {
        let chemistry = notice_text(Notice::ChemicalAnnotations);
        let stereo = notice_text(Notice::Stereochemistry);
        assert!(!chemistry.is_empty() && !stereo.is_empty());
        assert_ne!(chemistry, stereo);
        let layout = notice_text(Notice::ApproximateLayout);
        assert!(!layout.is_empty());
        assert_ne!(layout, chemistry);
        assert_ne!(layout, stereo);
        let unavailable = notice_text(Notice::DiagramUnavailable);
        assert!(!unavailable.is_empty());
        assert_ne!(unavailable, layout);
        assert_ne!(unavailable, stereo);
    }
}

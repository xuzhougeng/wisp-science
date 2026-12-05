//! Chemical labels are separate from coordinates: spatial views must not imply
//! that colours and spheres encode charge, isotope or stereochemistry.
use super::{Notice, Structure};
mod attachment_orders;
mod attachments;
mod hydrogens;
mod link_nodes;
mod numbers;
pub use attachment_orders::AttachmentOrder;
pub use attachments::{AttachmentMode, MultiAttachment};
pub use link_nodes::LinkNode;

/// CTfile type 9: the first endpoint donates to the second. Its valence
/// contribution is zero at the donor and one at the acceptor.
pub const DATIVE: u8 = 9;
/// V3000 type 10: a noncovalent hydrogen bond, zero valence at both ends.
pub const HYDROGEN: u8 = 10;

/// R-group member attachment sites, independent of atom identity and bonds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentPoint {
    First,
    Second,
    Both,
}
impl AttachmentPoint {
    pub(super) fn from_v3000(value: i32) -> Option<Option<Self>> {
        Some(match value {
            0 => None,
            1 => Some(Self::First),
            2 => Some(Self::Second),
            -1 => Some(Self::Both),
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::First => "AP1",
            Self::Second => "AP2",
            Self::Both => "AP1,2",
        }
    }
    /// Numbered, screen-facing circles for the native depth renderer.
    pub(super) fn outlines(self) -> Vec<Vec<[f32; 2]>> {
        let sites: &[u8] = match self {
            Self::First => &[1],
            Self::Second => &[2],
            Self::Both => &[1, 2],
        };
        let mut out = Vec::new();
        for (i, site) in sites.iter().enumerate() {
            let x = (i as f32 - (sites.len() - 1) as f32 / 2.) * 1.7;
            out.push(
                (0..=24)
                    .map(|n| {
                        let angle = n as f32 * std::f32::consts::TAU / 24.;
                        [x + angle.cos() * 0.7, angle.sin() * 0.7]
                    })
                    .collect(),
            );
            out.push(if *site == 1 {
                vec![[x - 0.15, -0.2], [x, -0.35], [x, 0.35]]
            } else {
                vec![
                    [x - 0.25, -0.35],
                    [x + 0.25, -0.35],
                    [x + 0.25, 0.],
                    [x - 0.25, 0.],
                    [x - 0.25, 0.35],
                    [x + 0.25, 0.35],
                ]
            });
        }
        out
    }
}

/// Source display choices; the supported hydrogen options share a dotted view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BondDisplay {
    #[default]
    Default,
    Hydrogen1,
    Hydrogen2,
}
impl BondDisplay {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_uppercase().as_str() {
            "HBOND1" => Some(Self::Hydrogen1),
            "HBOND2" => Some(Self::Hydrogen2),
            _ => None,
        }
    }
}

/// A source query constraint, not ring membership inferred from the graph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BondTopology {
    #[default]
    Any,
    Ring,
    Chain,
}
impl BondTopology {
    pub(super) fn from_code(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Any),
            1 => Some(Self::Ring),
            2 => Some(Self::Chain),
            _ => None,
        }
    }
    /// Closed, bounded screen-facing outlines: hexagon / linked circles.
    pub(super) fn outlines(self) -> Vec<Vec<[f32; 2]>> {
        let polygon = |sides: usize, centre: f32, radius: f32| {
            (0..=sides)
                .map(|i| {
                    let angle = i as f32 * std::f32::consts::TAU / sides as f32;
                    [centre + radius * angle.cos(), radius * angle.sin()]
                })
                .collect()
        };
        match self {
            Self::Any => Vec::new(),
            Self::Ring => vec![polygon(6, 0., 1.)],
            Self::Chain => vec![polygon(16, -0.65, 0.65), polygon(16, 0.65, 0.65)],
        }
    }
}

/// CTfile bond predicates; none has a single concrete valence contribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BondQuery {
    SingleOrDouble,
    SingleOrAromatic,
    DoubleOrAromatic,
    Any,
}
impl BondQuery {
    pub fn from_order(order: u8) -> Option<Self> {
        Some(match order {
            5 => Self::SingleOrDouble,
            6 => Self::SingleOrAromatic,
            7 => Self::DoubleOrAromatic,
            8 => Self::Any,
            _ => return None,
        })
    }
    /// Along-bond fractions, perpendicular offset in half-gaps, and dash flag.
    /// Both native views use the same half-single/half-double/aromatic symbols.
    pub(super) fn strokes(self) -> &'static [(f32, f32, f32, bool)] {
        match self {
            Self::SingleOrDouble => &[
                (0., 0.5, 0., false),
                (0.5, 1., 1., false),
                (0.5, 1., -1., false),
            ],
            Self::SingleOrAromatic => &[
                (0., 0.5, 0., false),
                (0.5, 1., 1., false),
                (0.5, 1., -1., true),
            ],
            Self::DoubleOrAromatic => &[
                (0., 1., 1., false),
                (0., 0.5, -1., false),
                (0.5, 1., -1., true),
            ],
            Self::Any => &[(0., 1., 0., true)],
        }
    }
}
/// Bounded source text; never interpreted as HTML or a chemical element.
pub const MAX_ATOM_TEXT_BYTES: usize = 256;
pub(super) fn valid_atom_text(text: &str) -> bool {
    text.len() <= MAX_ATOM_TEXT_BYTES && !text.chars().any(char::is_control)
}

/// SMILES source class and permutation, before native stereo perception.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomStereo {
    Tetrahedral(u8),
    Allene(u8),
    SquarePlanar(u8),
    TrigonalBipyramidal(u8),
    Octahedral(u8),
}

/// CTfile query symbols, distinct from an elemental identity or a display alias.
/// R is the unnumbered unspecified atom, not an R-group definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomQuery {
    Any,
    NonHydrogen,
    Hetero,
    UnspecifiedR,
    RGroup,
    ElementList,
}
impl AtomQuery {
    pub(super) fn from_symbol(symbol: &str) -> Option<Self> {
        Some(match symbol {
            "*" => Self::Any,
            // The native V3000 writer may spell these as quoted NOT lists.
            // Only the exact equivalent predicates are accepted here.
            "A" | "NOT [H]" => Self::NonHydrogen,
            "Q" | "NOT [C,H]" | "NOT [H,C]" => Self::Hetero,
            "R" => Self::UnspecifiedR,
            "R#" => Self::RGroup,
            "L" => Self::ElementList,
            _ if rgroup_number(symbol).is_some() => Self::RGroup,
            _ => return None,
        })
    }
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Any => "*",
            Self::NonHydrogen => "A",
            Self::Hetero => "Q",
            Self::UnspecifiedR => "R",
            Self::RGroup => "R#",
            Self::ElementList => "L",
        }
    }
    #[cfg(feature = "native-chemistry")]
    pub(super) fn unrestricted(self) -> bool {
        matches!(self, Self::Any | Self::UnspecifiedR)
    }
}

/// Element membership is a query, never a concrete element or isotope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtomList {
    pub elements: Vec<u8>,
    pub exclude: bool,
}
impl AtomList {
    pub(super) fn parse(symbol: &str) -> Option<Self> {
        if symbol.len() > MAX_ATOM_TEXT_BYTES {
            return None;
        }
        let (exclude, symbol) = symbol
            .strip_prefix("NOT")
            .map_or((false, symbol), |s| (true, s.trim_start()));
        let elements = symbol
            .strip_prefix('[')?
            .strip_suffix(']')?
            .split(',')
            .map(|s| element_number(s.trim()))
            .collect::<Option<Vec<_>>>()?;
        let list = Self { elements, exclude };
        list.valid().then_some(list)
    }
    pub(super) fn valid(&self) -> bool {
        !self.elements.is_empty()
            && self.elements.len() <= 64
            && self.elements.iter().all(|n| (1..=118).contains(n))
            && self.text().len() <= MAX_ATOM_TEXT_BYTES
    }
    pub(super) fn text(&self) -> String {
        format!(
            "{}[{}]",
            if self.exclude { "NOT " } else { "" },
            self.elements
                .iter()
                .filter_map(|n| element_symbol(*n))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    #[cfg(feature = "native-chemistry")]
    pub(super) fn equivalent(&self, other: &Self) -> bool {
        self.exclude == other.exclude
            && self.elements.iter().all(|n| other.elements.contains(n))
            && other.elements.iter().all(|n| self.elements.contains(n))
    }
}

pub(super) fn rgroup_number(symbol: &str) -> Option<u32> {
    let number = symbol.strip_prefix('R')?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| number.parse::<u32>().ok())
        .flatten()
        .filter(|n| *n > 0)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Label {
    pub query: Option<AtomQuery>,
    pub atom_list: Option<AtomList>,
    /// R-group usage labels, not isotope masses or expanded substituents.
    pub r_groups: Vec<u32>,
    pub attachment_point: Option<AttachmentPoint>,
    pub isotope: Option<f32>,
    /// Old CTfile relative isotope field, when no absolute M ISO is supplied.
    pub mass_difference: i8,
    pub charge: i8,
    /// SMILES bracket hydrogen count, not CTfile's query HCOUNT.
    pub hydrogens: Option<u8>,
    /// Computed separately; an explicit zero in a SMILES bracket takes priority.
    pub inferred_hydrogens: Option<u8>,
    /// Explicit total CTfile valence; zero means no implicit H, not a default.
    pub valence: Option<u8>,
    pub hydrogen_query: bool,
    pub aromatic: bool,
    /// CTfile multiplicity: 0 absent, 1 singlet, 2 doublet, 3 triplet.
    pub radical: u8,
    pub mapping: u32,
    pub stereo: Option<AtomStereo>,
    /// Display alias replaces the whole chemical label, not the element identity.
    pub alias: Option<String>,
    /// CX atom value is metadata; the legacy default viewer does not draw it.
    pub value: Option<String>,
    /// V2000 A-record metadata; unlike CX aliases, the legacy default drawing
    /// does not use this property to replace the chemical label.
    pub ctfile_alias: Option<String>,
}
impl Label {
    pub(super) fn valid_atom_list(&self) -> bool {
        match (&self.atom_list, self.query) {
            (Some(list), Some(AtomQuery::ElementList)) => list.valid(),
            (None, Some(AtomQuery::ElementList)) | (Some(_), _) => false,
            (None, _) => true,
        }
    }
    #[cfg(feature = "native-chemistry")]
    pub(super) fn element_query(&self) -> Option<AtomList> {
        match self.query? {
            AtomQuery::NonHydrogen => Some(AtomList {
                elements: vec![1],
                exclude: true,
            }),
            AtomQuery::Hetero => Some(AtomList {
                elements: vec![6, 1],
                exclude: true,
            }),
            AtomQuery::ElementList => self.atom_list.clone(),
            _ => None,
        }
    }
    pub(super) fn valid_r_groups(&self) -> bool {
        self.r_groups.len() <= 64
            && (self.r_groups.is_empty() || self.query == Some(AtomQuery::RGroup))
            && self.r_groups.iter().all(|n| *n > 0)
            && self
                .r_groups
                .iter()
                .map(|n| n.to_string().len() + 2)
                .sum::<usize>()
                <= MAX_ATOM_TEXT_BYTES
    }
    pub fn displayed_hydrogens(&self) -> Option<u8> {
        self.hydrogens.or(self.inferred_hydrogens)
    }
    fn has_annotation(&self) -> bool {
        self.query.is_some()
            || self.isotope.is_some()
            || self.mass_difference != 0
            || self.charge != 0
            || self.hydrogens.is_some()
            || self.inferred_hydrogens.is_some_and(|h| h > 0)
            || self.valence.is_some()
            || self.hydrogen_query
            || self.radical != 0
            || self.mapping != 0
            || self.alias.is_some()
            || self.value.is_some()
            || self.ctfile_alias.is_some()
            || self.attachment_point.is_some()
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Convention {
    #[default]
    Unspecified,
    Smiles,
    Ctfile,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BondMark {
    #[default]
    None,
    Up,
    Down,
    Either,
    Crossed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StereoKind {
    Absolute,
    And,
    Or,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StereoGroup {
    pub kind: StereoKind,
    /// Source group number; ABS has no number and uses zero.
    pub number: u32,
    /// Zero-based source atom indices, independent of CTfile atom IDs.
    pub atoms: Vec<usize>,
}
impl StereoGroup {
    pub fn label(&self) -> String {
        match self.kind {
            StereoKind::Absolute => "ABS".into(),
            StereoKind::And => format!("AND{}", self.number),
            StereoKind::Or => format!("OR{}", self.number),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chemistry {
    pub convention: Convention,
    /// Native chemistry generated this layout and its directed marks.
    pub generated_layout: bool,
    pub atoms: Vec<Label>,
    /// Directed from the first endpoint (the narrow end of a wedge).
    pub bonds: Vec<BondMark>,
    /// Empty means unconstrained; otherwise one entry per source bond.
    pub bond_topology: Vec<BondTopology>,
    /// Empty means default display; otherwise one option per source bond.
    /// HBOND1/HBOND2 retain source metadata and share the dotted depiction.
    pub bond_display: Vec<BondDisplay>,
    /// Sparse and sorted by bond row; never expanded into definite graph edges.
    pub attachments: Vec<MultiAttachment>,
    /// Explicit member-site mappings, sorted by R-group usage atom.
    pub attachment_orders: Vec<AttachmentOrder>,
    /// Sorted by the repeated source atom; the graph contains one copy only.
    pub link_nodes: Vec<LinkNode>,
    pub stereo_groups: Vec<StereoGroup>,
    /// Source centres whose complete square-planar ligand arrangement passed
    /// native perception and pairwise 2D angle checks.
    pub square_planar_centres: Vec<usize>,
    pub undrawn_labels: bool,
    pub undrawn_stereo: bool,
    /// Recomputed when native layout supplies directed marks for group members.
    pub undrawn_group_stereo: bool,
}
impl Chemistry {
    pub(super) fn add_attachment_order(&mut self, mut order: AttachmentOrder) -> Option<()> {
        if self.attachment_orders.len() >= AttachmentOrder::MAX_GROUPS {
            return None;
        }
        let at = self
            .attachment_orders
            .binary_search_by_key(&order.atom, |g| g.atom)
            .err()?;
        order.sites.sort_unstable();
        self.attachment_orders.insert(at, order);
        Some(())
    }
    pub(super) fn valid_attachment_orders(&self, atoms: usize, bonds: &[(usize, usize)]) -> bool {
        self.atoms.len() == atoms
            && AttachmentOrder::valid_all(&self.attachment_orders, &self.atoms, bonds)
    }
    pub(super) fn valid_attachment_points(&self, atoms: usize) -> bool {
        self.atoms.len() == atoms
            && self
                .atoms
                .iter()
                .filter(|a| a.attachment_point.is_some())
                .count()
                <= 128
    }
    pub(super) fn add_link_node(&mut self, node: LinkNode) -> Option<()> {
        if self.link_nodes.len() >= LinkNode::MAX_NODES {
            return None;
        }
        let at = self
            .link_nodes
            .binary_search_by_key(&node.atom, |n| n.atom)
            .err()?;
        self.link_nodes.insert(at, node);
        Some(())
    }
    pub(super) fn valid_link_nodes(&self, atoms: usize, bonds: &[(usize, usize)]) -> bool {
        LinkNode::valid_all(&self.link_nodes, atoms, bonds, &self.atoms)
    }
    pub(super) fn valid_attachments(&self, atoms: usize, bonds: usize) -> bool {
        MultiAttachment::valid_all(&self.attachments, atoms, bonds)
            && self
                .attachments
                .iter()
                .all(|a| self.bonds.get(a.bond) == Some(&BondMark::None))
    }
    pub fn attachment(&self, bond: usize) -> Option<&MultiAttachment> {
        self.attachments
            .binary_search_by_key(&bond, |a| a.bond)
            .ok()
            .map(|i| &self.attachments[i])
    }
    pub(super) fn valid_bond_display(&self, orders: &[u8]) -> bool {
        self.bond_display.is_empty()
            || (self.bond_display.len() == orders.len()
                && self
                    .bond_display
                    .iter()
                    .zip(orders)
                    .all(|(display, order)| *display == BondDisplay::Default || *order == HYDROGEN))
    }
    #[cfg(feature = "native-chemistry")]
    pub(super) fn display(&self, index: usize) -> BondDisplay {
        self.bond_display.get(index).copied().unwrap_or_default()
    }
    pub fn has_bond_topology(&self) -> bool {
        self.bond_topology.iter().any(|t| *t != BondTopology::Any)
    }
    pub(super) fn valid_bond_topology(&self, count: usize) -> bool {
        self.bond_topology.is_empty() || self.bond_topology.len() == count
    }
    pub(super) fn topology(&self, index: usize) -> BondTopology {
        self.bond_topology.get(index).copied().unwrap_or_default()
    }
    pub(super) fn group_centres_missing(&self, bonds: &[(usize, usize)]) -> bool {
        let mut depicted = vec![false; self.atoms.len()];
        for (&(from, _), mark) in bonds.iter().zip(&self.bonds) {
            if matches!(mark, BondMark::Up | BondMark::Down) {
                if let Some(slot) = depicted.get_mut(from) {
                    *slot = true;
                }
            }
        }
        self.stereo_groups
            .iter()
            .flat_map(|g| &g.atoms)
            .any(|index| !depicted.get(*index).copied().unwrap_or(false))
    }
    /// One atom cannot belong to different stereo groups. Repeated records of
    /// the same source group may extend it, but never duplicate a member.
    pub(super) fn add_stereo_group(&mut self, mut group: StereoGroup) -> Option<()> {
        if group.atoms.is_empty()
            || group.atoms.len() > self.atoms.len()
            || group.atoms.len()
                + self
                    .stereo_groups
                    .iter()
                    .map(|g| g.atoms.len())
                    .sum::<usize>()
                > super::diagram::MAX_ATOMS
            || (group.kind == StereoKind::Absolute && group.number != 0)
        {
            return None;
        }
        group.atoms.sort_unstable();
        if group.atoms.last().is_some_and(|i| *i >= self.atoms.len())
            || group.atoms.windows(2).any(|a| a[0] == a[1])
            || self
                .stereo_groups
                .iter()
                .any(|g| g.atoms.iter().any(|a| group.atoms.binary_search(a).is_ok()))
        {
            return None;
        }
        if let Some(existing) = self
            .stereo_groups
            .iter_mut()
            .find(|g| g.kind == group.kind && g.number == group.number)
        {
            existing.atoms.extend(group.atoms);
            existing.atoms.sort_unstable();
        } else {
            self.stereo_groups.push(group);
        }
        Some(())
    }

    /// Also validates externally constructed renderer inputs before indexing.
    pub(super) fn stereo_atom_labels(&self) -> Option<Vec<Option<String>>> {
        let mut labels = vec![None; self.atoms.len()];
        if self.stereo_groups.len() > self.atoms.len() {
            return None;
        }
        for group in &self.stereo_groups {
            if group.atoms.is_empty() || (group.kind == StereoKind::Absolute && group.number != 0) {
                return None;
            }
            let label = group.label();
            for index in &group.atoms {
                let slot = labels.get_mut(*index)?;
                if slot.is_some() {
                    return None;
                }
                *slot = Some(label.clone());
            }
        }
        Some(labels)
    }

    pub(super) fn finish(mut self, model: &mut Structure) {
        hydrogens::infer(&mut self, model);
        self.undrawn_group_stereo = self.group_centres_missing(&model.bonds);
        if self.undrawn_labels
            || !self.attachment_orders.is_empty()
            || !self.link_nodes.is_empty()
            || self.has_bond_topology()
            || self.unresolved_hydrogens() > 0
            || model
                .orders
                .iter()
                .any(|o| BondQuery::from_order(*o).is_some())
            || self.atoms.iter().any(Label::has_annotation)
            || model.atoms.iter().any(|a| a.element == "*")
        {
            if !model.notices.contains(&Notice::ChemicalAnnotations) {
                model.notices.push(Notice::ChemicalAnnotations);
            }
        }
        if self.undrawn_stereo
            || !self.stereo_groups.is_empty()
            || self.bonds.iter().any(|b| *b != BondMark::None)
        {
            if !model.notices.contains(&Notice::Stereochemistry) {
                model.notices.push(Notice::Stereochemistry);
            }
        }
        model.notices.sort_unstable();
        model.chemistry = Some(self);
    }
    pub fn unresolved_hydrogens(&self) -> usize {
        self.atoms
            .iter()
            .filter(|a| a.displayed_hydrogens().is_none())
            .count()
    }
    pub fn notice_needed(&self, notice: Notice, diagram: bool) -> bool {
        !diagram
            || match notice {
                Notice::ChemicalAnnotations => {
                    self.undrawn_labels
                        || self
                            .atoms
                            .iter()
                            .any(|a| a.ctfile_alias.is_some() || a.value.is_some())
                        || self.unresolved_hydrogens() > 0
                        || self
                            .atoms
                            .iter()
                            .any(|a| a.mass_difference != 0 && a.isotope.is_none())
                }
                Notice::Stereochemistry => self.undrawn_stereo || self.undrawn_group_stereo,
                Notice::ApproximateLayout => true,
                Notice::DiagramUnavailable => true,
            }
    }
}

/// Canonical chemical symbols; D/T are handled by the format reader as isotopes.
pub(super) fn element(text: &str) -> Option<String> {
    ELEMENTS
        .split_whitespace()
        .find(|e| e.eq_ignore_ascii_case(text))
        .map(str::to_owned)
}
pub(super) fn element_number(text: &str) -> Option<u8> {
    ELEMENTS
        .split_whitespace()
        .position(|s| s.eq_ignore_ascii_case(text))
        .map(|i| (i + 1) as u8)
}
pub(super) fn element_symbol(number: u8) -> Option<&'static str> {
    ELEMENTS
        .split_whitespace()
        .nth(number.checked_sub(1)? as usize)
}
const ELEMENTS: &str = "H He Li Be B C N O F Ne Na Mg Al Si P S Cl Ar K Ca Sc Ti V Cr Mn Fe Co Ni Cu Zn Ga Ge As Se Br Kr Rb Sr Y Zr Nb Mo Tc Ru Rh Pd Ag Cd In Sn Sb Te I Xe Cs Ba La Ce Pr Nd Pm Sm Eu Gd Tb Dy Ho Er Tm Yb Lu Hf Ta W Re Os Ir Pt Au Hg Tl Pb Bi Po At Rn Fr Ra Ac Th Pa U Np Pu Am Cm Bk Cf Es Fm Md No Lr Rf Db Sg Bh Hs Mt Ds Rg Cn Nh Fl Mc Lv Ts Og";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enhanced_stereo_members_are_bounded_across_all_collections() {
        let limit = super::super::diagram::MAX_ATOMS;
        let mut chemistry = Chemistry {
            atoms: vec![Label::default(); limit + 1],
            ..Default::default()
        };
        assert!(chemistry
            .add_stereo_group(StereoGroup {
                kind: StereoKind::And,
                number: 1,
                atoms: (0..limit).collect()
            })
            .is_some());
        assert!(chemistry
            .add_stereo_group(StereoGroup {
                kind: StereoKind::Or,
                number: 2,
                atoms: vec![limit]
            })
            .is_none());
        assert_eq!(chemistry.stereo_groups.len(), 1);
    }
}

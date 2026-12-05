//! Host-independent molecular file parsing and native geometry.
//! A molecule's diagram (MOL, SDF, MOL2, crystal CIF or flat SMILES) and a
//! polymer's backbone are retained beside its complete first-model coordinates.
//! The pure depth renderer is shared by native clients; no browser or IO is used.
pub mod chemistry;
mod cif;
pub mod diagram;
#[cfg(feature = "native-chemistry")]
mod native_chemistry;
pub mod polymer;
pub mod raster;
mod smiles;
mod v2000;
mod v3000;

/// Larger models are refused before distance-based bond inference.
pub const MAX_ATOMS: usize = 50_000;
pub const MAX_SPATIAL_ATOMS: usize = 50_000;

/// Original coordinates and bond orders retained for spatial rendering.
/// A generated chemical diagram or polymer trace is a separate view.
#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    pub atoms: Vec<Atom>,
    pub bonds: Vec<(usize, usize)>,
    pub orders: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Atom {
    pub element: String,
    pub position: [f32; 3],
    /// The chain a residue's atom belongs to; empty for a small molecule.
    pub chain: String,
}

/// Chemical information present in the source but not shown by the spatial
/// preview. Keep this visible rather than suggesting the drawing is a complete
/// chemical depiction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Notice {
    ChemicalAnnotations,
    Stereochemistry,
    /// The native chemistry engine could not validate and lay out this graph.
    ApproximateLayout,
    DiagramUnavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Structure {
    pub atoms: Vec<Atom>,
    /// Pairs of atom indexes.
    pub bonds: Vec<(usize, usize)>,
    /// CTfile bond type: 1..=4 ordinary/aromatic, 5..=8 alternatives (see
    /// chemistry::BondQuery), 9 (dative, donor to acceptor), or 10 (hydrogen).
    pub orders: Vec<u8>,
    /// Drawn as a chain trace rather than as atoms and bonds.
    pub trace: bool,
    /// All atoms in the selected model, including those outside its backbone.
    pub total_atoms: usize,
    /// What the file calls the molecule.
    pub name: Option<String>,
    /// Molecules in the file; the first is drawn.
    pub records: usize,
    pub spatial: Option<Geometry>,
    pub notices: Vec<Notice>,
    pub polymer: Option<polymer::Polymer>,
    pub chemistry: Option<chemistry::Chemistry>,
}

impl Structure {
    pub fn geometry(&self) -> (&[Atom], &[(usize, usize)]) {
        self.spatial
            .as_ref()
            .map(|g| (g.atoms.as_slice(), g.bonds.as_slice()))
            .unwrap_or((&self.atoms, &self.bonds))
    }
    /// Atoms and single bonds, one molecule, no name.
    fn plain(
        atoms: Vec<Atom>,
        bonds: Vec<(usize, usize)>,
        trace: bool,
        total_atoms: usize,
    ) -> Self {
        Self {
            orders: vec![1; bonds.len()],
            atoms,
            bonds,
            trace,
            total_atoms,
            name: None,
            records: 1,
            spatial: None,
            notices: Vec::new(),
            polymer: None,
            chemistry: None,
        }
    }
}

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, kind)| kind.to_ascii_lowercase())
        .unwrap_or_default()
}

/// The molecule or structure in `text` (by the file's kind: MOL, SDF,
/// MOL2, PDB, CIF or SMILES, as the WebView's `file_kind` names them), or
/// `None` when it cannot be read.
pub fn parse(path: &str, text: &str) -> Option<Structure> {
    if text.len() > 32 * 1024 * 1024 {
        return None;
    }
    let read = match extension(path).as_str() {
        "sdf" | "mol" => molfile(text),
        "mol2" => mol2(text),
        "pdb" => pdb(text),
        "cif" | "mmcif" => cif(text),
        "smi" | "smiles" => smiles::parse(text),
        _ => None,
    }?;
    let valid = |atoms: &[Atom]| {
        !atoms.is_empty()
            && atoms.len() <= MAX_SPATIAL_ATOMS
            && atoms.iter().all(|a| {
                a.position
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= 1_000_000.)
            })
    };
    if !valid(&read.atoms) || read.spatial.as_ref().is_some_and(|g| !valid(&g.atoms)) {
        return None;
    }
    #[cfg(feature = "native-chemistry")]
    let read = {
        let mut model = read;
        if matches!(extension(path).as_str(), "mol" | "sdf") {
            native_chemistry::ctfile(text, &mut model);
        }
        model
    };
    Some(read)
}

fn field(line: &str, range: std::ops::Range<usize>) -> &str {
    line.get(range.start.min(line.len())..range.end.min(line.len()))
        .unwrap_or_default()
        .trim()
}

/// Count nonempty SD records, including a final record without its separator.
fn sdf_records(text: &str) -> usize {
    let (mut count, mut content) = (0, false);
    for line in text.lines() {
        if line.trim() == "$$$$" {
            count += usize::from(content);
            content = false;
        } else {
            content |= !line.trim().is_empty();
        }
    }
    (count + usize::from(content)).max(1)
}

/// The first record of an MDL molfile or SD file (V2000 or V3000).
fn molfile(text: &str) -> Option<Structure> {
    let mut header = text.lines();
    let name = header.next()?.trim();
    header.next()?;
    header.next()?;
    let counts = header.next()?;
    if counts.to_ascii_uppercase().contains("V3000") {
        let mut read = v3000::read(header)?;
        read.name = (!name.is_empty()).then(|| name.to_owned());
        read.records = sdf_records(text);
        return Some(read);
    }
    let mut read = v2000::read(counts, header)?;
    read.name = (!name.is_empty()).then(|| name.to_owned());
    read.records = sdf_records(text);
    Some(read)
}

/// The first molecule of a Tripos MOL2 file, with record-local atom ids.
fn mol2(text: &str) -> Option<Structure> {
    let records = text
        .lines()
        .filter(|line| line.trim() == "@<TRIPOS>MOLECULE")
        .count()
        .max(1);
    let mut first_record = false;
    let mut take_name = false;
    let mut name = None;
    let mut section = "";
    let mut atoms = Vec::new();
    let mut ids = std::collections::HashMap::new();
    let mut bonds = Vec::new();
    let mut orders = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line == "@<TRIPOS>MOLECULE" {
            if first_record {
                break;
            }
            first_record = true;
            take_name = true;
            section = "";
            continue;
        }
        if let Some(name) = line.strip_prefix("@<TRIPOS>") {
            take_name = false;
            section = match name {
                "ATOM" => "atom",
                "BOND" => "bond",
                _ => "",
            };
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if take_name {
            name = (!line.is_empty()).then(|| line.to_owned());
            take_name = false;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        match section {
            "atom" => {
                if parts.len() < 6 || atoms.len() >= MAX_SPATIAL_ATOMS || ids.contains_key(parts[0])
                {
                    return None;
                }
                let number = |at: usize| parts[at].parse::<f32>().ok();
                let (x, y, z) = (number(2)?, number(3)?, number(4)?);
                // "C.ar" is an aromatic carbon.
                let element = parts[5].split('.').next().unwrap_or_default();
                ids.insert(parts[0].to_owned(), atoms.len());
                atoms.push(Atom {
                    element: element.to_owned(),
                    position: [x, y, z],
                    chain: String::new(),
                });
            }
            "bond" => {
                if parts.len() < 4 || bonds.len() >= 500_000 {
                    return None;
                }
                let (&first, &second) = (ids.get(parts[1])?, ids.get(parts[2])?);
                if first == second {
                    return None;
                }
                bonds.push((first, second));
                orders.push(match parts[3] {
                    "2" => 2,
                    "3" => 3,
                    "ar" => 4,
                    _ => 1,
                });
            }
            _ => {}
        }
    }
    let total_atoms = atoms.len();
    let mut structure = Structure::plain(atoms, bonds, false, total_atoms);
    structure.orders = orders;
    structure.name = name;
    structure.records = records;
    Some(structure)
}

/// A PDB file: a polymer as the trace through each chain's Cα (or a
/// nucleic acid's P) atoms; without one, its atoms bonded by distance.
fn pdb(text: &str) -> Option<Structure> {
    let mut all = Vec::new();
    let mut backbone = polymer::Builder::default();
    let mut ranges = Vec::new();
    let mut serials = std::collections::HashMap::new();
    let mut segment = 0;
    for line in text.lines() {
        if line.starts_with("ENDMDL") {
            // The first model only.
            break;
        }
        if let Some(range) = polymer::pdb_range(line) {
            ranges.push(range);
            continue;
        }
        if line.starts_with("TER") {
            segment += 1;
            continue;
        }
        if !(line.starts_with("ATOM") || line.starts_with("HETATM")) {
            continue;
        }
        // Match the normal first-conformer view rather than drawing alternate
        // positions as simultaneous bonded atoms.
        if !matches!(field(line, 16..17), "" | "A") {
            continue;
        }
        if all.len() >= MAX_SPATIAL_ATOMS {
            return None;
        }
        let number = |range| field(line, range).parse::<f32>().ok();
        let (Some(x), Some(y), Some(z)) = (number(30..38), number(38..46), number(46..54)) else {
            continue;
        };
        let name = field(line, 12..16);
        let element = match field(line, 76..78) {
            "" => name
                .trim_start_matches(char::is_numeric)
                .chars()
                .take(1)
                .collect(),
            element => element.to_owned(),
        };
        let atom = Atom {
            element,
            position: [x, y, z],
            chain: field(line, 21..22).to_owned(),
        };
        if line.starts_with("ATOM") {
            backbone.atom(
                &atom,
                name,
                polymer::ResidueId::new(&atom.chain, field(line, 22..26), field(line, 26..27)),
                None,
                segment,
            );
        }
        if let Ok(serial) = field(line, 6..11).parse::<usize>() {
            serials.entry(serial).or_insert(all.len());
        }
        all.push(atom);
    }
    let mut result = assemble(all, backbone, &ranges)?;
    let bonds = if let Some(spatial) = result.spatial.as_mut() {
        &mut spatial.bonds
    } else {
        &mut result.bonds
    };
    // Connectivity records commonly follow ENDMDL. Resolve only serials in the
    // selected first model and retain explicit long/metal bonds as well.
    let mut model_number = 0;
    let mut inside_model = false;
    for line in text.lines() {
        if line.starts_with("MODEL ") {
            model_number += 1;
            inside_model = true;
            continue;
        }
        if line.starts_with("ENDMDL") {
            inside_model = false;
            continue;
        }
        if !line.starts_with("CONECT") || (inside_model && model_number > 1) {
            continue;
        }
        let Some(first) = field(line, 6..11)
            .parse::<usize>()
            .ok()
            .and_then(|id| serials.get(&id))
            .copied()
        else {
            continue;
        };
        for start in [11, 16, 21, 26] {
            if let Some(second) = field(line, start..start + 5)
                .parse::<usize>()
                .ok()
                .and_then(|id| serials.get(&id))
                .copied()
            {
                if first != second {
                    bonds.push((first.min(second), first.max(second)));
                }
            }
        }
        if bonds.len() > 500_000 {
            return None;
        }
    }
    bonds.sort_unstable();
    bonds.dedup();
    if let Some(spatial) = &mut result.spatial {
        spatial.orders = vec![1; spatial.bonds.len()];
    } else {
        result.orders = vec![1; result.bonds.len()];
    }
    Some(result)
}

/// A polymer as the trace through its backbone atoms (with their residue
/// numbers), or, without a backbone, all its atoms bonded by distance.
fn assemble(
    all: Vec<Atom>,
    backbone: polymer::Builder,
    ranges: &[polymer::Range],
) -> Option<Structure> {
    let total_atoms = all.len();
    let full_bonds = by_distance(&all)?;
    let (atoms, bonds, polymer) = backbone.finish(ranges)?;
    if atoms.len() >= 2 {
        let mut result = Structure::plain(atoms, bonds, true, total_atoms);
        result.spatial = Some(Geometry {
            orders: vec![1; full_bonds.len()],
            atoms: all,
            bonds: full_bonds,
        });
        result.polymer = Some(polymer);
        return Some(result);
    }
    Some(Structure::plain(all, full_bonds, false, total_atoms))
}

/// A CIF file: an mmCIF structure as a PDB file is read, from its
/// `_atom_site` table's Cartesian coordinates; a small-molecule CIF from its
/// fractional coordinates in the unit cell (the asymmetric unit only, as
/// the file lists it).
fn cif(text: &str) -> Option<Structure> {
    let read = cif::read(text);
    let sites = read
        .loop_with("_atom_site_cartn_x")
        .or_else(|| read.loop_with("_atom_site_fract_x"))?;
    let column = |names: &[&str]| names.iter().find_map(|name| sites.column(name));
    let value = |row: &[String], at: Option<usize>| -> Option<String> {
        at.and_then(|at| row.get(at))
            .filter(|value| !matches!(value.as_str(), "?" | "."))
            .cloned()
    };
    let element_at = column(&["_atom_site_type_symbol"]);
    let label_at = column(&[
        "_atom_site_label_atom_id",
        "_atom_site_auth_atom_id",
        "_atom_site_label",
    ]);
    if let Some(x_at) = sites.column("_atom_site_cartn_x") {
        let (y_at, z_at) = (
            sites.column("_atom_site_cartn_y")?,
            sites.column("_atom_site_cartn_z")?,
        );
        let group_at = column(&["_atom_site_group_pdb"]);
        let auth_chain = sites.column("_atom_site_auth_asym_id");
        let auth_seq = sites.column("_atom_site_auth_seq_id");
        let label_chain = sites.column("_atom_site_label_asym_id");
        let label_seq = sites.column("_atom_site_label_seq_id");
        let insertion = sites.column("_atom_site_pdbx_pdb_ins_code");
        let model_at = column(&["_atom_site_pdbx_pdb_model_num"]);
        let alternate_at = column(&["_atom_site_label_alt_id", "_atom_site_auth_alt_id"]);
        let model = sites.rows.first().and_then(|row| value(row, model_at));
        let mut all = Vec::new();
        let mut backbone = polymer::Builder::default();
        for row in &sites.rows {
            // The first model only.
            if value(row, model_at) != model {
                continue;
            }
            if value(row, alternate_at).is_some_and(|alt| alt != "A") {
                continue;
            }
            if all.len() >= MAX_SPATIAL_ATOMS {
                return None;
            }
            let coordinate = |at: usize| row.get(at).and_then(|value| cif::number(value));
            let (Some(x), Some(y), Some(z)) =
                (coordinate(x_at), coordinate(y_at), coordinate(z_at))
            else {
                continue;
            };
            let name = value(row, label_at).unwrap_or_default();
            let author =
                value(row, auth_chain)
                    .zip(value(row, auth_seq))
                    .and_then(|(chain, seq)| {
                        polymer::ResidueId::new(
                            &chain,
                            &seq,
                            &value(row, insertion).unwrap_or_default(),
                        )
                    });
            let label = value(row, label_chain)
                .zip(value(row, label_seq))
                .and_then(|(chain, seq)| polymer::ResidueId::new(&chain, &seq, ""));
            let atom = Atom {
                element: value(row, element_at)
                    .map(|symbol| type_symbol(&symbol))
                    .unwrap_or_else(|| element_symbol(&name)),
                position: [x as f32, y as f32, z as f32],
                chain: author
                    .as_ref()
                    .or(label.as_ref())
                    .map(|id| id.chain.clone())
                    .or_else(|| value(row, auth_chain))
                    .or_else(|| value(row, label_chain))
                    .unwrap_or_default(),
            };
            if value(row, group_at).is_none_or(|group| group == "ATOM") || label.is_some() {
                backbone.atom(&atom, &name, author, label, 0);
            }
            all.push(atom);
        }
        return assemble(all, backbone, &polymer::cif_ranges(&read));
    }
    // A small molecule's fractional coordinates, turned Cartesian with the
    // cell's edges and angles.
    let cell = |name: &str| read.number(name);
    let (a, b, c) = (
        cell("_cell_length_a")?,
        cell("_cell_length_b")?,
        cell("_cell_length_c")?,
    );
    let angle = |name: &str| cell(name).unwrap_or(90.0).to_radians();
    let (alpha, beta, gamma) = (
        angle("_cell_angle_alpha"),
        angle("_cell_angle_beta"),
        angle("_cell_angle_gamma"),
    );
    let cy = (alpha.cos() - beta.cos() * gamma.cos()) / gamma.sin();
    let cz = (1.0 - beta.cos().powi(2) - cy.powi(2)).max(0.0).sqrt();
    let axes = [
        [a, 0.0, 0.0],
        [b * gamma.cos(), b * gamma.sin(), 0.0],
        [c * beta.cos(), c * cy, c * cz],
    ];
    let fractions = [
        sites.column("_atom_site_fract_x")?,
        sites.column("_atom_site_fract_y")?,
        sites.column("_atom_site_fract_z")?,
    ];
    let mut atoms = Vec::new();
    'rows: for row in &sites.rows {
        if atoms.len() >= MAX_SPATIAL_ATOMS {
            return None;
        }
        let mut fraction = [0.0; 3];
        for (axis, at) in fractions.iter().enumerate() {
            match row.get(*at).and_then(|value| cif::number(value)) {
                Some(value) => fraction[axis] = value,
                // A site without a position is not drawn.
                None => continue 'rows,
            }
        }
        let position: [f32; 3] = std::array::from_fn(|out| {
            (0..3)
                .map(|axis| fraction[axis] * axes[axis][out])
                .sum::<f64>() as f32
        });
        let label = value(row, label_at).unwrap_or_default();
        atoms.push(Atom {
            element: value(row, element_at)
                .map(|symbol| type_symbol(&symbol))
                .unwrap_or_else(|| element_symbol(&label)),
            position,
            chain: String::new(),
        });
    }
    assemble(atoms, polymer::Builder::default(), &[])
}

/// The element a CIF type symbol names, in any case: `O2-` is oxygen and
/// `FE3+` or `Fe3+` iron.
fn type_symbol(text: &str) -> String {
    let letters: String = text
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .take(2)
        .collect();
    let mut chars = letters.chars();
    match chars.next() {
        Some(first) => format!(
            "{}{}",
            first.to_ascii_uppercase(),
            chars.as_str().to_ascii_lowercase()
        ),
        None => String::new(),
    }
}

/// The element an atom label names: `C12` is carbon and `Cl1` chlorine,
/// while `CA` (a Cα) is carbon.
fn element_symbol(text: &str) -> String {
    let letters: Vec<char> = text
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .take(2)
        .collect();
    match letters.as_slice() {
        [first, second] if second.is_ascii_lowercase() => {
            format!("{}{}", first.to_ascii_uppercase(), second)
        }
        [first, ..] => first.to_ascii_uppercase().to_string(),
        [] => String::new(),
    }
}

/// Bonds between atoms closer than a covalent bond is long.
fn by_distance(atoms: &[Atom]) -> Option<Vec<(usize, usize)>> {
    use std::collections::HashMap;
    if atoms.len() > MAX_SPATIAL_ATOMS
        || atoms.iter().any(|a| {
            a.position
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
        })
    {
        return None;
    }
    let mut bonds = Vec::new();
    let mut cells: HashMap<[i32; 3], Vec<usize>> = HashMap::new();
    let mut candidates = 0usize;
    for (second, b) in atoms.iter().enumerate() {
        let cell = b.position.map(|v| (v / 2.).floor() as i32);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(neighbors) = cells.get(&[cell[0] + dx, cell[1] + dy, cell[2] + dz])
                    else {
                        continue;
                    };
                    for &first in neighbors {
                        candidates += 1;
                        if candidates > 5_000_000 {
                            return None;
                        }
                        let a = &atoms[first];
                        let squared: f32 = (0..3)
                            .map(|axis| (a.position[axis] - b.position[axis]).powi(2))
                            .sum();
                        let hydrogen = a.element == "H" || b.element == "H";
                        let limit = if hydrogen { 1.3 } else { 1.9 };
                        if squared > 0.01 && squared < limit * limit {
                            bonds.push((first, second));
                            if bonds.len() > 500_000 {
                                return None;
                            }
                        }
                    }
                }
            }
        }
        cells.entry(cell).or_default().push(second);
    }
    bonds.sort_unstable();
    Some(bonds)
}

/// Points on screen for the atoms, turned by `yaw` and `pitch` (radians)
/// and fitted into `width` × `height` with a margin; with their depth, for
/// drawing the far ones first.
pub fn project(
    structure: &Structure,
    yaw: f32,
    pitch: f32,
    width: f32,
    height: f32,
) -> Vec<(f32, f32, f32)> {
    let count = structure.atoms.len().max(1) as f32;
    let mut centre = [0f32; 3];
    for atom in &structure.atoms {
        for axis in 0..3 {
            centre[axis] += atom.position[axis] / count;
        }
    }
    let (sy, cy, sp, cp) = (yaw.sin(), yaw.cos(), pitch.sin(), pitch.cos());
    let turned: Vec<[f32; 3]> = structure
        .atoms
        .iter()
        .map(|atom| {
            let [x, y, z] = [
                atom.position[0] - centre[0],
                atom.position[1] - centre[1],
                atom.position[2] - centre[2],
            ];
            // Yaw about the vertical axis, then pitch about the horizontal.
            let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
            let (y, z) = (y * cp - z * sp, y * sp + z * cp);
            [x, y, z]
        })
        .collect();
    let reach = turned
        .iter()
        .map(|[x, y, _]| x.abs().max(y.abs()))
        .fold(0f32, f32::max)
        .max(0.5);
    let margin = 16.;
    let scale = ((width.min(height) / 2. - margin) / reach).max(0.1);
    turned
        .into_iter()
        // Screen y grows downwards.
        .map(|[x, y, z]| (width / 2. + x * scale, height / 2. - y * scale, z))
        .collect()
}

/// An element's colour, as a hue and lightness (CPK-like); carbon and
/// unknown elements are left to the foreground.
pub fn element_colour(element: &str) -> Option<(f32, f32)> {
    match element.to_ascii_uppercase().as_str() {
        "N" => Some((0.62, 0.55)),
        "O" => Some((0.0, 0.5)),
        "S" => Some((0.15, 0.5)),
        "P" => Some((0.08, 0.5)),
        "F" | "CL" | "BR" | "I" => Some((0.33, 0.45)),
        "H" => Some((0.0, 0.85)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ETHANOL: &str = "ethanol\n  test\n\n  3  2  0  0  0  0  0  0  0  0999 V2000\n\
    \x20   0.0000    0.0000    0.0000 C   0  0  0  0  0  0  0  0  0  0  0  0\n\
    \x20   1.5000    0.0000    0.0000 C   0  0  0  0  0  0  0  0  0  0  0  0\n\
    \x20   2.0000    1.4000    0.0000 O   0  0  0  0  0  0  0  0  0  0  0  0\n\
    \x20 1  2  1  0\n\
    \x20 2  3  1  0\nM  END\n$$$$\n";

    #[test]
    fn a_molfile_is_read_into_atoms_and_bonds() {
        let read = parse("ethanol.sdf", ETHANOL).unwrap();
        let elements: Vec<_> = read
            .atoms
            .iter()
            .map(|atom| atom.element.as_str())
            .collect();
        assert_eq!(elements, ["C", "C", "O"]);
        assert_eq!(read.bonds, [(0, 1), (1, 2)]);
        assert_eq!(read.atoms[2].position, [2.0, 1.4, 0.0]);
        assert!(!read.trace);
        assert_eq!(read.orders, [1, 1]);
        // An SD file with two records draws the first and says so; a
        // double bond keeps its order.
        let two = format!(
            "{}{}",
            ETHANOL.replace("  2  3  1  0", "  2  3  2  0"),
            ETHANOL
        );
        let read = parse("two.sdf", &two).unwrap();
        assert_eq!(read.records, 2);
        assert_eq!(read.orders, [1, 2]);
        assert_eq!(parse("ethanol.sdf", "not a molfile"), None);
        assert_eq!(parse("ethanol.txt", ETHANOL), None);
    }

    #[test]
    fn a_mol2_file_is_read_with_its_atom_types() {
        let text = "@<TRIPOS>MOLECULE\nwater\n@<TRIPOS>ATOM\n\
            1 O1 0.0 0.0 0.0 O.3 1 HOH 0.0\n\
            2 H1 0.96 0.0 0.0 H 1 HOH 0.0\n\
            3 H2 -0.24 0.93 0.0 H 1 HOH 0.0\n\
            @<TRIPOS>BOND\n1 1 2 1\n2 1 3 1\n";
        let read = parse("water.mol2", text).unwrap();
        assert_eq!(read.atoms[0].element, "O");
        assert_eq!(read.bonds, [(0, 1), (0, 2)]);
        assert_eq!(read.orders, [1, 1]);
        let aromatic = parse("water.mol2", &text.replace("2 1 3 1", "2 1 3 ar")).unwrap();
        assert_eq!(aromatic.orders, [1, 4]);
        // A SMILES file is laid out flat and read the same way.
        let smiles = parse("ethanol.smi", "CCO ethanol\n").unwrap();
        assert_eq!(smiles.name.as_deref(), Some("ethanol"));
    }

    #[test]
    fn native_structure_mol2_records_keep_the_first_molecules_name_atoms_and_bonds() {
        let first = "@<TRIPOS>MOLECULE\nfirst molecule\n2 1 0 0 0\nSMALL\nNO_CHARGES\n\
            @<TRIPOS>ATOM\n10 C1 0 0 0 C.2\n20 O1 1.2 0 0 O.2\n\
            @<TRIPOS>BOND\n1 10 20 2\n";
        let later = "@<TRIPOS>MOLECULE\nsecond molecule\n2 1 0 0 0\nSMALL\nNO_CHARGES\n\
            @<TRIPOS>ATOM\n10 N1 100 0 0 N.3\n20 N2 101 0 0 N.3\n\
            @<TRIPOS>BOND\n1 10 20 1\n";
        let read = parse("models.mol2", &format!("{first}{later}")).unwrap();
        assert_eq!(read.name.as_deref(), Some("first molecule"));
        assert_eq!(read.records, 2);
        assert_eq!(read.total_atoms, 2);
        assert_eq!(read.atoms[0].element, "C");
        assert_eq!(read.atoms[1].position, [1.2, 0., 0.]);
        assert_eq!(read.bonds, [(0, 1)]);
        assert_eq!(read.orders, [2]);
        // A malformed later record cannot alter the selected first model.
        assert!(parse("models.mol2", &format!("{first}{later}bad atom row\n")).is_some());
    }

    #[test]
    fn native_structure_mol2_refuses_ambiguous_ids_and_missing_bond_endpoints() {
        let text = "@<TRIPOS>MOLECULE\nexample\n@<TRIPOS>ATOM\n\
            10 C1 0 0 0 C.3\n20 N1 1 0 0 N.3\n@<TRIPOS>BOND\n1 10 20 1\n";
        for malformed in [
            text.replace("20 N1", "10 N1"),
            text.replace("1 10 20 1", "1 10 30 1"),
            text.replace("1 10 20 1", "1 10 10 1"),
            text.replace("1 10 20 1", "1 10 20"),
            text.replace("20 N1 1 0 0 N.3", "20 N1 bad 0 0 N.3"),
            text.replace("20 N1 1 0 0 N.3", "20 N1"),
        ] {
            assert!(parse("bad.mol2", &malformed).is_none());
        }
        assert!(parse(
            "good.mol2",
            &text.replace("@<TRIPOS>BOND", "# atom comment\n\n@<TRIPOS>BOND")
        )
        .is_some());
    }

    #[test]
    fn a_protein_is_traced_through_each_chain() {
        let atom = |serial: usize, name: &str, chain: &str, residue: i64, x: f32| {
            format!(
                "ATOM  {serial:>5} {name:<4} ALA {chain}{residue:>4}    {x:>8.3}{:>8.3}{:>8.3}  1.00  0.00           C",
                0.0, 0.0
            )
        };
        let text = [
            atom(1, "N", "A", 1, 0.0),
            atom(2, "CA", "A", 1, 1.0),
            atom(3, "CA", "A", 2, 4.8),
            atom(4, "CA", "A", 3, 8.6),
            atom(5, "CA", "B", 1, 20.0),
            atom(6, "CA", "B", 5, 23.8),
            "ENDMDL".into(),
            atom(7, "CA", "A", 1, 99.0),
        ]
        .join("\n");
        let read = parse("1abc.pdb", &text).unwrap();
        assert!(read.trace);
        // Six atoms in the first model; five of them Cα.
        assert_eq!(read.total_atoms, 6);
        assert_eq!(read.atoms.len(), 5);
        assert_eq!(read.geometry().0.len(), 6);
        assert_eq!(read.geometry().0[0].element, "C");
        assert_eq!(read.geometry().1, [(0, 1)]);
        // Within chain A, not across to B, and not over B's gap.
        assert_eq!(read.bonds, [(0, 1), (1, 2)]);
    }

    #[test]
    fn an_mmcif_structure_is_traced_like_a_pdb_file() {
        let text = "data_1ABC\n#\nloop_\n\
            _atom_site.group_PDB\n_atom_site.id\n_atom_site.type_symbol\n\
            _atom_site.label_atom_id\n_atom_site.label_seq_id\n_atom_site.Cartn_x\n\
            _atom_site.Cartn_y\n_atom_site.Cartn_z\n_atom_site.auth_seq_id\n\
            _atom_site.auth_asym_id\n_atom_site.pdbx_PDB_model_num\n\
            ATOM 1 N N 1 0.0 0.0 0.0 1 A 1\n\
            ATOM 2 C CA 1 1.0 0.0 0.0 1 A 1\n\
            ATOM 3 C CA 2 4.8 0.0 0.0 2 A 1\n\
            HETATM 4 CA CA . 9.0 0.0 0.0 . B 1\n\
            ATOM 5 C CA 1 99.0 0.0 0.0 1 A 2\n#\n";
        let read = parse("1abc.cif", text).unwrap();
        assert!(read.trace);
        // Four atoms in the first model; a calcium ion is not a Cα.
        assert_eq!(read.total_atoms, 4);
        assert_eq!(read.atoms.len(), 2);
        assert_eq!(read.geometry().0.len(), 4);
        assert_eq!(read.geometry().0[3].element, "Ca");
        assert_eq!(read.bonds, [(0, 1)]);
        assert_eq!(read.atoms[1].position, [4.8, 0.0, 0.0]);
        // Without Cα atoms every atom is drawn, the ion as calcium.
        let ions = text.replace(" C CA ", " C CB ");
        let read = parse("1abc.cif", &ions).unwrap();
        assert!(!read.trace);
        assert_eq!(read.atoms[3].element, "Ca");
        assert_eq!(type_symbol("FE3+"), "Fe");
    }

    #[test]
    fn a_small_molecule_cif_is_placed_in_its_cell() {
        let text = "data_water\n\
            _cell_length_a 10.0(2)\n_cell_length_b 10\n_cell_length_c 10\n\
            _cell_angle_alpha 90\n_cell_angle_beta 90\n_cell_angle_gamma 90\n\
            loop_\n_atom_site_label\n_atom_site_type_symbol\n\
            _atom_site_fract_x\n_atom_site_fract_y\n_atom_site_fract_z\n\
            O1 O2- 0.5 0.5 0.5\nH1 H 0.596 0.5 0.5\nH2 H 0.476 0.593 0.5\nCl1 ? ? 0.1 0.1\n";
        let read = parse("water.cif", text).unwrap();
        assert!(!read.trace);
        let elements: Vec<_> = read
            .atoms
            .iter()
            .map(|atom| atom.element.as_str())
            .collect();
        // The site without a position is left out.
        assert_eq!(elements, ["O", "H", "H"]);
        assert!((read.atoms[1].position[0] - 5.96).abs() < 1e-4);
        assert_eq!(read.bonds, [(0, 1), (0, 2)]);
        // Without a type symbol the label names the element.
        assert_eq!(element_symbol("Cl1"), "Cl");
        assert_eq!(element_symbol("Fe3+"), "Fe");
        assert_eq!(element_symbol("C12"), "C");
        // A monoclinic cell leans its third edge.
        let leaning = text.replace("_cell_angle_beta 90", "_cell_angle_beta 120");
        let read = parse("water.cif", &leaning).unwrap();
        assert!((read.atoms[0].position[0] - 2.5).abs() < 1e-3);
        assert_eq!(parse("water.cif", "data_x\n_cell_length_a 1\n"), None);
    }

    #[test]
    fn atoms_are_centred_turned_and_fitted() {
        let read = parse("ethanol.sdf", ETHANOL).unwrap();
        let points = project(&read, 0., 0., 200., 100.);
        for (x, y, _) in &points {
            assert!((0.0..=200.0).contains(x) && (0.0..=100.0).contains(y));
        }
        // The oxygen is up, so higher on screen than the carbons.
        assert!(points[2].1 < points[0].1);
        // A half turn about the vertical axis mirrors left and right.
        let turned = project(&read, std::f32::consts::PI, 0., 200., 100.);
        assert!((points[0].0 - 100.).signum() != (turned[0].0 - 100.).signum());
        assert_eq!(element_colour("o"), Some((0.0, 0.5)));
        assert_eq!(element_colour("C"), None);
    }

    #[test]
    fn native_structure_full_geometry_keeps_large_models_and_bounded_neighbor_work() {
        let atoms: Vec<_> = (0..3000)
            .map(|i| Atom {
                element: "C".into(),
                position: [i as f32 * 1.5, 0., 0.],
                chain: "A".into(),
            })
            .collect();
        let read = assemble(atoms, polymer::Builder::default(), &[]).unwrap();
        assert_eq!(read.atoms.len(), 3000); // No old 2,000-atom truncation.
        assert_eq!(read.bonds.len(), 2999);
        assert_eq!(read.bonds.last(), Some(&(2998, 2999)));
        let crowded = vec![
            Atom {
                element: "C".into(),
                position: [0.; 3],
                chain: String::new()
            };
            4000
        ];
        assert!(by_distance(&crowded).is_none());
        let invalid = [Atom {
            element: "C".into(),
            position: [f32::NAN, 0., 0.],
            chain: String::new(),
        }];
        assert!(by_distance(&invalid).is_none());
        assert!(parse("bad.mol2", "@<TRIPOS>ATOM\n1 C NaN 0 0 C.3").is_none());
    }

    #[test]
    fn native_structure_grid_matches_pairwise_bonds_across_negative_cell_boundaries() {
        let atoms: Vec<_> = (0..150)
            .map(|i| Atom {
                element: if i % 7 == 0 { "H" } else { "C" }.into(),
                position: [
                    ((i * 17) % 31) as f32 * 0.8 - 12.,
                    ((i * 7) % 13) as f32 * 0.7 - 5.,
                    ((i * 11) % 19) as f32 * 0.4 - 4.,
                ],
                chain: String::new(),
            })
            .collect();
        let mut expected = Vec::new();
        for (a, first) in atoms.iter().enumerate() {
            for (b, second) in atoms.iter().enumerate().skip(a + 1) {
                let distance: f32 = (0..3)
                    .map(|axis| (first.position[axis] - second.position[axis]).powi(2))
                    .sum();
                let limit: f32 = if first.element == "H" || second.element == "H" {
                    1.3
                } else {
                    1.9
                };
                if distance > 0.01 && distance < limit * limit {
                    expected.push((a, b));
                }
            }
        }
        assert_eq!(by_distance(&atoms).unwrap(), expected);
    }

    #[test]
    fn native_structure_ter_and_explicit_connectivity_keep_the_first_model_owner() {
        let line = |id, residue, x: f32| {
            format!("ATOM  {id:>5} CA   ALA A{residue:>4}    {x:>8.3}{:>8.3}{:>8.3}  1.00  0.00           C",0.,0.)
        };
        let source = [
            line(1, 1, 0.),
            "TER".into(),
            line(2, 2, 4.),
            line(3, 3, 8.),
            "ENDMDL".into(),
            line(4, 4, 12.),
            "CONECT    1    3    4".into(),
        ]
        .join("\n");
        let read = parse("model.pdb", &source).unwrap();
        assert_eq!(read.bonds, [(1, 2)]); // No artificial trace across TER.
        assert_eq!(read.geometry().0.len(), 3);
        assert_eq!(read.geometry().1, [(0, 2)]); // Explicit long bond; no model-2 atom.
        let first = line(1, 1, 0.);
        let second = line(2, 2, 4.);
        let alternate = format!("{}B{}", &second[..16], &second[17..]);
        let read = parse("alt.pdb", &format!("{first}\n{alternate}")).unwrap();
        assert_eq!(read.geometry().0.len(), 1);
    }

    #[test]
    fn native_structure_later_model_connectivity_cannot_change_the_first_model() {
        let line = |id, x: f32| {
            format!(
                "HETATM{id:>5} C    UNK A   1    {x:>8.3}{:>8.3}{:>8.3}  1.00  0.00           C",
                0., 0.
            )
        };
        let first = format!("MODEL        5\n{}\n{}\nENDMDL", line(1, 0.), line(2, 5.));
        let second = format!(
            "MODEL        9\n{}\n{}\nCONECT    1    2\nENDMDL",
            line(1, 0.),
            line(2, 1.)
        );
        let source = format!("{first}\n{second}");
        let read = parse("models.pdb", &source).unwrap();
        assert_eq!(read.geometry().0[1].position[0], 5.);
        assert!(read.geometry().1.is_empty());
        let global = parse("models.pdb", &format!("{source}\nCONECT    1    2")).unwrap();
        assert_eq!(global.geometry().1, [(0, 1)]);
    }
}

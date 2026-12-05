//! A SMILES file as the WebView's molecule viewer shows it: the first
//! molecule's atoms and bonds read from line notation, retaining supplied CX
//! coordinates or generating a flat preview. Shared chemical labels retain
//! explicit hydrogen counts and derive unbracketed organic-subset hydrogens.
use std::collections::{HashMap, VecDeque};

use crate::molecules::{
    chemistry::{
        self, AtomStereo, BondMark, Chemistry, Convention, Label, StereoGroup, StereoKind, DATIVE,
    },
    Atom, Structure,
};

/// The most atoms laid out; a larger molecule is shown as text.
pub const MAX_ATOMS: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BondSpec {
    order: u8,
    reverse: bool,
}
impl BondSpec {
    fn ordinary(order: u8) -> Self {
        Self {
            order,
            reverse: false,
        }
    }
    fn flipped(self) -> Self {
        Self {
            reverse: self.reverse ^ (self.order == DATIVE),
            ..self
        }
    }
    fn endpoints(self, a: usize, b: usize) -> (usize, usize, u8) {
        if self.reverse {
            (b, a, self.order)
        } else {
            (a, b, self.order)
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Graph {
    elements: Vec<String>,
    labels: Vec<Label>,
    undrawn_stereo: bool,
    aromatic: Vec<bool>,
    /// Pairs in SMILES encounter order, including closures when their second
    /// ring number is read. This is also the zero-based CX bond index order.
    /// Ordinary/aromatic orders or type 9 directed donor to acceptor.
    bonds: Vec<(usize, usize, u8)>,
    /// The bonds that close a ring.
    closures: Vec<(usize, usize)>,
}

impl Graph {
    fn order(&self, first: usize, second: usize) -> u8 {
        if self.aromatic[first] && self.aromatic[second] {
            4
        } else {
            1
        }
    }

    fn add(
        &mut self,
        element: String,
        aromatic: bool,
        previous: &mut Option<usize>,
        bond: &mut Option<BondSpec>,
    ) {
        let index = self.elements.len();
        self.elements.push(element);
        self.labels.push(Label {
            aromatic,
            ..Default::default()
        });
        self.aromatic.push(aromatic);
        if let Some(before) = *previous {
            let spec = bond
                .take()
                .unwrap_or_else(|| BondSpec::ordinary(self.order(before, index)));
            self.bonds.push(spec.endpoints(before, index));
        }
        *bond = None;
        *previous = Some(index);
    }
}

/// Bracket fields have a fixed order; never discard an unparsed suffix.
fn bracket(inside: &str) -> Option<(String, bool, Label, bool)> {
    if !inside.is_ascii() {
        return None;
    }
    let mut rest = inside;
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let n = digits(rest);
    let mut label = Label {
        hydrogens: Some(0),
        ..Default::default()
    };
    if n > 0 {
        let mass = rest[..n].parse::<u16>().ok()?;
        if mass > 999 {
            return None;
        }
        label.isotope = Some(mass as f32);
        rest = &rest[n..];
    }
    let first = *rest.as_bytes().first()?;
    let aromatic = first.is_ascii_lowercase();
    let len = if rest.as_bytes().get(1).is_some_and(u8::is_ascii_lowercase) {
        2
    } else {
        1
    };
    let token = rest.get(..len)?;
    let element = if token == "*" {
        "*".to_owned()
    } else {
        if aromatic && !["b", "c", "n", "o", "p", "s", "as", "se"].contains(&token) {
            return None;
        }
        let symbol = chemistry::element(token)?;
        if !aromatic && symbol != token {
            return None;
        }
        symbol
    };
    rest = &rest[len..];
    let stereo = rest.starts_with('@');
    if stereo {
        label.stereo = Some(AtomStereo::Tetrahedral(1));
        rest = &rest[1..];
        if rest.starts_with('@') {
            label.stereo = Some(AtomStereo::Tetrahedral(2));
            rest = &rest[1..];
        } else if let Some((kind, max)) = [("TH", 2), ("AL", 2), ("SP", 3), ("TB", 20), ("OH", 30)]
            .into_iter()
            .find(|(kind, _)| rest.starts_with(kind))
        {
            rest = &rest[kind.len()..];
            let n = digits(rest);
            let value = rest[..n].parse::<u8>().ok()?;
            if value == 0 || value > max {
                return None;
            }
            label.stereo = Some(match kind {
                "TH" => AtomStereo::Tetrahedral(value),
                "AL" => AtomStereo::Allene(value),
                "SP" => AtomStereo::SquarePlanar(value),
                "TB" => AtomStereo::TrigonalBipyramidal(value),
                "OH" => AtomStereo::Octahedral(value),
                _ => return None,
            });
            rest = &rest[n..];
        }
    }
    if rest.starts_with('H') {
        if element == "H" {
            return None;
        }
        rest = &rest[1..];
        let n = digits(rest);
        if n > 1 {
            return None;
        }
        label.hydrogens = Some(if n == 0 { 1 } else { rest[..n].parse().ok()? });
        rest = &rest[n..];
    }
    if rest.starts_with(['+', '-']) {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        let ch = rest.as_bytes()[0];
        rest = &rest[1..];
        let n = digits(rest);
        let magnitude = if n > 0 {
            let value = rest[..n].parse::<i8>().ok()?;
            rest = &rest[n..];
            value
        } else if rest.as_bytes().first() == Some(&ch) {
            rest = &rest[1..];
            2
        } else {
            1
        };
        if magnitude > 15 {
            return None;
        }
        label.charge = sign * magnitude;
    }
    if let Some(value) = rest.strip_prefix(':') {
        let n = digits(value);
        label.mapping = value[..n].parse().ok()?;
        rest = &value[n..];
    }
    label.aromatic = aromatic;
    rest.is_empty()
        .then_some((element, aromatic, label, stereo))
}

/// The atoms and bonds `smiles` writes, or `None` when it is not SMILES.
fn read(smiles: &str) -> Option<Graph> {
    if smiles.len() > 32 * 1024 || !smiles.is_ascii() {
        return None;
    }
    let chars: Vec<char> = smiles.chars().collect();
    let mut graph = Graph::default();
    let mut previous: Option<usize> = None;
    let mut branches: Vec<(Option<usize>, usize)> = Vec::new();
    let mut bond: Option<BondSpec> = None;
    let mut rings: HashMap<u32, (usize, Option<BondSpec>)> = HashMap::new();
    let mut at = 0;
    while at < chars.len() {
        let ch = chars[at];
        match ch {
            '(' => {
                previous?;
                if bond.is_some() {
                    return None;
                }
                branches.push((previous, graph.elements.len()));
            }
            ')' => {
                let (parent, length) = branches.pop()?;
                if bond.is_some() || previous.is_none() || graph.elements.len() == length {
                    return None;
                }
                previous = parent;
            }
            '.' => {
                previous?;
                if bond.is_some() {
                    return None;
                }
                previous = None;
                bond = None;
            }
            '-' | '<' | '/' | '\\' | '=' | '#' | ':' => {
                previous?;
                if bond.is_some() {
                    return None;
                }
                graph.undrawn_stereo |= matches!(ch, '/' | '\\');
                bond = Some(
                    if ch == '<' || (ch == '-' && chars.get(at + 1) == Some(&'>')) {
                        if ch == '<' && chars.get(at + 1) != Some(&'-') {
                            return None;
                        }
                        at += 1;
                        BondSpec {
                            order: DATIVE,
                            reverse: ch == '<',
                        }
                    } else {
                        BondSpec::ordinary(match ch {
                            '=' => 2,
                            '#' => 3,
                            ':' => 4,
                            _ => 1,
                        })
                    },
                );
            }
            // Quadruple bonds need a distinct native representation.
            '$' => return None,
            '0'..='9' | '%' => {
                let number = if ch == '%' {
                    let digits: String = chars.get(at + 1..at + 3)?.iter().collect();
                    at += 2;
                    digits.parse().ok()?
                } else {
                    ch.to_digit(10)?
                };
                let current = previous?;
                match rings.remove(&number) {
                    Some((other, opened)) => {
                        // A closing arrow is written from the current atom;
                        // normalize it to the opening endpoint before comparing.
                        let closing = bond.map(BondSpec::flipped);
                        if other == current
                            || closing.zip(opened).is_some_and(|(a, b)| a != b)
                            || graph.bonds.iter().any(|&(a, b, _)| {
                                (a == other && b == current) || (a == current && b == other)
                            })
                        {
                            return None;
                        }
                        let spec = closing
                            .or(opened)
                            .unwrap_or_else(|| BondSpec::ordinary(graph.order(other, current)));
                        graph.bonds.push(spec.endpoints(other, current));
                        graph.closures.push((other, current));
                    }
                    None => {
                        rings.insert(number, (current, bond));
                    }
                }
                bond = None;
            }
            '[' => {
                let end = at + chars[at..].iter().position(|ch| *ch == ']')?;
                let inside: String = chars[at + 1..end].iter().collect();
                let (element, aromatic, label, stereo) = bracket(&inside)?;
                graph.add(element, aromatic, &mut previous, &mut bond);
                *graph.labels.last_mut()? = label;
                graph.undrawn_stereo |= stereo;
                at = end;
            }
            '*' => graph.add("*".into(), false, &mut previous, &mut bond),
            'C' | 'B' if matches!(chars.get(at + 1), Some('l' | 'r')) => {
                let pair = format!("{ch}{}", chars[at + 1]);
                if pair != "Cl" && pair != "Br" {
                    return None;
                }
                graph.add(pair, false, &mut previous, &mut bond);
                at += 1;
            }
            'B' | 'C' | 'N' | 'O' | 'P' | 'S' | 'F' | 'I' => {
                graph.add(ch.to_string(), false, &mut previous, &mut bond)
            }
            'b' | 'c' | 'n' | 'o' | 'p' | 's' => graph.add(
                ch.to_ascii_uppercase().to_string(),
                true,
                &mut previous,
                &mut bond,
            ),
            _ => return None,
        }
        at += 1;
        if graph.elements.len() > MAX_ATOMS || graph.bonds.len() > 900 {
            return None;
        }
    }
    // An open branch or ring is not a whole molecule.
    (branches.is_empty()
        && rings.is_empty()
        && bond.is_none()
        && previous.is_some()
        && !graph.elements.is_empty())
    .then_some(graph)
}

/// How far apart two atoms `steps` bonds away lie along a zigzag chain of
/// unit bonds at 120°.
fn zigzag(steps: u32) -> f32 {
    let along = steps as f32 * 0.866;
    if steps % 2 == 0 {
        along
    } else {
        (along * along + 0.25).sqrt()
    }
}

/// The atoms on the shortest path from `from` to `to` that does not take
/// the bond between them.
fn ring_through(neighbours: &[Vec<usize>], from: usize, to: usize) -> Option<Vec<usize>> {
    let mut before = vec![usize::MAX; neighbours.len()];
    before[from] = from;
    let mut queue = VecDeque::from([from]);
    while let Some(atom) = queue.pop_front() {
        for &next in &neighbours[atom] {
            if before[next] != usize::MAX || (atom == from && next == to) {
                continue;
            }
            before[next] = atom;
            if next == to {
                let mut path = vec![to];
                let mut at = to;
                while at != from {
                    at = before[at];
                    path.push(at);
                }
                return Some(path);
            }
            queue.push_back(next);
        }
    }
    None
}

/// Flat positions for the atoms, about a unit bond apart: each connected
/// piece by classical scaling of the distances its bonds imply (rings as
/// regular polygons), refined by stress majorization, the pieces side by
/// side.
fn layout(graph: &Graph) -> Vec<[f32; 2]> {
    let count = graph.elements.len();
    let mut neighbours = vec![Vec::new(); count];
    for &(first, second, _) in &graph.bonds {
        neighbours[first].push(second);
        neighbours[second].push(first);
    }
    // Bonds apart, between every pair.
    let steps: Vec<Vec<u32>> = (0..count)
        .map(|start| {
            let mut seen = vec![u32::MAX; count];
            seen[start] = 0;
            let mut queue = VecDeque::from([start]);
            while let Some(atom) = queue.pop_front() {
                for &next in &neighbours[atom] {
                    if seen[next] == u32::MAX {
                        seen[next] = seen[atom] + 1;
                        queue.push_back(next);
                    }
                }
            }
            seen
        })
        .collect();
    let mut target: Vec<Vec<f32>> = steps
        .iter()
        .map(|row| row.iter().map(|&steps| zigzag(steps)).collect())
        .collect();
    let mut in_ring = vec![vec![false; count]; count];
    for &(first, second) in &graph.closures {
        let Some(ring) = ring_through(&neighbours, first, second) else {
            continue;
        };
        let size = ring.len();
        if !(3..=12).contains(&size) {
            continue;
        }
        for i in 0..size {
            for j in i + 1..size {
                let apart = (j - i).min(size - (j - i)) as f32;
                let chord = (std::f32::consts::PI * apart / size as f32).sin()
                    / (std::f32::consts::PI / size as f32).sin();
                let (a, b) = (ring[i], ring[j]);
                if !in_ring[a][b] || chord < target[a][b] {
                    target[a][b] = chord;
                    target[b][a] = chord;
                }
                in_ring[a][b] = true;
                in_ring[b][a] = true;
            }
        }
    }

    let mut positions = vec![[0f32; 2]; count];
    let mut placed = vec![false; count];
    let mut left = 0f32;
    for start in 0..count {
        if placed[start] {
            continue;
        }
        let piece: Vec<usize> = (0..count)
            .filter(|&atom| steps[start][atom] != u32::MAX)
            .collect();
        for &atom in &piece {
            placed[atom] = true;
        }
        let mut local = classical(&piece, &target);
        majorize(&piece, &target, &mut local);
        let min_x = local.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
        let max_x = local.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max);
        let mid_y = {
            let low = local.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
            let high = local.iter().map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max);
            (low + high) / 2.0
        };
        for (slot, &atom) in piece.iter().enumerate() {
            positions[atom] = [local[slot][0] - min_x + left, local[slot][1] - mid_y];
        }
        left += max_x - min_x + 1.5;
    }
    positions
}

/// Classical scaling: the two strongest directions of the doubly centred
/// squared distances, found by power iteration.
fn classical(piece: &[usize], target: &[Vec<f32>]) -> Vec<[f32; 2]> {
    let n = piece.len();
    if n == 1 {
        return vec![[0.0, 0.0]];
    }
    let squared: Vec<Vec<f32>> = piece
        .iter()
        .map(|&a| piece.iter().map(|&b| target[a][b].powi(2)).collect())
        .collect();
    let row: Vec<f32> = squared
        .iter()
        .map(|values| values.iter().sum::<f32>() / n as f32)
        .collect();
    let all = row.iter().sum::<f32>() / n as f32;
    let mut centred: Vec<Vec<f32>> = (0..n)
        .map(|i| {
            (0..n)
                .map(|j| -0.5 * (squared[i][j] - row[i] - row[j] + all))
                .collect()
        })
        .collect();
    let mut axes = Vec::new();
    for axis in 0..2 {
        // A start that is not symmetric, so it is not orthogonal to the
        // answer by chance; the same every time.
        let mut vector: Vec<f32> = (0..n)
            .map(|i| ((i * 7 + axis * 3) % 11) as f32 + 1.0)
            .collect();
        let mut value = 0.0;
        for _ in 0..100 {
            let next: Vec<f32> = centred
                .iter()
                .map(|row| row.iter().zip(&vector).map(|(a, b)| a * b).sum())
                .collect();
            let norm = next.iter().map(|v| v * v).sum::<f32>().sqrt();
            if norm < 1e-9 {
                break;
            }
            value = norm;
            vector = next.into_iter().map(|v| v / norm).collect();
        }
        // Take this direction out before looking for the next.
        for i in 0..n {
            for j in 0..n {
                centred[i][j] -= value * vector[i] * vector[j];
            }
        }
        axes.push((value.sqrt(), vector));
    }
    (0..n)
        .map(|i| {
            // Atoms the scaling puts in one place are spread a little, so
            // majorization can move them apart.
            let nudge = (i as f32 * 2.399).sin() * 0.05;
            [
                axes[0].0 * axes[0].1[i] + nudge,
                axes[1].0 * axes[1].1[i] - nudge,
            ]
        })
        .collect()
}

/// Moves each atom to where its distances to the others best match the
/// targets, nearer atoms counting more, until the layout settles.
fn majorize(piece: &[usize], target: &[Vec<f32>], local: &mut [[f32; 2]]) {
    let n = piece.len();
    if n < 2 {
        return;
    }
    for _ in 0..300 {
        let mut moved = 0f32;
        for i in 0..n {
            let mut sum = [0f32; 2];
            let mut weights = 0f32;
            for j in 0..n {
                if i == j {
                    continue;
                }
                let wanted = target[piece[i]][piece[j]];
                let weight = 1.0 / (wanted * wanted);
                let dx = local[i][0] - local[j][0];
                let dy = local[i][1] - local[j][1];
                let distance = (dx * dx + dy * dy).sqrt().max(1e-4);
                sum[0] += weight * (local[j][0] + wanted * dx / distance);
                sum[1] += weight * (local[j][1] + wanted * dy / distance);
                weights += weight;
            }
            let next = [sum[0] / weights, sum[1] / weights];
            moved = moved.max((next[0] - local[i][0]).abs() + (next[1] - local[i][1]).abs());
            local[i] = next;
        }
        if moved < 1e-4 {
            break;
        }
    }
}

/// The first molecule in a SMILES file (one per line, a name after it; a
/// header line is passed over), retaining CX coordinates when supplied.
pub fn parse(text: &str) -> Option<Structure> {
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let mut line = lines.next()?;
    if line
        .split_whitespace()
        .next()?
        .eq_ignore_ascii_case("smiles")
    {
        line = lines.next()?;
    }
    let token = line.split_whitespace().next()?;
    let mut graph = read(token)?;
    let records = 1 + lines.count();
    if graph.elements.len() > MAX_ATOMS {
        return None;
    }
    let suffix = line[token.len()..].trim();
    let (fields, name) = cx_fields(suffix, graph.elements.len())?;
    for (index, label) in graph.labels.iter_mut().enumerate() {
        label.alias = fields.labels.get(index).cloned().flatten();
        label.value = fields.values.get(index).cloned().flatten();
    }
    for &(donor, index) in &fields.coordinate_bonds {
        let (a, b, order) = graph.bonds.get_mut(index)?;
        // CX coordinate bonds replace single bonds. Repeated identical entries
        // are harmless; conflicting directions or bond types are not guessed.
        if (*order != 1 && *order != DATIVE)
            || (donor != *a && donor != *b)
            || (*order == DATIVE && donor != *a)
        {
            return None;
        }
        if donor == *b {
            std::mem::swap(a, b);
        }
        *order = DATIVE;
    }
    let positions = if let Some(coordinates) = &fields.coordinates {
        if coordinates.len() > graph.elements.len() {
            return None;
        }
        let mut positions = coordinates.clone();
        positions.resize(graph.elements.len(), [0.; 3]);
        positions
    } else {
        layout(&graph)
            .into_iter()
            .map(|[x, y]| [x, y, 0.])
            .collect()
    };
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let atoms = graph
        .elements
        .iter()
        .zip(&positions)
        .map(|(element, position)| Atom {
            element: element.clone(),
            position: *position,
            chain: String::new(),
        })
        .collect::<Vec<_>>();
    let mut model = Structure {
        total_atoms: atoms.len(),
        atoms,
        bonds: graph.bonds.iter().map(|&(a, b, _)| (a, b)).collect(),
        orders: graph.bonds.iter().map(|&(_, _, order)| order).collect(),
        trace: false,
        name: (!name.is_empty()).then_some(name),
        records,
        spatial: None,
        notices: Vec::new(),
        polymer: None,
        chemistry: None,
    };
    let mut chemistry = Chemistry {
        convention: Convention::Smiles,
        atoms: graph.labels,
        bonds: vec![BondMark::None; graph.bonds.len()],
        undrawn_stereo: graph.undrawn_stereo,
        ..Default::default()
    };
    for group in fields.groups {
        chemistry.add_stereo_group(group)?;
    }
    chemistry.finish(&mut model);
    let supplied_coordinates = fields.coordinates.is_some();
    #[cfg(feature = "native-chemistry")]
    {
        // Send only validated coordinates and bond fields to the engine. Shared source
        // groups remain authoritative, as they do for ordinary CX stereo input.
        let mut extensions = Vec::new();
        if supplied_coordinates {
            let coordinates = positions
                .iter()
                .map(|[x, y, z]| format!("{x:e},{y:e},{z:e}"))
                .collect::<Vec<_>>()
                .join(";");
            extensions.push(format!("({coordinates})"));
        }
        if !fields.coordinate_bonds.is_empty() {
            let bonds = fields
                .coordinate_bonds
                .iter()
                .map(|(a, b)| format!("{a}.{b}"))
                .collect::<Vec<_>>()
                .join(",");
            extensions.push(format!("C:{bonds}"));
        }
        let source = if extensions.is_empty() {
            token.to_owned()
        } else {
            format!("{token} |{}|", extensions.join(","))
        };
        if super::native_chemistry::smiles(&source, &mut model).is_none() {
            model.notices.push(if supplied_coordinates {
                super::Notice::DiagramUnavailable
            } else {
                super::Notice::ApproximateLayout
            });
        }
    }
    if supplied_coordinates
        && !super::diagram::available(&model)
        && !model.notices.contains(&super::Notice::DiagramUnavailable)
    {
        model.notices.push(super::Notice::DiagramUnavailable);
    }
    Some(model)
}

#[derive(Default)]
struct CxFields {
    groups: Vec<StereoGroup>,
    /// (donor atom index, SMILES encounter-order bond index).
    coordinate_bonds: Vec<(usize, usize)>,
    /// Source atom order; absent components/rows are zero per CXSMILES.
    coordinates: Option<Vec<[f32; 3]>>,
    labels: Vec<Option<String>>,
    values: Vec<Option<String>>,
}

/// CX fields use zero-based indices. Only the represented grammar is accepted;
/// other extensions must never become an innocuous molecule name.
fn cx_fields(suffix: &str, atom_count: usize) -> Option<(CxFields, &str)> {
    let Some(rest) = suffix.strip_prefix('|') else {
        return Some((CxFields::default(), suffix));
    };
    let (fields, name) = rest.split_once('|')?;
    if fields.len() > 32 * 1024 || name.trim_start().starts_with('|') {
        return None;
    }
    let mut result = CxFields::default();
    if fields.is_empty() {
        return Some((result, name.trim()));
    }
    enum Continuation {
        None,
        Group,
        Bond,
    }
    let mut continuation = Continuation::None;
    for part in cx_parts(fields)? {
        let part = part.trim();
        if let Some(text) = part.strip_prefix('$') {
            let text = text.strip_suffix('$')?;
            let (values, text) = text
                .strip_prefix("_AV:")
                .map_or((false, text), |s| (true, s));
            let parsed = cx_texts(text, atom_count)?;
            if !values
                && parsed.iter().flatten().any(|s| {
                    matches!(
                        s.as_str(),
                        "star_e"
                            | "Q_e"
                            | "QH_p"
                            | "AH_p"
                            | "X_p"
                            | "XH_p"
                            | "M_p"
                            | "MH_p"
                            | "Pol_p"
                            | "Mod_p"
                            | "_AP1"
                            | "_AP2"
                    )
                })
            {
                // These labels carry query/polymer/attachment semantics; they
                // cannot be presented as ordinary display aliases yet.
                return None;
            }
            let destination = if values {
                &mut result.values
            } else {
                &mut result.labels
            };
            destination.resize(atom_count, None);
            for (slot, value) in destination.iter_mut().zip(parsed) {
                // Repeated fields replace only nonempty slots, as CX does.
                if value.is_some() {
                    *slot = value;
                }
            }
            continuation = Continuation::None;
            continue;
        }
        if let Some(coordinates) = part.strip_prefix('(') {
            let coordinates = cx_coordinates(coordinates.strip_suffix(')')?)?;
            if coordinates.len() > atom_count {
                return None;
            }
            // The legacy viewer uses the first conformer. Validate subsequent
            // blocks without allowing them to overwrite that source geometry.
            result.coordinates.get_or_insert(coordinates);
            continuation = Continuation::None;
            continue;
        }
        let value = part.split_once(':').map_or(part, |(_, value)| value);
        if let Some((kind, atom)) = part.split_once(':') {
            continuation = if kind == "C" {
                Continuation::Bond
            } else {
                Continuation::Group
            };
            if matches!(continuation, Continuation::Group) {
                let (kind, number) = if kind == "a" {
                    (StereoKind::Absolute, 0)
                } else if let Some(number) = kind.strip_prefix('&') {
                    (StereoKind::And, cx_number(number)?)
                } else {
                    (StereoKind::Or, cx_number(kind.strip_prefix('o')?)?)
                };
                result.groups.push(StereoGroup {
                    kind,
                    number,
                    atoms: vec![cx_number(atom)? as usize],
                });
            }
        } else if matches!(continuation, Continuation::Group) {
            result
                .groups
                .last_mut()?
                .atoms
                .push(cx_number(part)? as usize);
        } else if matches!(continuation, Continuation::None) {
            return None;
        }
        if matches!(continuation, Continuation::Bond) {
            let (atom, bond) = value.split_once('.')?;
            result
                .coordinate_bonds
                .push((cx_number(atom)? as usize, cx_number(bond)? as usize));
        }
        if result.groups.len() > MAX_ATOMS
            || result
                .groups
                .last()
                .is_some_and(|g| g.atoms.len() > MAX_ATOMS)
            || result.coordinate_bonds.len() > 900
        {
            return None;
        }
    }
    Some((result, name.trim()))
}

/// Commas in coordinates or dollar-delimited text are not CX separators.
fn cx_parts(fields: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let (mut start, mut coordinates) = (0, false);
    let mut text = false;
    for (index, ch) in fields.char_indices() {
        if ch == '$' && !coordinates {
            text = !text;
            continue;
        }
        if text {
            continue;
        }
        match ch {
            '(' if !coordinates => coordinates = true,
            ')' if coordinates => coordinates = false,
            '(' | ')' => return None,
            ',' if !coordinates => {
                out.push(&fields[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if coordinates || text {
        return None;
    }
    out.push(&fields[start..]);
    Some(out)
}

/// Numeric character references are decoded before rendering but never treated
/// as delimiters. Raw semicolons advance to the next source atom.
fn cx_texts(text: &str, atom_count: usize) -> Option<Vec<Option<String>>> {
    let mut values = Vec::new();
    let mut value = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == ';' {
            values.push((!value.is_empty()).then(|| std::mem::take(&mut value)));
            if values.len() >= atom_count {
                return None;
            }
        } else {
            let ch = if ch == '&' && chars.peek() == Some(&'#') {
                chars.next();
                let mut digits = String::new();
                loop {
                    let ch = chars.next()?;
                    if ch == ';' {
                        break;
                    }
                    if !ch.is_ascii_digit() || digits.len() >= 10 {
                        return None;
                    }
                    digits.push(ch);
                }
                char::from_u32(cx_number(&digits)?)?
            } else {
                ch
            };
            value.push(ch);
            if !chemistry::valid_atom_text(&value) {
                return None;
            }
        }
    }
    values.push((!value.is_empty()).then_some(value));
    (values.len() <= atom_count).then_some(values)
}

fn cx_coordinates(text: &str) -> Option<Vec<[f32; 3]>> {
    let mut coordinates = Vec::new();
    if text.is_empty() {
        return Some(coordinates);
    }
    for row in text.split(';') {
        let mut point = [0.; 3];
        for (dimension, value) in row.split(',').enumerate() {
            let slot = point.get_mut(dimension)?;
            let value = value.trim();
            if !value.is_empty() {
                *slot = value.parse::<f32>().ok()?;
                if !slot.is_finite() || slot.abs() > 1_000_000. {
                    return None;
                }
            }
        }
        coordinates.push(point);
        if coordinates.len() > MAX_ATOMS {
            return None;
        }
    }
    Some(coordinates)
}

fn cx_number(value: &str) -> Option<u32> {
    (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cx_labels_keep_text_entities_values_source_identity_and_chemical_counts() {
        let model = parse("[15NH3+:7]C |$N&#59;tag;R&#36;&#124;1$,$_AV:source&#58;7;$| labelled molecule\nCC other").unwrap();
        let chem = model.chemistry.as_ref().unwrap();
        assert_eq!(model.name.as_deref(), Some("labelled molecule"));
        assert_eq!(model.records, 2);
        assert_eq!(model.atoms[0].element, "N");
        assert_eq!(chem.atoms[0].alias.as_deref(), Some("N;tag"));
        assert_eq!(chem.atoms[1].alias.as_deref(), Some("R$|1"));
        assert_eq!(chem.atoms[0].value.as_deref(), Some("source:7"));
        assert_eq!(chem.atoms[0].charge, 1);
        assert_eq!(chem.atoms[0].isotope, Some(15.));
        assert_eq!(chem.atoms[0].displayed_hydrogens(), Some(3));
        assert_eq!(chem.atoms[0].mapping, 7);
        assert!(chem.notice_needed(super::super::Notice::ChemicalAnnotations, true));
        let model = parse("CC |$&#27687;;B(2),X:1$,$;replacement$,$;$|").unwrap();
        let labels = &model.chemistry.unwrap().atoms;
        assert_eq!(labels[0].alias.as_deref(), Some("氧"));
        assert_eq!(labels[1].alias.as_deref(), Some("replacement"));
    }

    #[test]
    fn cx_labels_mix_with_coordinates_bonds_groups_and_repeated_values() {
        let model = parse("N[Cu].C[C@H](O)F |$donor;metal;;;;$,(0,0,;1,0,;2,0,;3,1,;3,-1,;4,0,),C:0.0,&1:3,$_AV:old;;;;;$,$_AV:new;;;;;$|").unwrap();
        let chem = model.chemistry.as_ref().unwrap();
        assert_eq!(model.bonds[0], (0, 1));
        assert_eq!(model.orders[0], DATIVE);
        assert_eq!(model.atoms[0].position, [0.; 3]);
        assert_eq!(chem.atoms[0].alias.as_deref(), Some("donor"));
        assert_eq!(chem.atoms[0].value.as_deref(), Some("new"));
        assert_eq!(chem.stereo_groups[0].atoms, [3]);
        assert!(parse("CC |$$,$_AV:$|").is_some());
    }

    #[test]
    fn cx_labels_refuse_malformed_entities_excess_slots_and_semantic_queries() {
        for fields in [
            "$a;b",
            "$a;b$garbage",
            "$a;b;c$",
            "$a;b$,",
            "$a;b$,1",
            "$a;b$,H:0.0",
            "$&#;$",
            "$&#-1;$",
            "$&#x41;$",
            "$&#4294967296;$",
            "$&#1114112;$",
            "$&#55296;$",
            "$&#0;$",
            "$&#10;$",
            "$&#9;$",
            "$&#12$",
            "$a\u{7}b;$",
            "$_AV:a;b;c$",
            "$_AV:&#0;;$",
            "$Q_e;$",
            "$star_e;$",
            "$_AP1;$",
            "$Pol_p;$",
        ] {
            assert!(
                parse(&format!("CC |{fields}| bad\nCC good")).is_none(),
                "{fields}"
            );
        }
        assert!(parse(&format!(
            "CC |${};$|",
            "x".repeat(chemistry::MAX_ATOM_TEXT_BYTES + 1)
        ))
        .is_none());
        assert!(parse(&format!("CC |$_AV:{};$|", "值".repeat(86))).is_none());
    }

    #[test]
    fn cx_coordinates_keep_source_order_precision_zero_defaults_and_record_identity() {
        for (source, expected) in [
            (
                "CCO |(;1;2,3)|",
                vec![[0., 0., 0.], [1., 0., 0.], [2., 3., 0.]],
            ),
            (
                "CCO |(1.2345678,-2e-2,;2,3,;4,5,)|",
                vec![[1.2345678, -0.02, 0.], [2., 3., 0.], [4., 5., 0.]],
            ),
            (
                "CCO |(1,2,3)|",
                vec![[1., 2., 3.], [0., 0., 0.], [0., 0., 0.]],
            ),
            ("CCO |()|", vec![[0.; 3]; 3]),
            ("CCO |(;;)|", vec![[0.; 3]; 3]),
            (
                "CCO |(;1;2,3),(9,8,7;6,5,4;3,2,1)|",
                vec![[0., 0., 0.], [1., 0., 0.], [2., 3., 0.]],
            ),
        ] {
            let model = parse(&format!("{source} original name\nCC second")).unwrap();
            let atoms = model.spatial.as_ref().map_or(&model.atoms, |g| &g.atoms);
            assert_eq!(
                atoms.iter().map(|a| a.position).collect::<Vec<_>>(),
                expected,
                "{source}"
            );
            assert_eq!(model.name.as_deref(), Some("original name"));
            assert_eq!(model.records, 2);
        }
    }

    #[test]
    fn cx_coordinates_mix_with_bond_and_group_fields_without_consuming_their_indices() {
        for fields in [
            "(0,0,;1,0,;2,0,;3,1,;3,-1,;4,0,),C:0.0,&1:3",
            "C:0.0,&1:3,(0,0,;1,0,;2,0,;3,1,;3,-1,;4,0,)",
        ] {
            let model = parse(&format!("N[Cu].C[C@H](O)F |{fields}|")).unwrap();
            assert_eq!(model.bonds[0], (0, 1));
            assert_eq!(model.orders[0], DATIVE);
            assert_eq!(
                model.chemistry.as_ref().unwrap().stereo_groups[0].atoms,
                [3]
            );
            assert_eq!(model.atoms[5].position, [4., 0., 0.]);
        }
    }

    #[test]
    fn cx_coordinates_invalid_numbers_blocks_and_bounds_never_become_names() {
        for fields in [
            "(NaN,0,)",
            "(inf,0,)",
            "(1e99,,)",
            "(-1000001,,)",
            "(1000001,,)",
            "(1,2,3,4)",
            "(1;2;3)",
            "((1,2,))",
            "(1,2,",
            "1,2,)",
            "(1,2,),(3,4,;1;2)",
            "(1,2,),(NaN,0,)",
            "(1,2,)garbage",
            "(1,2,),",
            "C:0.0,(1,2,),0.0",
            "&1:0,(1,2,),1",
            "(1,2,),$Q_e;$",
            "(1,2,),H:0.0",
        ] {
            assert!(
                parse(&format!("N[Cu] |{fields}| bad\nCC good")).is_none(),
                "{fields}"
            );
        }
        assert!(cx_coordinates(&";".repeat(MAX_ATOMS)).is_none());
        assert!(parse(&format!("CC |({})|", " ".repeat(32 * 1024))).is_none());
    }

    #[test]
    fn cx_dative_source_bond_indices_include_ring_closures_and_reused_ring_numbers() {
        for (source, index, edge) in [
            ("N[Cu] |C:0.0|", 0, (0, 1)),
            ("N[Cu] |C:1.0|", 0, (1, 0)),
            ("N1CC1[Cu] |C:0.2|", 2, (0, 2)),
            ("N1CC1[Cu] |C:2.2|", 2, (2, 0)),
            ("N1CC1[Cu] |C:2.3|", 3, (2, 3)),
            ("N1CC1.N1CC1[Cu] |C:3.5|", 5, (3, 5)),
            ("N%12CC%12[Cu] |C:2.3|", 3, (2, 3)),
        ] {
            let model = parse(source).unwrap();
            assert_eq!(model.bonds[index], edge, "{source}");
            assert_eq!(model.orders[index], DATIVE, "{source}");
            assert_eq!(model.orders.iter().filter(|&&o| o == DATIVE).count(), 1);
        }
    }

    #[test]
    fn cx_dative_mixed_fields_keep_names_records_stereo_and_hydrogen_counts() {
        let base = "N[Cu].C[C@H](O)F";
        for fields in ["C:0.0,&1:3", "&1:3,C:0.0", "C:0.0,0.0,&1:3,C:0.0"] {
            let model = parse(&format!("{base} |{fields}| first molecule\nCC second")).unwrap();
            assert_eq!(model.name.as_deref(), Some("first molecule"));
            assert_eq!(model.records, 2);
            let chemistry = model.chemistry.unwrap();
            assert_eq!(chemistry.atoms[0].displayed_hydrogens(), Some(3));
            assert_eq!(
                chemistry.stereo_groups,
                [StereoGroup {
                    kind: StereoKind::And,
                    number: 1,
                    atoms: vec![3]
                }]
            );
        }
        for source in ["N->[Cu] |C:0.0|", "[Cu]<-N |C:1.0|"] {
            assert_eq!(parse(source).unwrap().orders, [DATIVE]);
        }
    }

    #[test]
    fn cx_dative_invalid_conflicting_or_unsupported_fields_keep_source_fallback() {
        for source in [
            "N[Cu] |C:0|",
            "N[Cu] |C:.0|",
            "N[Cu] |C:0.|",
            "N[Cu] |C:0.0.0|",
            "N[Cu] |C:-1.0|",
            "N[Cu] |C:0.-1|",
            "N[Cu] |C:4294967296.0|",
            "N[Cu] |C:0.4294967296|",
            "N[Cu] |C:2.0|",
            "N[Cu] |C:0.1|",
            "N1CC1[Cu] |C:0.3|",
            "N[Cu] |C:0.0,1.0|",
            "N[Cu] |C:0.0,C:1.0|",
            "N<-[Cu] |C:0.0|",
            "N=[Cu] |C:0.0|",
            "N#[Cu] |C:0.0|",
            "N[Cu] |C:0.0,|",
            "N[Cu] |C:0.0",
            "N[Cu] |C:0.0| |a:0|",
            "N[Cu] |H:0.0|",
            "N[Cu] |C:0.0,Z:0|",
            "N[Cu] |C:0.0,$Q_e;$|",
            "N[Cu] |C:0.0,&1:0.0|",
            "N[Cu] |&1:0,C:0|",
        ] {
            assert!(
                parse(&format!("{source}\nCC valid second record")).is_none(),
                "{source}"
            );
        }
        assert!(parse(&format!("N[Cu] |C:{}0.0|", "0.0,".repeat(900))).is_none());
    }

    #[test]
    fn dative_smiles_arrows_normalize_donor_to_acceptor_without_reordering_atoms() {
        for (source, edge) in [
            ("N->[Cu+2]", (0, 1, DATIVE)),
            ("[Cu+2]<-N", (1, 0, DATIVE)),
            ("N<-[Cu+2]", (1, 0, DATIVE)),
            ("N(->[Cu+2])C", (0, 1, DATIVE)),
        ] {
            let graph = read(source).unwrap();
            assert_eq!(graph.bonds[0], edge, "{source}");
        }
        let cis = read("Cl[Pt@SP1](Cl)(<-[NH3])<-[NH3]").unwrap();
        assert_eq!(cis.elements, ["Cl", "Pt", "Cl", "N", "N"]);
        assert_eq!(
            cis.bonds,
            [(0, 1, 1), (1, 2, 1), (3, 1, DATIVE), (4, 1, DATIVE)]
        );
        assert_eq!(cis.labels[3].hydrogens, Some(3));
    }

    #[test]
    fn dative_smiles_ring_arrows_resolve_both_ends_and_refuse_conflicts() {
        for source in [
            "N1CC[Cu]<-1",
            "N->1CC[Cu]1",
            "N->1CC[Cu]<-1",
            "N->%12CC[Cu]<-%12",
        ] {
            assert_eq!(
                read(source).unwrap().bonds.last(),
                Some(&(0, 3, DATIVE)),
                "{source}"
            );
        }
        for source in ["N<-1CC[Cu]1", "N1CC[Cu]->1"] {
            assert_eq!(
                read(source).unwrap().bonds.last(),
                Some(&(3, 0, DATIVE)),
                "{source}"
            );
        }
        for source in [
            "N->1CC[Cu]->1",
            "N->1CC[Cu]-1",
            "N-->[Cu]",
            "N>[Cu]",
            "N<[Cu]",
            "N<-",
            "->[Cu]",
            "N->.[Cu]",
            "N(->)[Cu]",
            "N->1CC",
        ] {
            assert!(
                parse(&format!("{source}\nCC valid second")).is_none(),
                "{source}"
            );
        }
    }

    #[test]
    fn square_planar_source_classes_and_permutations_survive_parsing() {
        for (text, stereo) in [
            ("C@", AtomStereo::Tetrahedral(1)),
            ("C@@", AtomStereo::Tetrahedral(2)),
            ("C@TH2", AtomStereo::Tetrahedral(2)),
            ("C@AL2", AtomStereo::Allene(2)),
            ("Pt@SP3", AtomStereo::SquarePlanar(3)),
            ("As@TB20", AtomStereo::TrigonalBipyramidal(20)),
            ("Co@OH30", AtomStereo::Octahedral(30)),
        ] {
            let (_, _, label, has_stereo) = bracket(text).unwrap();
            assert_eq!(label.stereo, Some(stereo));
            assert!(has_stereo);
        }
        for text in ["Pt@SP0", "Pt@SP4", "As@TB21", "Co@OH31", "C@AL3"] {
            assert!(bracket(text).is_none());
        }
        let model = parse("[Pt@SP1](Cl)(F)(Br)I").unwrap();
        assert_eq!(
            model.chemistry.as_ref().unwrap().atoms[0].stereo,
            Some(AtomStereo::SquarePlanar(1))
        );
        assert_eq!(
            model.chemistry.unwrap().square_planar_centres.is_empty(),
            !cfg!(feature = "native-chemistry")
        );
    }

    #[test]
    fn enhanced_stereo_cx_fields_retain_source_groups_and_record_identity() {
        let base = "C[C@H](O)[C@@H](C)F";
        for (fields, kind, number) in [
            ("a:1,3", StereoKind::Absolute, 0),
            ("&0:1,3", StereoKind::And, 0),
            ("o9:1,3", StereoKind::Or, 9),
        ] {
            let model = parse(&format!("{base} |{fields}| first molecule\nCC second")).unwrap();
            assert_eq!(model.name.as_deref(), Some("first molecule"));
            assert_eq!(model.records, 2);
            let chemistry = model.chemistry.unwrap();
            assert_eq!(
                chemistry.stereo_groups,
                [StereoGroup {
                    kind,
                    number,
                    atoms: vec![1, 3]
                }]
            );
            assert_eq!(
                chemistry.notice_needed(super::super::Notice::Stereochemistry, true),
                !cfg!(feature = "native-chemistry")
            );
            assert!(chemistry.notice_needed(super::super::Notice::Stereochemistry, false));
        }
        let model = parse(&format!("{base} |&1:1,&1:3| repeated")).unwrap();
        assert_eq!(model.chemistry.unwrap().stereo_groups[0].atoms, [1, 3]);
        let model = parse(&format!("{base} |a:1,o1:3|")).unwrap();
        assert_eq!(model.chemistry.unwrap().stereo_groups.len(), 2);
        assert_eq!(
            parse(&format!("{base} || empty")).unwrap().name.as_deref(),
            Some("empty")
        );
        assert_eq!(
            parse(&format!("{base} ordinary name"))
                .unwrap()
                .name
                .as_deref(),
            Some("ordinary name")
        );
    }

    #[test]
    fn enhanced_stereo_cx_invalid_or_unrepresented_extensions_never_become_names() {
        for fields in [
            "&1:6",
            "&1:1,1",
            "&1:1,o1:1",
            "&1:1,a:1",
            "&1:",
            "&-1:1",
            "&4294967296:1",
            "&1:4294967296",
            "a1:1",
            "x:1",
            "&1:1,",
            "1",
            "$Q_e;$",
            "(0,0,0;1,0,0,4)",
        ] {
            assert!(
                parse(&format!("C[C@H](O)[C@@H](C)F |{fields}| bad\nCC good")).is_none(),
                "{fields}"
            );
        }
        assert!(parse("C[C@H](O)F |&1:1").is_none());
        assert!(parse("C[C@H](O)F |&1:1| |o1:1|").is_none());
        assert!(parse(&format!("C[C@H](O)F |&1:{}|", "1,".repeat(MAX_ATOMS))).is_none());
        assert!(parse(&format!("CC |{}|", "a".repeat(32 * 1024 + 1))).is_none());
    }

    #[test]
    fn enhanced_stereo_missing_member_configuration_keeps_an_omission_notice() {
        let model = parse("CC(O)C(C)F |&1:1,3|").unwrap();
        let chemistry = model.chemistry.unwrap();
        assert_eq!(chemistry.stereo_groups[0].atoms, [1, 3]);
        assert!(chemistry.undrawn_group_stereo);
        assert!(chemistry.notice_needed(super::super::Notice::Stereochemistry, true));
    }

    #[test]
    fn smiles_bracket_labels_keep_charge_mass_hydrogens_and_mapping() {
        let m = parse("[13CH3:27][NH2+].[Cl-].[2H].[Fe++]").unwrap();
        let c = m.chemistry.unwrap();
        assert_eq!(c.atoms[0].isotope, Some(13.));
        assert_eq!(c.atoms[0].hydrogens, Some(3));
        assert_eq!(c.atoms[0].mapping, 27);
        assert_eq!(c.atoms[1].charge, 1);
        assert_eq!(c.atoms[1].hydrogens, Some(2));
        assert_eq!(c.atoms[2].charge, -1);
        assert_eq!(c.atoms[3].isotope, Some(2.));
        assert_eq!(c.atoms[4].charge, 2);
        assert_eq!(
            parse("[0S]").unwrap().chemistry.unwrap().atoms[0].isotope,
            Some(0.)
        );
        assert_eq!(
            parse("[nH]1cccc1").unwrap().chemistry.unwrap().atoms[0].hydrogens,
            Some(1)
        );
    }
    #[test]
    fn smiles_stereo_is_disclosed_and_invalid_suffixes_or_graphs_never_become_plain_atoms() {
        for source in ["N[C@@H](C)O", "F/C=C/F", "[Pt@SP2](Cl)(F)(Br)I"] {
            let m = parse(source).unwrap();
            assert_eq!(
                m.chemistry.as_ref().unwrap().undrawn_stereo,
                !cfg!(feature = "native-chemistry")
            );
            assert!(m
                .notices
                .contains(&crate::molecules::Notice::Stereochemistry));
        }
        for source in [
            "[Cgarbage]",
            "[CH12]",
            "[C+16]",
            "[C+-]",
            "[HH]",
            "[C:bad]",
            "[C@TH9]",
            "C=",
            "C()",
            "=C",
            "C.",
            "C=1CCCCC-1",
            "C$C",
            "C1C1",
            "[Invalid]\nCCO later",
        ] {
            assert!(parse(source).is_none(), "{source}");
        }
        assert!(read(&"C".repeat(MAX_ATOMS + 1)).is_none());
    }

    fn distance(read: &Structure, a: usize, b: usize) -> f32 {
        let (p, q) = (read.atoms[a].position, read.atoms[b].position);
        ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt()
    }

    #[test]
    fn atoms_bonds_branches_and_orders_are_read() {
        let acetic = read("CC(=O)O").unwrap();
        assert_eq!(acetic.elements, ["C", "C", "O", "O"]);
        assert_eq!(acetic.bonds, [(0, 1, 1), (1, 2, 2), (1, 3, 1)]);
        assert_eq!(read("C#N").unwrap().bonds, [(0, 1, 3)]);
        let salt = read("[NH4+].[Cl-]").unwrap();
        assert_eq!(salt.elements, ["N", "Cl"]);
        assert!(salt.bonds.is_empty());
        let odd = read("[13CH3][nH]Br[Se][se]").unwrap();
        assert_eq!(odd.elements, ["C", "N", "Br", "Se", "Se"]);
        assert_eq!(odd.aromatic, [false, true, false, false, true]);
        // A ring closure with a two-digit number keeps the order it was
        // opened with.
        let ring = read("C=%12CCC%12").unwrap();
        assert_eq!(ring.closures, [(0, 3)]);
        assert_eq!(ring.bonds.last(), Some(&(0, 3, 2)));
        for broken in ["C(C", "C1CC", "Xx", "C)", "", "C11"] {
            assert_eq!(read(broken), None, "{broken}");
        }
    }

    #[test]
    fn benzene_is_a_regular_hexagon_of_aromatic_bonds() {
        let read = parse("c1ccccc1 benzene\n").unwrap();
        assert_eq!(read.atoms.len(), 6);
        assert_eq!(read.orders, [4; 6]);
        assert_eq!(read.name.as_deref(), Some("benzene"));
        // Layout engines may choose a different bond-length unit. Geometry
        // still requires equal edges and opposite vertices two edges apart.
        let unit = distance(&read, 0, 1);
        assert!(unit.is_finite() && unit > 0.5);
        for &(a, b) in &read.bonds {
            assert!((distance(&read, a, b) / unit - 1.0).abs() < 0.05, "{a}-{b}");
        }
        for (a, b) in [(0, 3), (1, 4), (2, 5)] {
            assert!((distance(&read, a, b) / unit - 2.0).abs() < 0.08, "{a}-{b}");
        }
    }

    #[test]
    fn a_chain_zigzags_and_pieces_lie_side_by_side() {
        let read = parse("CCCC").unwrap();
        let unit = distance(&read, 0, 1);
        assert!(unit.is_finite() && unit > 0.5);
        assert!((distance(&read, 1, 2) / unit - 1.0).abs() < 0.05);
        assert!((distance(&read, 0, 2) / unit - 1.732).abs() < 0.08);
        let salt = parse("[Na+].[Cl-]").unwrap();
        assert!(distance(&salt, 0, 1).is_finite() && distance(&salt, 0, 1) > 0.5);
        assert!(salt.atoms.iter().all(|atom| atom.position[2] == 0.0));
    }

    #[test]
    fn a_file_shows_its_first_molecule_after_any_header() {
        let read = parse("SMILES Name\nCCO ethanol\nC=O formaldehyde\n\n").unwrap();
        assert_eq!(read.atoms.len(), 3);
        assert_eq!(read.records, 2);
        assert_eq!(read.name.as_deref(), Some("ethanol"));
        assert_eq!(parse("not smiles at all"), None);
        let big = "C".repeat(MAX_ATOMS + 1);
        assert_eq!(parse(&big), None);
    }
}

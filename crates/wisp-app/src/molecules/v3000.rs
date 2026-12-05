//! Bounded V3000 connection-table reading for the native spatial preview.
//! Syntax follows BIOVIA CTfile Formats 2020, chapters 2, 3 and 10:
//! https://discover.3ds.com/sites/default/files/2020-08/biovia_ctfileformats_2020.pdf
//! This reads coordinates and explicit ordinary bond orders. It does not infer
//! chemical identity from stereochemical/query annotations or expand templates.
use super::chemistry::{
    self, AtomList, AtomQuery, AttachmentMode, BondDisplay, BondMark, BondTopology, Chemistry,
    Convention, Label, LinkNode, MultiAttachment, StereoGroup, StereoKind,
};
use super::{Atom, Notice, Structure, MAX_SPATIAL_ATOMS};
use std::collections::{HashMap, HashSet};

const MAX_BONDS: usize = 500_000;
const MAX_LINE: usize = 64 * 1024;
const MAX_LINES: usize = 1_000_000;
const MAX_TOKENS: usize = 4096;

struct Reader<'a> {
    lines: std::str::Lines<'a>,
    count: usize,
}
#[derive(Debug, PartialEq)]
enum Entry {
    Values(Vec<String>),
    End,
}
impl Reader<'_> {
    fn next(&mut self) -> Option<Entry> {
        let mut joined = String::new();
        let mut continuing = false;
        loop {
            let line = self.lines.next()?.trim_end();
            self.count += 1;
            if self.count > MAX_LINES {
                return None;
            }
            if line.eq_ignore_ascii_case("M  END") && !continuing {
                return Some(Entry::End);
            }
            // Never borrow a continuation, atom, bond or terminator from a later
            // SDF record; every physical line of this CTAB carries its prefix.
            if !line.get(..7)?.eq_ignore_ascii_case("M  V30 ") {
                return None;
            }
            let value = &line[7..];
            let continued = value.ends_with('-');
            let value = value.strip_suffix('-').unwrap_or(value);
            if joined.len().checked_add(value.len())? > MAX_LINE {
                return None;
            }
            joined.push_str(value);
            if !continued {
                return tokens(&joined).map(Entry::Values);
            }
            continuing = true;
        }
    }
    fn values(&mut self) -> Option<Vec<String>> {
        match self.next()? {
            Entry::Values(values) => Some(values),
            Entry::End => None,
        }
    }
    fn expect(&mut self, expected: &[&str]) -> Option<()> {
        equal(&self.values()?, expected).then_some(())
    }
}

/// Keep quoted values and parenthesized lists together. Quoted quotes double;
/// continuation joins happen before this step, including inside a value.
fn tokens(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut quoted = false;
    let mut started = false;
    let mut brackets = Vec::new();
    while let Some(ch) = chars.next() {
        if ch.is_control() && ch != '\t' {
            return None;
        }
        if ch == '"' {
            started = true;
            if quoted && chars.peek() == Some(&'"') {
                chars.next();
                current.push('"');
            } else {
                quoted = !quoted;
            }
        } else if quoted {
            current.push(ch);
        } else if ch.is_whitespace() && brackets.is_empty() {
            if started {
                out.push(std::mem::take(&mut current));
                started = false;
                if out.len() > MAX_TOKENS {
                    return None;
                }
            }
        } else {
            match ch {
                '(' | '[' => {
                    brackets.push(ch);
                    if brackets.len() > 8 {
                        return None;
                    }
                }
                ')' if brackets.pop() != Some('(') => return None,
                ']' if brackets.pop() != Some('[') => return None,
                _ => {}
            }
            current.push(ch);
            started = true;
        }
    }
    if quoted || !brackets.is_empty() {
        return None;
    }
    if started {
        out.push(current);
    }
    (!out.is_empty() && out.len() <= MAX_TOKENS).then_some(out)
}
fn equal(values: &[String], expected: &[&str]) -> bool {
    values.len() == expected.len()
        && values
            .iter()
            .zip(expected)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}
fn positive(text: &str) -> Option<u32> {
    text.parse::<u32>().ok().filter(|id| *id > 0)
}
fn notice(notices: &mut Vec<Notice>, value: Notice) {
    if !notices.contains(&value) {
        notices.push(value);
    }
}
fn element(text: &str, notices: &mut Vec<Notice>) -> Option<String> {
    if AtomQuery::from_symbol(text).is_some() || AtomList::parse(text).is_some() {
        return Some("*".into());
    }
    // Isotopic hydrogen is the same element for spatial colouring. The isotope
    // designation remains in the source and is called out with other labels.
    if text.eq_ignore_ascii_case("D") || text.eq_ignore_ascii_case("T") {
        notice(notices, Notice::ChemicalAnnotations);
        return Some("H".into());
    }
    chemistry::element(text)
}

#[derive(Default)]
struct Properties {
    label: Label,
    cfg: u8,
    topology: BondTopology,
    display: BondDisplay,
    attachment: Option<(AttachmentMode, Vec<u32>)>,
    attachment_order: Option<Vec<(u32, u32)>>,
}

fn attachment_order_values(raw: &str) -> Option<Vec<(u32, u32)>> {
    let mut values = raw.strip_prefix('(')?.strip_suffix(')')?.split_whitespace();
    let count = values.next()?.parse::<usize>().ok()?;
    if count == 0 || count > chemistry::AttachmentOrder::MAX_SITES * 2 || count % 2 != 0 {
        return None;
    }
    let values = values.map(positive).collect::<Option<Vec<_>>>()?;
    if values.len() != count {
        return None;
    }
    Some(values.chunks_exact(2).map(|p| (p[0], p[1])).collect())
}

fn endpoint_ids(raw: &str) -> Option<Vec<u32>> {
    let mut parts = raw.strip_prefix('(')?.strip_suffix(')')?.split_whitespace();
    let count = parts.next()?.parse::<usize>().ok()?;
    if !(1..=MultiAttachment::MAX_ATOMS).contains(&count) {
        return None;
    }
    let atoms = parts.map(positive).collect::<Option<Vec<_>>>()?;
    (atoms.len() == count
        && atoms
            .iter()
            .enumerate()
            .all(|(i, a)| !atoms[..i].contains(a)))
    .then_some(atoms)
}

/// Endpoint annotations are typed separately from ordinary bond connectivity.
fn properties(
    values: &[String],
    atom: bool,
    notices: &mut Vec<Notice>,
    chem: &mut Chemistry,
) -> Option<Properties> {
    let mut label = Label::default();
    let mut cfg = 0;
    let mut topology = BondTopology::Any;
    let mut display = BondDisplay::Default;
    let mut endpts = None;
    let mut attach = None;
    let mut attachment_order = None;
    let mut keys = HashSet::new();
    for value in values {
        let (key, raw) = value.split_once('=')?;
        let key = key.to_ascii_uppercase();
        if !keys.insert(key.clone()) {
            return None;
        }
        if atom && key == "MASS" {
            let mass = raw.parse::<f32>().ok()?;
            if !mass.is_finite() || mass <= 0. {
                return None;
            }
            notice(notices, Notice::ChemicalAnnotations);
            label.isotope = Some(mass);
            continue;
        }
        if atom && key == "RGROUPS" {
            let mut entries = raw.strip_prefix('(')?.strip_suffix(')')?.split_whitespace();
            let count = entries.next()?.parse::<usize>().ok()?;
            if count > 64 {
                return None;
            }
            label.r_groups = entries.map(positive).collect::<Option<Vec<_>>>()?;
            if label.r_groups.len() != count {
                return None;
            }
            continue;
        }
        if atom && key == "ATTCHORD" {
            attachment_order = Some(attachment_order_values(raw)?);
            continue;
        }
        if !atom && key == "ENDPTS" {
            endpts = Some(endpoint_ids(raw)?);
            continue;
        }
        if !atom && key == "ATTACH" {
            attach = Some(AttachmentMode::parse(raw)?);
            continue;
        }
        if !atom && key == "DISP" {
            display = BondDisplay::from_name(raw)?;
            continue;
        }
        let number = raw.parse::<i32>().ok()?;
        let allowed = match (atom, key.as_str()) {
            (_, "CFG") => (0..=3).contains(&number),
            (_, "STBOX") => (0..=1).contains(&number),
            (true, "CHG") => (-15..=15).contains(&number),
            (true, "RAD") => (0..=3).contains(&number),
            (true, "ATTCHPT") => [-1, 0, 1, 2].contains(&number),
            (true, "VAL") => (-1..=14).contains(&number),
            (true, "HCOUNT") => number >= -1,
            (true, "SUBST" | "RBCNT") => number >= -2,
            (true, "INVRET") => (0..=2).contains(&number),
            (true, "EXACHG" | "UNSAT") => (0..=1).contains(&number),
            (false, "TOPO") => (0..=2).contains(&number),
            (false, "RXCTR") => [-1, 0, 1, 2, 4, 5, 8, 9, 12, 13].contains(&number),
            _ => false,
        };
        if !allowed {
            return None;
        }
        if number != 0 {
            notice(
                notices,
                if matches!(key.as_str(), "CFG" | "STBOX") {
                    Notice::Stereochemistry
                } else {
                    Notice::ChemicalAnnotations
                },
            );
            match (atom, key.as_str()) {
                (true, "CHG") => label.charge = number as i8,
                (true, "RAD") => label.radical = number as u8,
                (true, "ATTCHPT") => {
                    label.attachment_point = super::chemistry::AttachmentPoint::from_v3000(number)?
                }
                (true, "VAL") => label.valence = Some(number.max(0) as u8),
                (true, "HCOUNT" | "SUBST" | "RBCNT" | "UNSAT") => {
                    label.hydrogen_query = true;
                    chem.undrawn_labels = true;
                }
                (false, "CFG") => cfg = number as u8,
                (false, "TOPO") => topology = BondTopology::from_code(number)?,
                (_, "CFG" | "STBOX") => chem.undrawn_stereo = true,
                _ => chem.undrawn_labels = true,
            }
        }
    }
    let attachment = match (attach, endpts) {
        (None, None) => None,
        (Some(mode), Some(atoms)) => Some((mode, atoms)),
        _ => return None,
    };
    Some(Properties {
        label,
        cfg,
        topology,
        display,
        attachment,
        attachment_order,
    })
}
fn collection(
    reader: &mut Reader<'_>,
    atoms: &HashMap<u32, usize>,
    notices: &mut Vec<Notice>,
    chemistry: &mut Chemistry,
) -> Option<()> {
    loop {
        let row = reader.values()?;
        if equal(&row, &["END", "COLLECTION"]) {
            return Some(());
        }
        if row.len() != 2 {
            return None;
        }
        let kind = row[0].to_ascii_uppercase();
        let (kind, number) = if kind == "MDLV30/STEABS" {
            (StereoKind::Absolute, 0)
        } else if let Some(number) = kind.strip_prefix("MDLV30/STERAC").and_then(positive) {
            (StereoKind::And, number)
        } else {
            (
                StereoKind::Or,
                kind.strip_prefix("MDLV30/STEREL").and_then(positive)?,
            )
        };
        let (key, values) = row[1].split_once('=')?;
        if !key.eq_ignore_ascii_case("ATOMS") {
            return None;
        }
        let mut values = values
            .strip_prefix('(')?
            .strip_suffix(')')?
            .split_whitespace();
        let count = positive(values.next()?)? as usize;
        if count > atoms.len() {
            return None;
        }
        let mut members = HashSet::new();
        for value in values {
            let id = positive(value)?;
            if !atoms.contains_key(&id) || !members.insert(id) {
                return None;
            }
        }
        if members.len() != count {
            return None;
        }
        chemistry.add_stereo_group(StereoGroup {
            kind,
            number,
            atoms: members.into_iter().map(|id| atoms[&id]).collect(),
        })?;
        notice(notices, Notice::Stereochemistry);
    }
}

/// The pinned native engine treats collection members as consecutive indices,
/// unlike its atom/bond reader. Keep validated groups in our source model and
/// send only the graph and individual stereo marks to its layout calculation.
/// Copy physical lines so quotes, continuations and atom IDs remain untouched.
#[cfg(feature = "native-chemistry")]
pub(super) fn without_collections(source: &str) -> Option<String> {
    let lines: Vec<_> = source.lines().collect();
    let mut reader = Reader {
        lines: source.lines(),
        count: 0,
    };
    let mut output = String::new();
    for _ in 0..4 {
        output.push_str(reader.lines.next()?);
        output.push('\n');
    }
    let mut inside = false;
    loop {
        let first = reader.count + 4;
        let entry = reader.next()?;
        if matches!(&entry, Entry::Values(row) if equal(row, &["BEGIN", "COLLECTION"])) {
            if inside {
                return None;
            }
            inside = true;
        } else if matches!(&entry, Entry::Values(row) if equal(row, &["END", "COLLECTION"])) {
            if !inside {
                return None;
            }
            inside = false;
        } else if !inside {
            for line in lines.get(first..reader.count + 4)? {
                output.push_str(line);
                output.push('\n');
            }
        }
        if entry == Entry::End {
            return (!inside).then_some(output);
        }
    }
}

/// The engine stores ENDPTS as raw text and later writes consecutive atom IDs.
/// Normalize only those list values for its detached layout input, validating
/// source membership first. Preserve every other physical record, including
/// quoted atom lists, continuations, sparse IDs and collection membership.
#[cfg(feature = "native-chemistry")]
pub(super) fn layout_attachments(source: &str, chemistry: &Chemistry) -> Option<String> {
    let lines: Vec<_> = source.lines().collect();
    let mut reader = Reader {
        lines: source.lines(),
        count: 0,
    };
    let mut out = String::new();
    for _ in 0..4 {
        out.push_str(reader.lines.next()?);
        out.push('\n');
    }
    let mut atoms = false;
    let mut bonds = false;
    let mut ids = HashMap::new();
    let mut bond_index = 0;
    loop {
        let first = reader.count + 4;
        let entry = reader.next()?;
        let mut rewritten = false;
        if let Entry::Values(row) = &entry {
            if equal(row, &["END", "ATOM"]) {
                atoms = false;
            }
            if equal(row, &["END", "BOND"]) {
                bonds = false;
            }
            if atoms {
                let index = ids.len();
                if ids.insert(positive(row.first()?)?, index).is_some() {
                    return None;
                }
            }
            if bonds {
                if let Some(group) = chemistry.attachment(bond_index) {
                    let mut normalized = row.clone();
                    let mut found = false;
                    let mut found_mode = false;
                    for token in &mut normalized {
                        if let Some((key, value)) = token.split_once('=') {
                            if key.eq_ignore_ascii_case("ATTACH") {
                                if AttachmentMode::parse(value)? != group.mode {
                                    return None;
                                }
                                found_mode = true;
                            }
                            if key.eq_ignore_ascii_case("ENDPTS") {
                                let members = endpoint_ids(value)?
                                    .iter()
                                    .map(|id| ids.get(id).copied())
                                    .collect::<Option<Vec<_>>>()?;
                                if members != group.atoms {
                                    return None;
                                }
                                *token = format!(
                                    "ENDPTS=({} {})",
                                    members.len(),
                                    members
                                        .iter()
                                        .map(|i| (i + 1).to_string())
                                        .collect::<Vec<_>>()
                                        .join(" ")
                                );
                                found = true;
                            }
                        }
                    }
                    if !found || !found_mode {
                        return None;
                    }
                    out.push_str("M  V30 ");
                    out.push_str(&normalized.join(" "));
                    out.push('\n');
                    rewritten = true;
                }
                bond_index += 1;
            }
            if equal(row, &["BEGIN", "ATOM"]) {
                atoms = true;
            }
            if equal(row, &["BEGIN", "BOND"]) {
                bonds = true;
            }
        }
        if !rewritten {
            for line in lines.get(first..reader.count + 4)? {
                out.push_str(line);
                out.push('\n');
            }
        }
        if entry == Entry::End {
            return chemistry
                .valid_attachments(ids.len(), bond_index)
                .then_some(out);
        }
    }
}

/// Keep annotations the native reader drops in Wisp, not in its layout graph.
/// Strip LIN records and, when requested, AAL/ATTCHORD mappings. Alias payloads
/// and unrelated quoted/continued atom records remain intact.
#[cfg(feature = "native-chemistry")]
pub(super) fn without_layout_annotations(source: &str, strip_orders: bool) -> Option<String> {
    let lines: Vec<_> = source.lines().collect();
    let mut out = lines.get(..4)?.join("\n");
    out.push('\n');
    if lines[3].to_ascii_uppercase().contains("V3000") {
        let mut body = source.lines();
        for _ in 0..4 {
            body.next()?;
        }
        let mut reader = Reader {
            lines: body,
            count: 0,
        };
        let mut atoms = false;
        loop {
            let first = reader.count + 4;
            let entry = reader.next()?;
            let remove = matches!(&entry, Entry::Values(row) if row.first().is_some_and(|s| s.eq_ignore_ascii_case("LINKNODE")));
            let mut rewritten = false;
            if let Entry::Values(row) = &entry {
                if equal(row, &["END", "ATOM"]) {
                    atoms = false;
                }
                if atoms && strip_orders {
                    let is_order = |s: &str| {
                        s.split_once('=')
                            .is_some_and(|(key, _)| key.eq_ignore_ascii_case("ATTCHORD"))
                    };
                    if row.get(6..)?.iter().any(|s| is_order(s)) {
                        // Only supported R-group usage rows reach this adapter;
                        // their remaining fields are numeric or numeric lists.
                        if AtomQuery::from_symbol(&row[1]) != Some(AtomQuery::RGroup) {
                            return None;
                        }
                        out.push_str("M  V30 ");
                        out.push_str(
                            &row.iter()
                                .filter(|s| !is_order(s))
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" "),
                        );
                        out.push('\n');
                        rewritten = true;
                    }
                }
                if equal(row, &["BEGIN", "ATOM"]) {
                    atoms = true;
                }
            }
            if !remove && !rewritten {
                for line in lines.get(first..reader.count + 4)? {
                    out.push_str(line);
                    out.push('\n');
                }
            }
            if entry == Entry::End {
                return Some(out);
            }
        }
    }
    let mut alias_payload = false;
    for line in &lines[4..] {
        if alias_payload {
            out.push_str(line);
            out.push('\n');
            alias_payload = false;
            continue;
        }
        if line.starts_with("M  LIN") || (strip_orders && line.starts_with("M  AAL")) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
        if line.trim_end() == "M  END" {
            return Some(out);
        }
        alias_payload = line.starts_with("A  ");
    }
    None
}

pub(super) fn read(lines: std::str::Lines<'_>) -> Option<Structure> {
    let mut reader = Reader { lines, count: 0 };
    let begin = reader.values()?;
    if !matches!(begin.len(), 2 | 3) || !equal(&begin[..2], &["BEGIN", "CTAB"]) {
        return None;
    }
    let counts = reader.values()?;
    if counts.len() < 6 || !counts[0].eq_ignore_ascii_case("COUNTS") {
        return None;
    }
    let na = positive(&counts[1])? as usize;
    let nb = counts[2].parse::<usize>().ok()?;
    let groups = counts[3].parse::<u32>().ok()?;
    let constraints = counts[4].parse::<u32>().ok()?;
    let chiral = counts[5].parse::<u8>().ok()?;
    if na > MAX_SPATIAL_ATOMS || nb > MAX_BONDS || groups != 0 || constraints != 0 || chiral > 1 {
        return None;
    }
    if counts.len() > 6 {
        if counts.len() != 7 {
            return None;
        }
        let (key, value) = counts[6].split_once('=')?;
        if !key.eq_ignore_ascii_case("REGNO") || value.parse::<u64>().is_err() {
            return None;
        }
    }
    let mut notices = Vec::new();
    let mut chem = Chemistry {
        convention: Convention::Ctfile,
        undrawn_stereo: chiral == 1,
        ..Default::default()
    };
    if chiral == 1 {
        notice(&mut notices, Notice::Stereochemistry);
    }
    let mut atoms = Vec::with_capacity(na);
    let mut ids = HashMap::with_capacity(na);
    let mut attachment_orders = Vec::new();
    reader.expect(&["BEGIN", "ATOM"])?;
    for _ in 0..na {
        let row = reader.values()?;
        if row.len() < 6 {
            return None;
        }
        let id = positive(&row[0])?;
        if ids.insert(id, atoms.len()).is_some() {
            return None;
        }
        let element = element(&row[1], &mut notices)?;
        let coordinate = |at: usize| {
            row[at]
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && v.abs() <= 1_000_000.)
        };
        let position = [coordinate(2)?, coordinate(3)?, coordinate(4)?];
        let mapping = row[5].parse::<u32>().ok()?;
        if mapping != 0 {
            notice(&mut notices, Notice::ChemicalAnnotations);
        }
        let props = properties(&row[6..], true, &mut notices, &mut chem)?;
        let mut label = props.label;
        if let Some(sites) = props.attachment_order {
            if attachment_orders.len() >= chemistry::AttachmentOrder::MAX_GROUPS {
                return None;
            }
            attachment_orders.push((atoms.len(), sites));
        }
        label.query = AtomQuery::from_symbol(&row[1]);
        if label.query.is_none() {
            label.atom_list = AtomList::parse(&row[1]);
            if label.atom_list.is_some() {
                label.query = Some(AtomQuery::ElementList);
            }
        }
        if label.r_groups.is_empty() {
            label.r_groups = chemistry::rgroup_number(&row[1]).into_iter().collect();
        }
        if !label.valid_r_groups() || !label.valid_atom_list() {
            return None;
        }
        label.mapping = mapping;
        if label.isotope.is_none() {
            label.isotope = match row[1].to_ascii_uppercase().as_str() {
                "D" => Some(2.),
                "T" => Some(3.),
                _ => None,
            };
        }
        chem.atoms.push(label);
        atoms.push(Atom {
            element,
            position,
            chain: String::new(),
        });
    }
    reader.expect(&["END", "ATOM"])?;
    for (atom, values) in attachment_orders {
        let sites = values
            .into_iter()
            .map(|(id, number)| Some((*ids.get(&id)?, number)))
            .collect::<Option<Vec<_>>>()?;
        chem.add_attachment_order(chemistry::AttachmentOrder { atom, sites })?;
    }
    let mut bonds = Vec::with_capacity(nb);
    let mut orders = Vec::with_capacity(nb);
    let mut next = reader.next()?;
    if matches!(&next, Entry::Values(row) if equal(row, &["BEGIN", "BOND"])) {
        let mut bond_ids = HashSet::new();
        let mut edges = HashSet::new();
        for _ in 0..nb {
            let row = reader.values()?;
            if row.len() < 4 || !bond_ids.insert(positive(&row[0])?) {
                return None;
            }
            let order = row[1].parse::<u8>().ok()?;
            let (&first, &second) = (ids.get(&positive(&row[2])?)?, ids.get(&positive(&row[3])?)?);
            if !matches!(order, 1..=10)
                || first == second
                || !edges.insert((first.min(second), first.max(second)))
            {
                return None;
            }
            let Properties {
                cfg,
                topology,
                display,
                attachment,
                ..
            } = properties(&row[4..], false, &mut notices, &mut chem)?;
            if display != BondDisplay::Default && order != chemistry::HYDROGEN {
                return None;
            }
            let mark = match (order, cfg) {
                (_, 0) => BondMark::None,
                (1, 1) => BondMark::Up,
                (1, 2) => BondMark::Either,
                (1, 3) => BondMark::Down,
                (2, 2) => BondMark::Crossed,
                _ => return None,
            };
            let has_attachment = attachment.is_some();
            if let Some((mode, members)) = attachment {
                if cfg != 0 || chem.attachments.len() >= MultiAttachment::MAX_GROUPS {
                    return None;
                }
                let atoms = members
                    .iter()
                    .map(|id| ids.get(id).copied())
                    .collect::<Option<Vec<_>>>()?;
                chem.attachments.push(MultiAttachment {
                    bond: bonds.len(),
                    mode,
                    atoms,
                });
            }
            chem.bonds.push(mark);
            chem.bond_topology.push(topology);
            chem.bond_display.push(display);
            bonds.push((first, second));
            orders.push(order);
            if has_attachment && !chem.valid_attachments(na, nb) {
                return None;
            }
        }
        reader.expect(&["END", "BOND"])?;
        next = reader.next()?;
    } else if nb != 0 {
        return None;
    }
    // Collections can appear inside or just after CTAB. A second CTAB or an
    // Rgroup/template is not another ordinary molecule to concatenate.
    let mut ended = false;
    loop {
        match next {
            Entry::Values(row) if equal(&row, &["END", "CTAB"]) && !ended => ended = true,
            Entry::Values(row)
                if !ended
                    && row
                        .first()
                        .is_some_and(|s| s.eq_ignore_ascii_case("LINKNODE")) =>
            {
                let min = positive(row.get(1)?)?;
                let max = positive(row.get(2)?)?;
                let count = positive(row.get(3)?)? as usize;
                if !(1..=2).contains(&count) || row.len() != 4 + count * 2 {
                    return None;
                }
                let atom = *ids.get(&positive(&row[4])?)?;
                let mut outside = Vec::new();
                for pair in row[4..].chunks_exact(2) {
                    if ids.get(&positive(&pair[0])?) != Some(&atom) {
                        return None;
                    }
                    outside.push(*ids.get(&positive(&pair[1])?)?);
                }
                chem.add_link_node(LinkNode {
                    atom,
                    min,
                    max,
                    outside,
                })?;
            }
            Entry::Values(row) if equal(&row, &["BEGIN", "COLLECTION"]) => {
                collection(&mut reader, &ids, &mut notices, &mut chem)?;
            }
            Entry::End if ended => break,
            _ => return None,
        }
        next = reader.next()?;
    }
    if !chem.valid_link_nodes(atoms.len(), &bonds)
        || !chem.valid_attachment_points(atoms.len())
        || !chem.valid_attachment_orders(atoms.len(), &bonds)
    {
        return None;
    }
    notices.sort_unstable();
    let mut model = Structure::plain(atoms, bonds, false, na);
    model.orders = orders;
    model.notices = notices;
    chem.finish(&mut model);
    Some(model)
}

#[cfg(test)]
mod tests {
    #[test]
    fn attachment_orders_v3000_resolve_sparse_neighbours_and_numeric_member_sites() {
        let source = include_str!("../../tests/fixtures/molecules/attachment-orders-v3000.mol");
        for input in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            source.replace("ATTCHORD=(4 10 2 30 1)", "ATTCHORD=(4 10 2 -\nM  V30 30 1)"),
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&input).unwrap();
            assert_eq!(
                m.chemistry
                    .unwrap()
                    .attachment_orders
                    .iter()
                    .map(|g| (g.atom, g.sites.clone()))
                    .collect::<Vec<_>>(),
                [(1, vec![(0, 2), (2, 1)]), (3, vec![(2, 1), (4, 2)])]
            );
        }
        for bad in [
            "1",
            "(0)",
            "(3 10 1 30)",
            "(4 10 1)",
            "(2 999 1)",
            "(2 20 1)",
            "(2 40 1)",
            "(2 10 0)",
            "(2 10 -1)",
            "(4 10 1 10 2)",
            "(4 10 1 30 1)",
            "(2 10 A)",
            "(2 10 4294967296)",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("(4 10 2 30 1)", bad)).is_none(),
                "{bad}"
            );
        }
        assert!(crate::molecules::molfile(&source.replace(
            "ATTCHORD=(4 10 2 30 1)",
            "ATTCHORD=(2 10 1) ATTCHORD=(2 30 2)"
        ))
        .is_none());
        assert!(crate::molecules::molfile(
            &source
                .replace("20 R# ", "20 C ")
                .replace(" RGROUPS=(1 7)", "")
        )
        .is_none());
        let m = crate::molecules::molfile(&source.replace("(4 10 2 30 1)", "(2 10 4294967295)"))
            .unwrap();
        assert_eq!(
            m.chemistry.unwrap().attachment_orders[0].sites,
            [(0, u32::MAX)]
        );
    }

    #[cfg(feature = "native-chemistry")]
    #[test]
    fn attachment_orders_native_adapter_preserves_quoted_atoms_and_alias_payloads() {
        let source = include_str!("../../tests/fixtures/molecules/attachment-orders-v3000.mol")
            .replace("30 C 0 1 0 0", "30 \"NOT [N,O]\" 0 1 0 0")
            .replace("ATTCHORD=(4 10 2 30 1)", "ATTCHORD=(4 10 2 -\nM  V30 30 1)");
        let out = super::without_layout_annotations(&source, true).unwrap();
        assert!(out.contains("30 \"NOT [N,O]\" 0 1 0 0"));
        assert!(!out.contains("ATTCHORD"));
        let m = crate::molecules::molfile(&out).unwrap();
        let raw = crate::molecules::molfile(&source).unwrap();
        assert_eq!(m.atoms, raw.atoms);
        assert_eq!(m.bonds, raw.bonds);
        assert!(m.chemistry.unwrap().attachment_orders.is_empty());
        let source = include_str!("../../tests/fixtures/molecules/attachment-orders-v2000.mol")
            .replace("M  END", "A    1\nM  AAL is an alias\nM  END");
        let out = super::without_layout_annotations(&source, true).unwrap();
        assert!(out.contains("A    1\nM  AAL is an alias"));
        assert!(crate::molecules::molfile(&out)
            .unwrap()
            .chemistry
            .unwrap()
            .attachment_orders
            .is_empty());
    }
    #[test]
    fn attachment_points_v3000_keep_sparse_ids_and_format_specific_values() {
        use crate::molecules::chemistry::AttachmentPoint::{Both, First, Second};
        let source = include_str!("../../tests/fixtures/molecules/attachment-points-v3000.mol");
        for input in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            source.replace("ATTCHPT=-1", "-\nM  V30 ATTCHPT=-1"),
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&input).unwrap();
            assert_eq!(
                m.chemistry
                    .unwrap()
                    .atoms
                    .iter()
                    .map(|a| a.attachment_point)
                    .collect::<Vec<_>>(),
                [Some(First), None, None, Some(Both), Some(Second)]
            );
            assert_eq!(m.bonds.len(), 4);
        }
        for prop in [
            "ATTCHPT=3",
            "ATTCHPT=-2",
            "ATTCHPT=2147483648",
            "ATTCHPT=x",
            "ATTCHPT=1 ATTCHPT=2",
            "ATTCHPT=0 ATTCHPT=1",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("ATTCHPT=-1", prop)).is_none(),
                "{prop}"
            );
        }
        let zero = crate::molecules::molfile(&source.replace("ATTCHPT=-1", "ATTCHPT=0")).unwrap();
        assert!(zero.chemistry.unwrap().atoms[3].attachment_point.is_none());
        assert!(
            crate::molecules::molfile(&source.replace("11 1 10 20", "11 1 10 20 ATTCHPT=1"))
                .is_none()
        );
    }
    #[test]
    fn link_nodes_v3000_keep_sparse_ids_ranges_and_directed_boundaries() {
        let source = include_str!("../../tests/fixtures/molecules/link-nodes-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            source.replace("20 10 20 30", "20 10 -\nM  V30 20 30"),
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&source).unwrap();
            assert_eq!(m.bonds.len(), 4);
            assert_eq!(
                m.chemistry.unwrap().link_nodes,
                [
                    super::LinkNode {
                        atom: 1,
                        min: 1,
                        max: 4,
                        outside: vec![0, 2]
                    },
                    super::LinkNode {
                        atom: 3,
                        min: 2,
                        max: 3,
                        outside: vec![2, 4]
                    }
                ]
            );
        }
        for bad in [
            "LINKNODE 0 4 2 20 10 20 30",
            "LINKNODE 5 4 2 20 10 20 30",
            "LINKNODE 1 4 0",
            "LINKNODE 1 4 3 20 10 20 30 20 40",
            "LINKNODE 1 4 2 20 10",
            "LINKNODE 1 4 2 20 10 30 40",
            "LINKNODE 1 4 2 20 10 20 50",
            "LINKNODE 1 4 2 20 10 20 20",
            "LINKNODE 1 4 2 20 10 20 10",
            "LINKNODE 1 4 1 20 999",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("LINKNODE 1 4 2 20 10 20 30", bad))
                    .is_none(),
                "{bad}"
            );
        }
        let m = crate::molecules::molfile(
            &source.replace("LINKNODE 1 4 2 20 10 20 30", "LINKNODE 1 4 1 20 30"),
        )
        .unwrap();
        assert_eq!(m.chemistry.unwrap().link_nodes[0].outside, [2]);
    }

    #[cfg(feature = "native-chemistry")]
    #[test]
    fn link_nodes_native_input_strips_only_annotations_and_preserves_alias_payloads() {
        for source in [
            include_str!("../../tests/fixtures/molecules/link-nodes-v2000.mol"),
            include_str!("../../tests/fixtures/molecules/link-nodes-v3000.mol"),
        ] {
            let out = super::without_layout_annotations(source, false).unwrap();
            assert!(!out.contains("M  LIN") && !out.contains("M  V30 LINKNODE"));
            let m = crate::molecules::molfile(&out).unwrap();
            let raw = crate::molecules::molfile(source).unwrap();
            assert_eq!(m.atoms, raw.atoms);
            assert_eq!(m.bonds, raw.bonds);
            assert!(m.chemistry.unwrap().link_nodes.is_empty());
        }
        let source = include_str!("../../tests/fixtures/molecules/link-nodes-v2000.mol")
            .replace("M  END", "A    1\nM  LIN is an alias\nM  END");
        let out = super::without_layout_annotations(&source, false).unwrap();
        assert!(out.contains("A    1\nM  LIN is an alias"));
        assert_eq!(
            crate::molecules::molfile(&out)
                .unwrap()
                .chemistry
                .unwrap()
                .atoms[0]
                .ctfile_alias
                .as_deref(),
            Some("M  LIN is an alias")
        );
    }
    #[test]
    fn multi_attachment_v3000_keeps_modes_sparse_membership_and_first_record() {
        use super::AttachmentMode::{All, Any};
        let source = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            source.replace("300 400 500)", "300 -\nM  V30 400 500)"),
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&source).unwrap();
            assert_eq!(m.atoms.len(), 11);
            assert_eq!(m.bonds.len(), 6);
            assert_eq!(m.orders, [9, 1, 1, 1, 1, 1]);
            let c = m.chemistry.unwrap();
            assert_eq!(
                c.attachments,
                [
                    super::MultiAttachment {
                        bond: 0,
                        mode: All,
                        atoms: vec![2, 3, 4]
                    },
                    super::MultiAttachment {
                        bond: 3,
                        mode: Any,
                        atoms: vec![7, 8, 9]
                    },
                ]
            );
            assert!(c.atoms[..10]
                .iter()
                .all(|a| a.displayed_hydrogens().is_none()));
            assert_eq!(c.atoms[10].displayed_hydrogens(), Some(4));
        }
        for bad in [
            "ENDPTS=(2 300 400 500)",
            "ENDPTS=(3 300 300 500)",
            "ENDPTS=(3 0 400 500)",
            "ENDPTS=(3 300 400 999)",
            "ENDPTS=(0)",
            "ENDPTS=(65 300)",
            "ENDPTS=(3 300 400 500) ENDPTS=(1 300)",
            "",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("ENDPTS=(3 300 400 500)", bad)).is_none(),
                "{bad}"
            );
        }
        for bad in [
            "ATTACH=NONE",
            "ATTACH=ALL ATTACH=ANY",
            "ATTACH=ALL CFG=1",
            "",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("ATTACH=ALL", bad)).is_none(),
                "{bad}"
            );
        }
        assert!(crate::molecules::molfile(
            &source.replace("100 * -3 1 0 0", "100 * -3 1 0 0 ENDPTS=(1 300) ATTACH=ANY")
        )
        .is_none());
    }

    #[cfg(feature = "native-chemistry")]
    #[test]
    fn multi_attachment_native_input_normalizes_only_verified_endpoint_lists() {
        let source = include_str!("../../tests/fixtures/molecules/multi-attachment-v3000.mol");
        let m = crate::molecules::molfile(source).unwrap();
        let normalized = super::layout_attachments(source, m.chemistry.as_ref().unwrap()).unwrap();
        assert!(normalized.contains("11 9 100 200 ENDPTS=(3 3 4 5) ATTACH=ALL"));
        assert!(normalized.contains("44 1 600 700 ENDPTS=(3 8 9 10) ATTACH=ANY"));
        assert!(normalized.contains("M  V30 1100 C 0 -4 0 0"));
        assert!(super::layout_attachments(
            &source.replace("ATTACH=ALL", ""),
            m.chemistry.as_ref().unwrap()
        )
        .is_none());
        let quoted = source.replace("300 C -4 0 0 0", "300 \"NOT [C,N]\" -4 0 -\nM  V30 0 0");
        let quoted_model = crate::molecules::molfile(&quoted).unwrap();
        let normalized =
            super::layout_attachments(&quoted, quoted_model.chemistry.as_ref().unwrap()).unwrap();
        assert!(normalized.contains("300 \"NOT [C,N]\" -4 0 -\nM  V30 0 0"));
        let mut wrong = m.chemistry.unwrap();
        wrong.attachments[0].atoms.swap(0, 1);
        assert!(super::layout_attachments(source, &wrong).is_none());
    }

    #[test]
    fn hydrogen_bonds_v3000_keep_type_display_options_and_first_record() {
        use super::BondDisplay;
        let source = include_str!("../../tests/fixtures/molecules/hydrogen-bonds-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{source}"),
        ] {
            let m = crate::molecules::molfile(&source).unwrap();
            assert_eq!(m.orders, [10, 10, 10]);
            assert_eq!(m.bonds, [(0, 1), (2, 3), (4, 5)]);
            let c = m.chemistry.unwrap();
            assert_eq!(
                c.bond_display,
                [
                    BondDisplay::Default,
                    BondDisplay::Hydrogen1,
                    BondDisplay::Hydrogen2
                ]
            );
            assert_eq!(
                c.atoms
                    .iter()
                    .map(|a| a.displayed_hydrogens())
                    .collect::<Vec<_>>(),
                [Some(3), Some(2), Some(3), Some(2), Some(3), Some(2)]
            );
        }
        for change in [
            "DISP=UNKNOWN",
            "DISP=COORD",
            "DISP=DATIVE",
            "DISP=HBOND1 DISP=HBOND2",
            "DISP=HBOND1 CFG=1",
            "DISP=(HBOND1)",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("DISP=HBOND1", change)).is_none(),
                "{change}"
            );
        }
        assert!(crate::molecules::molfile(&source.replace("22 10 30 40", "22 1 30 40")).is_none());
        assert!(crate::molecules::molfile(
            &source.replace("10 N -2 2 0 0", "10 N -2 2 0 0 DISP=HBOND1")
        )
        .is_none());
    }
    #[test]
    fn bond_topology_v3000_retains_sparse_constraints_and_bounds_properties() {
        use super::BondTopology;
        let source = include_str!("../../tests/fixtures/molecules/bond-topology-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{source}"),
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
        }
        for value in ["TOPO=3", "TOPO=-1", "TOPO=x", "TOPO=1 TOPO=2", "TOPO=(1 1)"] {
            assert!(
                crate::molecules::molfile(&source.replace("TOPO=1", value)).is_none(),
                "{value}"
            );
        }
        assert!(crate::molecules::molfile(
            &source.replace("10 C -2 3 0 0", "10 C -2 3 0 0 TOPO=1")
        )
        .is_none());
    }
    #[test]
    fn query_bonds_v3000_preserve_sparse_ids_and_refuse_ambiguous_stereo() {
        let source = include_str!("../../tests/fixtures/molecules/query-bonds-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            format!("{source}$$$$\n{source}"),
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
        }
        for bond in [
            "11 5 10 20 CFG=1",
            "11 6 10 20 CFG=2",
            "11 7 10 20 CFG=3",
            "11 8 10 20 CFG=1",
            "11 0 10 20",
            "11 11 10 20",
            "11 5 10 99",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("11 5 10 20", bond)).is_none(),
                "{bond}"
            );
        }
    }
    #[test]
    fn atom_list_v3000_keeps_members_exclusions_and_continuations() {
        let source = include_str!("../../tests/fixtures/molecules/atom-list-v3000.mol");
        for source in [
            source.to_owned(),
            source.replace('\n', "\r\n"),
            source.replace("[C,N]", "[C,-\nM  V30 N]"),
            format!("{source}$$$$\n{source}"),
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
                assert_eq!(a.atom_list, Some(super::AtomList { elements, exclude }));
                assert_eq!(a.displayed_hydrogens(), None);
                assert_eq!(m.atoms[i + 1].element, "*");
            }
        }
    }
    #[test]
    fn atom_list_v3000_refuses_invalid_symbols_and_unbounded_lists() {
        let source = include_str!("../../tests/fixtures/molecules/atom-list-v3000.mol");
        for symbol in [
            "[]",
            "[C,]",
            "[,N]",
            "[C,A]",
            "[13C,N]",
            "[C,N",
            "NOT C",
            "NOT [C,N]",
            "[C,\u{7}N]",
        ] {
            assert!(
                crate::molecules::molfile(&source.replace("[C,N]", symbol)).is_none(),
                "{symbol}"
            );
        }
        let oversized = format!("[{}]", vec!["Og"; 65].join(","));
        assert!(crate::molecules::molfile(&source.replace("[C,N]", &oversized)).is_none());
    }
    use super::*;
    #[test]
    fn rgroup_v3000_usage_keeps_all_members_sparse_ids_and_first_record() {
        let source = include_str!("../../tests/fixtures/molecules/rgroup-v3000.mol");
        for source in [source.to_owned(), source.replace('\n', "\r\n")] {
            let m = parse("groups.sdf", &format!("{source}$$$$\n{source}")).unwrap();
            assert_eq!(m.records, 2);
            let c = m.chemistry.unwrap();
            assert_eq!(c.atoms[1].r_groups, [7]);
            assert_eq!(c.atoms[2].r_groups, [3, 12]);
            assert!(c.atoms[3].r_groups.is_empty());
            assert_eq!(c.atoms[4].r_groups, [7]);
            assert!(c.atoms[1..]
                .iter()
                .all(|a| a.query == Some(AtomQuery::RGroup)
                    && a.isotope.is_none()
                    && a.displayed_hydrogens().is_none()));
        }
        for groups in [
            "1",
            "(2 7)",
            "(1 7 12)",
            "(1 0)",
            "(1 -1)",
            "(1 4294967296)",
            "(65 7)",
            "(1 x)",
        ] {
            assert!(
                parse("groups.mol", &source.replace("(1 7)", groups)).is_none(),
                "{groups}"
            );
        }
        assert!(parse("groups.mol", &source.replace("20 R#", "20 C")).is_none());
        assert!(parse(
            "groups.mol",
            &source.replace("(1 7)", "(1 7) RGROUPS=(1 8)")
        )
        .is_none());
    }
    #[test]
    fn dative_v3000_sparse_ids_keep_direction_valence_and_first_record() {
        let source = include_str!("../../tests/fixtures/molecules/cisplatin-dative-v3000.mol");
        let model =
            crate::molecules::parse("platin.sdf", &(source.to_owned() + "$$$$\n" + FIXTURE))
                .unwrap();
        assert_eq!(model.records, 2);
        assert_eq!(model.bonds, [(0, 1), (1, 2), (3, 1), (4, 1)]);
        assert_eq!(model.orders, [1, 1, 9, 9]);
        let chemistry = model.chemistry.unwrap();
        assert_eq!(chemistry.atoms[1].displayed_hydrogens(), Some(0));
        assert_eq!(chemistry.atoms[3].displayed_hydrogens(), Some(3));
        assert_eq!(chemistry.atoms[4].displayed_hydrogens(), Some(3));
        for invalid in [
            "3 9 40 20 CFG=1",
            "3 9 40 20 CFG=2",
            "3 9 40 20 CFG=3",
            "3 11 40 20",
        ] {
            assert!(crate::molecules::parse(
                "invalid.sdf",
                &(source.replace("3 9 40 20", invalid) + "$$$$\n" + FIXTURE)
            )
            .is_none());
        }
    }
    use crate::molecules::{parse, raster};

    const FIXTURE: &str = include_str!("../../tests/fixtures/molecules/acetate-v3000.mol");
    const ENHANCED: &str = include_str!("../../tests/fixtures/molecules/enhanced-stereo-v3000.mol");

    #[cfg(feature = "native-chemistry")]
    #[test]
    fn enhanced_stereo_layout_projection_keeps_physical_graph_lines_and_source_model() {
        for source in [
            ENHANCED.to_owned(),
            ENHANCED
                .replace("BEGIN COLLECTION", "BEGIN -\nM  V30 COLLECTION")
                .replace("ATOMS=(2 20 40)", "ATOMS=(2 20 -\nM  V30 40)")
                .replace("END COLLECTION", "END -\nM  V30 COLLECTION"),
        ] {
            let original = parse("groups.mol", &source).unwrap();
            let projected = without_collections(&source).unwrap();
            let graph = parse("graph.mol", &projected).unwrap();
            assert_eq!(graph.atoms, original.atoms);
            assert_eq!(graph.bonds, original.bonds);
            assert_eq!(graph.orders, original.orders);
            assert_eq!(
                graph.chemistry.as_ref().unwrap().bonds,
                original.chemistry.as_ref().unwrap().bonds
            );
            assert!(graph.chemistry.unwrap().stereo_groups.is_empty());
            assert!(!projected.contains("STERAC"));
            assert!(projected.contains("M  V30 1 1 20 10 CFG=3"));
        }
    }

    #[test]
    fn enhanced_stereo_v3000_maps_atom_ids_and_preserves_independent_groups() {
        for (name, kind, number) in [
            ("STEABS", StereoKind::Absolute, 0),
            ("STERAC1", StereoKind::And, 1),
            ("STEREL27", StereoKind::Or, 27),
        ] {
            let model = parse(
                "groups.sdf",
                &(ENHANCED.replace("STERAC1", name) + "$$$$\n" + FIXTURE),
            )
            .unwrap();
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
            assert!(!chemistry.notice_needed(Notice::Stereochemistry, true));
            assert!(chemistry.notice_needed(Notice::Stereochemistry, false));
            assert_eq!(
                chemistry.bonds,
                [
                    BondMark::Down,
                    BondMark::None,
                    BondMark::None,
                    BondMark::Up,
                    BondMark::None
                ]
            );
        }
        let source = ENHANCED.replace(
            "STERAC1 ATOMS=(2 20 40)",
            "STERAC1 ATOMS=(1 20)\nM  V30 MDLV30/STERAC1 ATOMS=(1 40)",
        );
        assert_eq!(
            parse("split.mol", &source)
                .unwrap()
                .chemistry
                .unwrap()
                .stereo_groups[0]
                .atoms,
            [1, 3]
        );
        let source = source.replace("STERAC1 ATOMS=(1 40)", "STEREL1 ATOMS=(1 40)");
        assert_eq!(
            parse("separate.mol", &source)
                .unwrap()
                .chemistry
                .unwrap()
                .stereo_groups
                .len(),
            2
        );
        let model = parse("missing.mol", &ENHANCED.replace(" CFG=3", "")).unwrap();
        assert!(model
            .chemistry
            .unwrap()
            .notice_needed(Notice::Stereochemistry, true));
    }

    #[test]
    fn enhanced_stereo_v3000_refuses_overlapping_or_invalid_members() {
        for group in [
            "STERAC1 ATOMS=(2 20 20)",
            "STERAC1 ATOMS=(2 20 99)",
            "STERAC0 ATOMS=(2 20 40)",
            "STERAC1 ATOMS=(0)",
            "STERAC1 ATOMS=(1 20)\nM  V30 MDLV30/STEREL1 ATOMS=(1 20)",
        ] {
            let source = ENHANCED.replace("STERAC1 ATOMS=(2 20 40)", group);
            assert!(
                parse("invalid.sdf", &(source + "$$$$\n" + FIXTURE)).is_none(),
                "{group}"
            );
        }
    }
    #[test]
    fn v3000_native_labels_and_bond_cfg_are_distinct_from_query_and_atom_parity() {
        let m = parse(
            "labels.mol",
            &FIXTURE.replace("99 1 10 20", "99 1 10 20 CFG=3"),
        )
        .unwrap();
        let c = m.chemistry.unwrap();
        assert_eq!(c.atoms[0].isotope, Some(13.));
        assert_eq!(c.atoms[3].charge, -1);
        assert_eq!(c.bonds[0], BondMark::Down);
        assert!(!c.undrawn_stereo);
        let s = source(
            &["1 N 0 0 0 42 HCOUNT=3 CFG=2 RAD=2", "2 D 1 0 0 0"],
            &["1 1 1 2 CFG=1"],
        );
        let c = parse("query.mol", &s).unwrap().chemistry.unwrap();
        assert_eq!(c.atoms[0].mapping, 42);
        assert_eq!(c.atoms[0].radical, 2);
        assert_eq!(c.atoms[0].hydrogens, None);
        assert!(c.undrawn_labels && c.undrawn_stereo);
        assert_eq!(c.atoms[1].isotope, Some(2.));
        assert!(parse("bad.mol", &s.replace("1 1 1 2 CFG=1", "1 3 1 2 CFG=1")).is_none());
    }
    fn source(atoms: &[&str], bonds: &[&str]) -> String {
        format!("fixture\n\n\n  0  0  0     0  0            999 V3000\nM  V30 BEGIN CTAB\nM  V30 COUNTS {} {} 0 0 0\nM  V30 BEGIN ATOM\n{}\nM  V30 END ATOM\nM  V30 BEGIN BOND\n{}M  V30 END BOND\nM  V30 END CTAB\nM  END\n",
            atoms.len(), bonds.len(),
            atoms.iter().map(|row| format!("M  V30 {row}")).collect::<Vec<_>>().join("\n"),
            bonds.iter().map(|row| format!("M  V30 {row}\n")).collect::<String>())
    }

    #[test]
    fn v3000_coordinates_identifiers_and_bond_orders_reach_the_native_renderer() {
        let read = parse("acetate.mol", FIXTURE).unwrap();
        assert_eq!(
            read.name.as_deref(),
            Some("acetate (native preview fixture)")
        );
        assert_eq!(read.total_atoms, 4);
        assert_eq!(read.atoms[0].position, [-1.5, 0., 0.]);
        assert_eq!(read.atoms[3].element, "O");
        assert_eq!(read.bonds, [(0, 1), (1, 2), (1, 3)]);
        assert_eq!(read.orders, [1, 2, 1]);
        assert_eq!(read.notices, [Notice::ChemicalAnnotations]);
        let image = raster::render(
            &read,
            raster::Camera::default(),
            raster::Style::BallAndStick,
            240,
            180,
        )
        .unwrap();
        assert!(image.rgba.chunks_exact(4).any(|pixel| pixel[3] != 0));
        let all_orders = source(
            &[
                "5 C 0 0 0 0",
                "2 N 1 0 0 0",
                "9 O 2 0 0 0",
                "8 C 3 0 0 0",
                "6 C 4 0 0 0",
            ],
            &["5 1 5 2", "10 2 2 9", "1 3 9 8", "8 4 8 6"],
        );
        assert_eq!(
            parse("orders.mol", &all_orders).unwrap().orders,
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn v3000_continuations_quotes_crlf_and_case_do_not_change_the_geometry() {
        let value = FIXTURE
            .replace("BEGIN CTAB", "BEGIN CTAB \"named \"\"example\"\"\"")
            .replace("10 C -1.5", "10 \"C\" -1.5")
            .replace("MASS=13", "MA-\nM  V30 SS=13")
            // One dash is the negative sign; the second continues the line.
            .replace("CHG=-1", "CHG=--\nM  V30 1")
            .replace("V30", "v30")
            .replace("COUNTS", "counts")
            .replace('\n', "\r\n");
        assert_eq!(parse("acetate.mol", &value), parse("acetate.mol", FIXTURE));
        assert_eq!(
            tokens("KEY=\"a \"\"quoted\"\" value\" ATOMS=(2 10 20)").unwrap(),
            ["KEY=a \"quoted\" value", "ATOMS=(2 10 20)"]
        );
        let joined = "M  V30 \"partial-\nM  V30 value\"";
        assert_eq!(
            Reader {
                lines: joined.lines(),
                count: 0
            }
            .values()
            .unwrap(),
            ["partialvalue"]
        );
    }

    #[test]
    fn v3000_one_unbonded_atom_accepts_an_omitted_or_empty_bond_block() {
        let value = source(&["71 Xe 1.5 -2.5 3.5 0"], &[]);
        let read = parse("x.mol", &value).unwrap();
        assert_eq!(read.atoms[0].position, [1.5, -2.5, 3.5]);
        assert!(read.bonds.is_empty() && read.notices.is_empty());
        assert_eq!(
            parse(
                "x.mol",
                &value.replace("M  V30 BEGIN BOND\nM  V30 END BOND\n", "")
            ),
            Some(read)
        );
        let isotope = parse("d.mol", &source(&["71 D 0 0 0 0"], &[])).unwrap();
        assert_eq!(isotope.atoms[0].element, "H");
        assert_eq!(isotope.notices, [Notice::ChemicalAnnotations]);
    }

    #[test]
    fn v3000_stereochemical_and_scalar_annotations_are_explicit_preview_notices() {
        let group = "M  V30 BEGIN COLLECTION\nM  V30 MDLV30/STEREL1 ATOMS=(2 10 20)\nM  V30 END COLLECTION\n";
        let value = FIXTURE
            .replace("COUNTS 4 3 0 0 0", "COUNTS 4 3 0 0 1 REGNO=123456789")
            .replace("20 C 0 0 0 0", "20 C 0 0 0 7 CFG=2 VAL=4 HCOUNT=1")
            .replace("99 1 10 20", "99 1 10 20 CFG=1 TOPO=1")
            .replace("M  V30 END CTAB", &format!("{group}M  V30 END CTAB"));
        let read = parse("stereo.mol", &value).unwrap();
        assert_eq!(
            read.notices,
            [Notice::ChemicalAnnotations, Notice::Stereochemistry]
        );
        assert_eq!(read.bonds, parse("acetate.mol", FIXTURE).unwrap().bonds);
        for kind in ["MDLV30/STEABS", "MDLV30/STERAC5", "MDLV30/STEREL1"] {
            let outside = FIXTURE.replace(
                "M  END",
                &format!("{}M  END", group.replace("MDLV30/STEREL1", kind)),
            );
            assert!(parse("outside.mol", &outside)
                .unwrap()
                .notices
                .contains(&Notice::Stereochemistry));
        }
        for bad in [
            "ATOMS=(2 10 999)",
            "ATOMS=(3 10 20)",
            "ATOMS=(2 10 10)",
            "ATOMS=(0)",
            "ATOMS=(1 10",
        ] {
            assert!(parse("bad.mol", &value.replace("ATOMS=(2 10 20)", bad)).is_none());
        }
    }

    #[test]
    fn v3000_rejects_count_id_endpoint_order_and_numeric_corruption() {
        for (from, to) in [
            ("COUNTS 4 3", "COUNTS 3 3"),
            ("COUNTS 4 3", "COUNTS 5 3"),
            ("COUNTS 4 3", "COUNTS 4 2"),
            ("COUNTS 4 3", "COUNTS 4 4"),
            ("40 O", "30 O"),
            ("10 C", "0 C"),
            ("7 1 20 40", "8 1 20 40"),
            ("7 1 20 40", "7 1 20 99"),
            ("7 1 20 40", "7 1 20 20"),
            ("7 1 20 40", "7 1 20 10"),
            ("8 2 20 30", "8 11 20 30"),
            ("0.7 1.2", "NaN 1.2"),
            ("0.7 1.2", "inf 1.2"),
            ("0.7 1.2", "1000001 1.2"),
            ("0.7 1.2", "1e50 1.2"),
            ("CHG=-1", "CHG=-16"),
            ("CHG=-1", "CHG=1 CHG=2"),
            ("MASS=13", "MASS=NaN"),
            ("MASS=13", "MASS=-1"),
            ("CHG=-1", "RAD=4"),
            ("CHG=-1", "CFG=4"),
            ("COUNTS 4 3 0 0 0", "COUNTS 4 3 0 0 3"),
            ("40 O 0.7 -1.2 0 0", "40 O 0.7 -1.2 0 -1"),
        ] {
            assert_ne!(
                FIXTURE.replace(from, to),
                FIXTURE,
                "bad fixture mutation {from}"
            );
            assert!(
                parse("bad.mol", &FIXTURE.replace(from, to)).is_none(),
                "accepted {to}"
            );
        }
    }

    #[test]
    fn v3000_requires_complete_blocks_and_never_borrows_from_later_sdf_records() {
        let lines: Vec<_> = FIXTURE.lines().collect();
        for end in 0..lines.len() {
            let truncated = lines[..end].join("\n");
            assert!(
                parse("short.mol", &truncated).is_none(),
                "accepted prefix {end}"
            );
            assert!(
                parse("short.sdf", &format!("{truncated}\n$$$$\n{FIXTURE}")).is_none(),
                "crossed record {end}"
            );
        }
        for marker in [
            "M  V30 END ATOM\n",
            "M  V30 END BOND\n",
            "M  V30 END CTAB\n",
            "M  END\n",
        ] {
            assert!(parse("bad.mol", &FIXTURE.replace(marker, "")).is_none());
        }
        assert!(parse("bad.mol", &FIXTURE.replace("M  END", "M  V30 -\nM  END")).is_none());
        assert!(parse(
            "bad.mol",
            &FIXTURE.replace("MASS=13", "MASS=-\nwrong prefix13")
        )
        .is_none());
        assert!(parse(
            "bad.mol",
            &FIXTURE.replace("M  V30 BEGIN BOND", "M  V30 BEGIN ATOM")
        )
        .is_none());
    }

    #[test]
    fn v3000_sdf_metadata_and_following_records_keep_the_first_model_identity() {
        let other = FIXTURE
            .replace("acetate (native preview fixture)", "later molecule")
            .replace("-1.5", "99.0");
        let data = ">  <COMMENT>\ncontains V3000 and $$$$ inside a value\n\n";
        for value in [
            format!("{FIXTURE}{data}$$$$\n{other}"),
            format!("{FIXTURE}{data}$$$$\n{other}$$$$\n"),
        ] {
            let model = parse("molecules.sdf", &value).unwrap();
            assert_eq!(model.records, 2);
            assert_eq!(
                model.name.as_deref(),
                Some("acetate (native preview fixture)")
            );
            assert_eq!(model.atoms[0].position, [-1.5, 0., 0.]);
        }
        assert_eq!(
            parse("one.sdf", &format!("{FIXTURE}$$$$\n\n"))
                .unwrap()
                .records,
            1
        );
    }

    #[test]
    fn v3000_more_than_999_atoms_are_supported_with_bounded_declared_counts() {
        let atoms: Vec<String> = (1..=1001)
            .map(|n| format!("{} C {} 0 0 0", n * 10, n))
            .collect();
        let refs: Vec<&str> = atoms.iter().map(String::as_str).collect();
        let read = parse("large.mol", &source(&refs, &[])).unwrap();
        assert_eq!(read.atoms.len(), 1001);
        assert_eq!(read.atoms.last().unwrap().position[0], 1001.);
        for counts in [
            "50001 0 0 0 0",
            "4 500001 0 0 0",
            "4294967296 0 0 0 0",
            "0 0 0 0 0",
            "-1 0 0 0 0",
        ] {
            assert!(parse("large.mol", &FIXTURE.replace("4 3 0 0 0", counts)).is_none());
        }
    }

    #[test]
    fn v3000_complex_topology_and_template_features_are_refused_not_relabelled() {
        for value in [
            FIXTURE.replace("4 3 0 0 0", "4 3 1 0 0"),
            FIXTURE.replace("4 3 0 0 0", "4 3 0 1 0"),
            FIXTURE.replace("10 C", "10 [C,A]"),
            FIXTURE.replace("10 C", "10 R0"),
            FIXTURE.replace("10 C", "10 Ala"),
            FIXTURE.replace("99 1 10 20", "99 1 10 20 ENDPTS=(2 20 30) ATTACH=UNKNOWN"),
            FIXTURE.replace(
                "M  V30 END CTAB",
                "M  V30 LINKNODE 1 3 1 10 99\nM  V30 END CTAB",
            ),
            FIXTURE.replace("M  END", "M  V30 BEGIN RGROUP 1\nM  V30 END RGROUP\nM  END"),
        ] {
            assert!(parse("unsupported.mol", &value).is_none());
        }
    }

    #[test]
    fn query_atoms_v3000_keep_sparse_ids_symbols_and_source_annotations() {
        for symbol in ["*", "A", "Q", "R"] {
            let source = FIXTURE.replace("10 C", &format!("10 {symbol}"));
            for source in [source.clone(), source.replace('\n', "\r\n")] {
                let m = parse("query.sdf", &format!("{source}$$$$\n{FIXTURE}")).unwrap();
                assert_eq!(m.records, 2);
                assert_eq!(m.atoms[0].element, "*");
                let c = m.chemistry.unwrap();
                assert_eq!(c.atoms[0].query.unwrap().symbol(), symbol);
                assert_eq!(c.atoms[0].isotope, Some(13.));
                assert_eq!(c.atoms[0].displayed_hydrogens(), None);
                assert!(c.notice_needed(Notice::ChemicalAnnotations, true));
            }
        }
        for (symbol, canonical) in [
            ("\"NOT [H]\"", "A"),
            ("\"NOT [C,H]\"", "Q"),
            ("\"NOT [H,C]\"", "Q"),
        ] {
            let m = parse(
                "query.mol",
                &FIXTURE.replace("10 C", &format!("10 {symbol}")),
            )
            .unwrap();
            assert_eq!(
                m.chemistry.unwrap().atoms[0].query.unwrap().symbol(),
                canonical
            );
        }
        for symbol in ["\"NOT [C,A]\"", "\"NOT []\"", "[C,R0]", "R0"] {
            assert!(parse(
                "query.mol",
                &FIXTURE.replace("10 C", &format!("10 {symbol}"))
            )
            .is_none());
        }
    }

    #[test]
    fn v3000_lexer_bounds_malformed_and_expensive_logical_records() {
        for value in [
            "KEY=\"unfinished",
            "ATOMS=(2 1 2",
            "ATOMS=(2 1 2]",
            "x\0y",
            "x=(((((((((1)))))))))",
        ] {
            assert!(tokens(value).is_none(), "accepted {value}");
        }
        assert!(tokens(&"x ".repeat(MAX_TOKENS + 1)).is_none());
        let long = format!("M  V30 {}-\nM  V30 x", "x".repeat(MAX_LINE));
        assert!(Reader {
            lines: long.lines(),
            count: 0
        }
        .next()
        .is_none());
        let mut reader = Reader {
            lines: "M  V30 END CTAB".lines(),
            count: MAX_LINES,
        };
        assert!(reader.next().is_none());
    }
}

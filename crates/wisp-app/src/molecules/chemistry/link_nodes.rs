//! Repeat annotations on a source atom and its outward boundary bonds.
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkNode {
    pub atom: usize,
    pub min: u32,
    pub max: u32,
    /// Up to two real outside atoms. Both may be omitted on a two-site member.
    pub outside: Vec<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn valid(nodes: &[LinkNode], atoms: usize, bonds: &[(usize, usize)]) -> bool {
        LinkNode::valid_all(
            nodes,
            atoms,
            bonds,
            &vec![super::super::Label::default(); atoms],
        )
    }
    #[test]
    fn link_nodes_metadata_bounds_ranges_and_requires_existing_boundary_edges() {
        let node = LinkNode {
            atom: 1,
            min: 1,
            max: 4,
            outside: vec![0, 2],
        };
        assert!(valid(&[node.clone()], 3, &[(0, 1), (1, 2)]));
        for mutation in 0..6 {
            let mut bad = node.clone();
            match mutation {
                0 => bad.min = 0,
                1 => bad.max = 0,
                2 => bad.outside.clear(),
                3 => bad.outside.push(2),
                4 => bad.outside[0] = 1,
                _ => bad.atom = 3,
            }
            assert!(!valid(&[bad], 3, &[(0, 1), (1, 2)]));
        }
        assert!(!valid(&[node.clone()], 3, &[(0, 1)]));
        assert!(!valid(&[node.clone(), node], 3, &[(0, 1), (1, 2)]));
        let nodes: Vec<_> = (0..129)
            .map(|atom| LinkNode {
                atom,
                min: 1,
                max: u32::MAX,
                outside: vec![129],
            })
            .collect();
        let edges: Vec<_> = (0..129).map(|a| (a, 129)).collect();
        assert!(valid(&nodes[..128], 130, &edges));
        assert!(!valid(&nodes, 130, &edges));
    }
}
impl LinkNode {
    pub const MAX_NODES: usize = 128;
    pub fn label(&self) -> String {
        format!("{}\u{2013}{}", self.min, self.max)
    }

    pub(crate) fn range_width(&self) -> f32 {
        let digits =
            self.min.checked_ilog10().unwrap_or(0) + self.max.checked_ilog10().unwrap_or(0) + 3;
        digits as f32 * 0.75 - 0.25
    }

    pub(crate) fn bracket(inside: [f32; 2], outside: [f32; 2], size: f32) -> Option<[[f32; 2]; 4]> {
        let d = [outside[0] - inside[0], outside[1] - inside[1]];
        let length = d[0].hypot(d[1]);
        if length < 0.001 {
            return None;
        }
        let u = [d[0] / length, d[1] / length];
        let p = [inside[0] + d[0] / 3., inside[1] + d[1] / 3.];
        let at = |side: f32, inward: f32| {
            [
                p[0] - u[1] * side * size - u[0] * inward * size,
                p[1] + u[0] * side * size - u[1] * inward * size,
            ]
        };
        Some([at(-1., 0.4), at(-1., 0.), at(1., 0.), at(1., 0.4)])
    }

    /// A bounded numeric billboard for the depth renderer, with no font runtime.
    pub(crate) fn range_strokes(&self) -> (f32, Vec<[[f32; 2]; 2]>) {
        let text = format!("{}-{}", self.min, self.max);
        (self.range_width(), super::numbers::strokes(&text))
    }

    pub(super) fn valid_all(
        nodes: &[Self],
        atoms: usize,
        bonds: &[(usize, usize)],
        labels: &[super::Label],
    ) -> bool {
        if nodes.is_empty() {
            return true;
        }
        if nodes.len() > Self::MAX_NODES || !nodes.windows(2).all(|p| p[0].atom < p[1].atom) {
            return false;
        }
        let edge = |a: usize, b: usize| (a.min(b), a.max(b));
        let mut required = HashSet::new();
        for node in nodes {
            if node.atom >= atoms
                || node.min == 0
                || node.min > node.max
                || node.outside.len() > 2
                || (node.outside.is_empty()
                    && labels
                        .get(node.atom)
                        .is_none_or(|a| a.attachment_point != Some(super::AttachmentPoint::Both)))
                || node
                    .outside
                    .iter()
                    .enumerate()
                    .any(|(i, a)| *a >= atoms || *a == node.atom || node.outside[..i].contains(a))
            {
                return false;
            }
            for &out in &node.outside {
                required.insert(edge(node.atom, out));
            }
        }
        for &(a, b) in bonds {
            required.remove(&edge(a, b));
        }
        required.is_empty()
    }

    #[cfg(feature = "native-chemistry")]
    pub(crate) fn equivalent(&self, other: &Self) -> bool {
        self.atom == other.atom
            && self.min == other.min
            && self.max == other.max
            && self.outside.len() == other.outside.len()
            && self.outside.iter().all(|a| other.outside.contains(a))
    }
}

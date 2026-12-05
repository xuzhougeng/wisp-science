//! Explicit R-group usage-neighbour to member-site mappings.
use super::{AtomQuery, Label};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentOrder {
    pub atom: usize,
    /// Source neighbour index and member attachment-site number.
    pub sites: Vec<(usize, u32)>,
}
impl AttachmentOrder {
    pub const MAX_GROUPS: usize = 128;
    pub const MAX_SITES: usize = 64;
    pub const MAX_TOTAL: usize = 4096;

    pub(super) fn valid_all(groups: &[Self], labels: &[Label], bonds: &[(usize, usize)]) -> bool {
        if groups.is_empty() {
            return true;
        }
        if groups.len() > Self::MAX_GROUPS
            || groups.iter().map(|g| g.sites.len()).sum::<usize>() > Self::MAX_TOTAL
            || !groups.windows(2).all(|p| p[0].atom < p[1].atom)
        {
            return false;
        }
        let edge = |a: usize, b: usize| (a.min(b), a.max(b));
        let mut required = HashSet::new();
        for group in groups {
            if labels
                .get(group.atom)
                .is_none_or(|a| a.query != Some(AtomQuery::RGroup))
                || !(1..=Self::MAX_SITES).contains(&group.sites.len())
            {
                return false;
            }
            let (mut neighbours, mut numbers) = (HashSet::new(), HashSet::new());
            for &(atom, number) in &group.sites {
                if atom >= labels.len()
                    || atom == group.atom
                    || number == 0
                    || !neighbours.insert(atom)
                    || !numbers.insert(number)
                {
                    return false;
                }
                required.insert(edge(group.atom, atom));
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
            && self.sites.len() == other.sites.len()
            && self.sites.iter().all(|site| other.sites.contains(site))
    }

    pub(crate) fn label(number: u32) -> String {
        format!("AP{number}")
    }
    pub(crate) fn width(number: u32) -> f32 {
        (number.checked_ilog10().unwrap_or(0) + 1) as f32 * 0.75 - 0.25
    }
    pub(crate) fn strokes(number: u32) -> Vec<[[f32; 2]; 2]> {
        super::numbers::strokes(&number.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_orders_metadata_requires_unique_existing_edges_and_bounded_sites() {
        let mut labels = vec![Label::default(); 130];
        for a in &mut labels {
            a.query = Some(AtomQuery::RGroup);
        }
        let groups: Vec<_> = (0..129)
            .map(|atom| AttachmentOrder {
                atom,
                sites: vec![(129, 1)],
            })
            .collect();
        let bonds: Vec<_> = (0..129).map(|a| (a, 129)).collect();
        assert!(AttachmentOrder::valid_all(&groups[..128], &labels, &bonds));
        assert!(!AttachmentOrder::valid_all(&groups, &labels, &bonds));
        let base = AttachmentOrder {
            atom: 1,
            sites: vec![(0, 2), (2, 1)],
        };
        for sites in [
            vec![],
            vec![(0, 0)],
            vec![(1, 1)],
            vec![(130, 1)],
            vec![(0, 1), (0, 2)],
            vec![(0, 1), (2, 1)],
            vec![(3, 1)],
        ] {
            assert!(!AttachmentOrder::valid_all(
                &[AttachmentOrder { atom: 1, sites }],
                &labels,
                &[(0, 1), (1, 2)]
            ));
        }
        assert!(AttachmentOrder::valid_all(
            &[base.clone()],
            &labels,
            &[(0, 1), (1, 2)]
        ));
        labels[1].query = None;
        assert!(!AttachmentOrder::valid_all(
            &[base],
            &labels,
            &[(0, 1), (1, 2)]
        ));
        labels[1].query = Some(AtomQuery::RGroup);
        let groups: Vec<_> = (0..65)
            .map(|atom| AttachmentOrder {
                atom,
                sites: (65..129).map(|n| (n, (n - 64) as u32)).collect(),
            })
            .collect();
        let bonds: Vec<_> = (0..65)
            .flat_map(|a| (65..129).map(move |b| (a, b)))
            .collect();
        assert!(AttachmentOrder::valid_all(&groups[..64], &labels, &bonds));
        assert!(!AttachmentOrder::valid_all(&groups, &labels, &bonds));
        let too_many = AttachmentOrder {
            atom: 0,
            sites: (1..=65).map(|n| (n, n as u32)).collect(),
        };
        assert!(!AttachmentOrder::valid_all(
            &[too_many],
            &labels,
            &(1..=65).map(|n| (0, n)).collect::<Vec<_>>()
        ));
    }
}

//! Multi-endpoint bond annotations stay separate from ordinary graph edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentMode {
    All,
    Any,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multi_attachment_metadata_bounds_members_groups_and_total_work() {
        let base = MultiAttachment {
            bond: 0,
            mode: AttachmentMode::Any,
            atoms: vec![1, 2],
        };
        assert!(MultiAttachment::valid_all(&[base.clone()], 3, 1));
        for atoms in [vec![], vec![1, 1], vec![1, 65], (0..65).collect()] {
            let mut bad = base.clone();
            bad.atoms = atoms;
            assert!(!MultiAttachment::valid_all(&[bad], 65, 1));
        }
        assert!(!MultiAttachment::valid_all(
            &[base.clone(), base.clone()],
            3,
            1
        ));
        assert!(!MultiAttachment::valid_all(&[base], 3, 0));
        let many: Vec<_> = (0..65)
            .map(|bond| MultiAttachment {
                bond,
                mode: AttachmentMode::All,
                atoms: (0..64).collect(),
            })
            .collect();
        assert!(MultiAttachment::valid_all(&many[..64], 64, 65));
        assert!(!MultiAttachment::valid_all(&many, 64, 65));
        let groups: Vec<_> = (0..129)
            .map(|bond| MultiAttachment {
                bond,
                mode: AttachmentMode::All,
                atoms: vec![0],
            })
            .collect();
        assert!(MultiAttachment::valid_all(&groups[..128], 1, 129));
        assert!(!MultiAttachment::valid_all(&groups, 1, 129));
    }
}
impl AttachmentMode {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "ALL" => Some(Self::All),
            "ANY" => Some(Self::Any),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Any => "ANY",
        }
    }
    pub(crate) fn colour(self) -> [u8; 3] {
        match self {
            Self::All => [20, 130, 120],
            Self::Any => [169, 103, 20],
        }
    }
    pub(crate) fn dashed(self) -> bool {
        self == Self::Any
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiAttachment {
    /// Source bond row, not a file bond identifier.
    pub bond: usize,
    pub mode: AttachmentMode,
    /// Source atom rows, preserving list order. These do not create graph edges.
    pub atoms: Vec<usize>,
}
impl MultiAttachment {
    pub const MAX_GROUPS: usize = 128;
    pub const MAX_ATOMS: usize = 64;
    pub const MAX_TOTAL: usize = 4096;

    pub(super) fn valid_all(values: &[Self], atoms: usize, bonds: usize) -> bool {
        values.len() <= Self::MAX_GROUPS
            && values.windows(2).all(|p| p[0].bond < p[1].bond)
            && values.iter().map(|a| a.atoms.len()).sum::<usize>() <= Self::MAX_TOTAL
            && values.iter().all(|a| {
                a.bond < bonds
                    && !a.atoms.is_empty()
                    && a.atoms.len() <= Self::MAX_ATOMS
                    && a.atoms
                        .iter()
                        .enumerate()
                        .all(|(i, v)| *v < atoms && !a.atoms[..i].contains(v))
            })
    }

    #[cfg(feature = "native-chemistry")]
    pub(crate) fn same_members(&self, other: &Self) -> bool {
        self.mode == other.mode
            && self.atoms.len() == other.atoms.len()
            && self.atoms.iter().all(|a| other.atoms.contains(a))
    }
}

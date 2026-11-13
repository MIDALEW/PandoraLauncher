/// Identity of a loaded server instance.
///
/// Mirrors `bridge::instance::InstanceID`: the index is the slab slot and the
/// generation guards against stale IDs after an instance is removed and the
/// slot is reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServerInstanceID {
    pub index: usize,
    pub generation: usize,
}

impl ServerInstanceID {
    /// An ID that is guaranteed not to refer to a loaded instance.
    pub fn dangling() -> Self {
        Self {
            index: usize::MAX,
            generation: usize::MAX,
        }
    }

    pub fn is_dangling(self) -> bool {
        self == Self::dangling()
    }
}

/// Identity of one entry inside a server content folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServerContentID {
    pub index: usize,
    pub generation: usize,
}

impl ServerContentID {
    pub fn dangling() -> Self {
        Self {
            index: usize::MAX,
            generation: usize::MAX,
        }
    }

    pub fn is_dangling(self) -> bool {
        self == Self::dangling()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dangling_ids_are_distinct() {
        assert!(ServerInstanceID::dangling().is_dangling());
        assert!(!ServerInstanceID { index: 0, generation: 0 }.is_dangling());
        assert!(ServerContentID::dangling().is_dangling());
    }
}

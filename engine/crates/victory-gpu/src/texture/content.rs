//! Content identity for one live staging allocation, independent of D3D12.
//!
//! A digest can suppress a copy only while it describes the bytes actually
//! accepted by staging. Read validity comes from the memory read, never from
//! whether those bytes happen to be zero.

pub(super) struct Content<H> {
    hash: Option<H>,
    filled: bool,
}

impl<H> Default for Content<H> {
    fn default() -> Self {
        Self {
            hash: None,
            filled: false,
        }
    }
}

impl<H: Copy + Eq> Content<H> {
    pub(super) fn hash(&self) -> Option<H> {
        self.hash
    }

    pub(super) fn filled(&self) -> bool {
        self.filled
    }

    /// Apply a readable snapshot if its contents changed. A failed copy
    /// invalidates the identity: it may have modified only part of staging.
    pub(super) fn apply(&mut self, hash: H, readable: usize, copy: impl FnOnce() -> bool) -> bool {
        if readable == 0 || self.hash == Some(hash) {
            return false;
        }
        self.hash = None;
        self.filled = false;
        if !copy() {
            return false;
        }
        self.hash = Some(hash);
        self.filled = true;
        true
    }

    /// A write-watch refresh does not hash its bytes. Forget an older hash,
    /// but retain that this allocation has contents when the copy succeeds.
    pub(super) fn watched(&mut self, readable: usize, copy: impl FnOnce() -> bool) -> bool {
        if readable == 0 {
            return false;
        }
        self.hash = None;
        self.filled = false;
        self.filled = copy();
        self.filled
    }
}

#[cfg(test)]
mod tests {
    use super::Content;

    // Use the whole tiny image as its identity so the expected contents are
    // independent of the production digest, including its collision policy.
    fn refresh(
        state: &mut Content<[u8; 4]>,
        staging: &mut [u8; 4],
        read: [u8; 4],
        readable: usize,
    ) -> bool {
        state.apply(read, readable, || {
            *staging = read;
            true
        })
    }

    #[test]
    fn valid_zero_clear_replaces_old_sparse_contents() {
        let mut state = Content::default();
        let mut staging = [0xcc; 4];
        assert!(refresh(&mut state, &mut staging, [9, 0, 7, 0], 2));
        assert!(refresh(&mut state, &mut staging, [0; 4], 2));
        assert_eq!(staging, [0; 4]);
        assert_eq!(state.hash(), Some(staging));
        assert!(!refresh(&mut state, &mut staging, [0; 4], 4));
    }

    #[test]
    fn unreadable_snapshot_preserves_contents_and_does_not_poison_the_hash() {
        let mut state = Content::default();
        let mut staging = [0xcc; 4];
        assert!(!refresh(&mut state, &mut staging, [0; 4], 0));
        assert!(!state.filled());
        assert_eq!(state.hash(), None);
        assert!(refresh(&mut state, &mut staging, [4, 3, 2, 1], 4));
        assert!(!refresh(&mut state, &mut staging, [0; 4], 0));
        assert_eq!(staging, [4, 3, 2, 1]);
        assert_eq!(state.hash(), Some(staging));
        assert!(state.filled());
        // Recommitted pages can legitimately contain the same zeros that an
        // unsuccessful read returned; they must now replace the old image.
        assert!(refresh(&mut state, &mut staging, [0; 4], 1));
        assert_eq!(staging, [0; 4]);
    }

    #[test]
    fn watched_then_hashed_refresh_uses_the_current_staging_contents() {
        let mut state = Content::default();
        let mut staging = [0; 4];
        let first = [1, 2, 3, 4];
        assert!(refresh(&mut state, &mut staging, first, 4));
        assert!(state.watched(4, || {
            staging = [8, 7, 6, 5];
            true
        }));
        assert_eq!(state.hash(), None);
        assert!(state.filled(), "unhashed is different from never filled");
        assert!(!state.watched(0, || panic!("an unreadable copy cannot change staging")));
        assert!(state.filled());
        assert!(refresh(&mut state, &mut staging, first, 4));
        assert_eq!(staging, first);
    }

    #[test]
    fn a_failed_copy_cannot_publish_a_content_identity() {
        let mut state = Content::default();
        let mut staging = [0; 4];
        assert!(refresh(&mut state, &mut staging, [1; 4], 4));
        assert!(!state.apply([2; 4], 4, || {
            staging[0] = 2;
            false
        }));
        assert_eq!(state.hash(), None);
        assert!(!state.filled());
        // Even a return to the previously accepted image must copy again:
        // the failed conversion may have changed some of its bytes.
        assert!(refresh(&mut state, &mut staging, [1; 4], 4));
        assert_eq!(staging, [1; 4]);
    }

    #[test]
    fn pooled_storage_starts_with_a_new_content_identity() {
        let mut staging = [3; 4];
        for image in [[0; 4], [3; 4], [0; 4]] {
            let mut state = Content::default();
            assert!(refresh(&mut state, &mut staging, image, 4));
            assert_eq!(staging, image);
            assert!(!state.apply(image, 4, || panic!("unchanged contents were recopied")));
        }
    }
}

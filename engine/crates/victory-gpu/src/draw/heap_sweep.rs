//! Incremental bounds for the bindless buffer views of one descriptor heap.
//! Adapted from Lesloo/longroad 87feabed, based on ProjectLeonida/mandy d367675c
//! (GPL-3.0). The default backend still joins all remembered slots per pass.

use std::sync::Arc;

use super::{HEAP_ROUND, HeapRanges};
use crate::host::ByCopy;

const PARTS: usize = HEAP_ROUND as usize;
type Span<T> = (Arc<T>, u64, u64);

fn copy_key<T>(copy: &Arc<T>) -> usize {
    Arc::as_ptr(copy) as usize
}

pub(super) struct BufferRanges<T> {
    backend: Backend<T>,
}

enum Backend<T> {
    Scan(HeapRanges<Arc<T>>),
    Index(Box<IndexedSweep<T>>),
}

impl<T> BufferRanges<T> {
    pub(super) fn new(indexed: bool) -> Self {
        let backend = if indexed {
            Backend::Index(Box::new(IndexedSweep::default()))
        } else {
            Backend::Scan(HeapRanges(Vec::new()))
        };
        Self { backend }
    }

    pub(super) fn clear(&mut self) {
        match &mut self.backend {
            Backend::Scan(ranges) => ranges.0.clear(),
            Backend::Index(ranges) => ranges.clear(),
        }
    }

    pub(super) fn forget_part(&mut self, part: u32) {
        match &mut self.backend {
            Backend::Scan(ranges) => ranges.forget_part(part, PARTS as u32),
            Backend::Index(ranges) => ranges.forget_part(part),
        }
    }

    pub(super) fn set(&mut self, slot: u32, range: Option<Span<T>>) {
        match &mut self.backend {
            Backend::Scan(ranges) => ranges.set(slot, range),
            Backend::Index(ranges) => ranges.set(slot, range),
        }
    }

    pub(super) fn spans(&mut self) -> Spans<'_, T> {
        match &mut self.backend {
            Backend::Scan(ranges) => {
                let mut scanned: ByCopy<Span<T>> = Default::default();
                let mut views = 0;
                for (copy, from, to) in ranges.ranges() {
                    views += 1;
                    let span = scanned.entry(copy_key(copy)).or_insert_with(|| (copy.clone(), *from, *to));
                    span.1 = span.1.min(*from);
                    span.2 = span.2.max(*to);
                }
                Spans { scanned, indexed: None, views }
            }
            Backend::Index(ranges) => {
                ranges.finish();
                Spans { scanned: ByCopy::default(), indexed: Some(ranges), views: ranges.views() }
            }
        }
    }
}

pub(super) struct Spans<'a, T> {
    scanned: ByCopy<Span<T>>,
    indexed: Option<&'a IndexedSweep<T>>,
    pub(super) views: u32,
}

impl<T> Spans<'_, T> {
    pub(super) fn len(&self) -> usize {
        self.indexed.map_or_else(|| self.scanned.len(), IndexedSweep::len)
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &Span<T>> {
        self.scanned.values().chain(self.indexed.into_iter().flat_map(IndexedSweep::values))
    }
}

const NONE: u32 = u32::MAX;
// A slot is either vacant (0) or contains a member index plus one. The top
// bit marks a slot that was seen in the part we are currently looking at.
const SEEN: u32 = 1 << 31;

#[derive(Default)]
struct Part {
    slots: Vec<u32>,
    revisiting: bool,
}

#[derive(Clone, Copy)]
struct Member {
    copy: u32,
    previous: u32,
    next: u32,
    from: u64,
    to: u64,
}

struct CopySpan<T> {
    span: Span<T>,
    head: u32,
    low_count: u32,
    high_count: u32,
    dirty: bool,
}

impl<T> CopySpan<T> {
    fn include(&mut self, from: u64, to: u64) {
        if self.dirty {
            return;
        }
        if from < self.span.1 {
            self.span.1 = from;
            self.low_count = 0;
        }
        if self.span.2 < to {
            self.span.2 = to;
            self.high_count = 0;
        }
        self.low_count += u32::from(from == self.span.1);
        self.high_count += u32::from(to == self.span.2);
    }

    fn exclude(&mut self, from: u64, to: u64) {
        if self.dirty {
            return;
        }
        self.low_count -= u32::from(from == self.span.1);
        self.high_count -= u32::from(to == self.span.2);
        self.dirty = self.low_count == 0 || self.high_count == 0;
    }
}

/// Slots contain only compact membership indices. Each live copy owns one
/// reference, and its members form a list so losing a unique endpoint only
/// revisits the slots of that copy. Indices are reused after unlinking.
struct IndexedSweep<T> {
    parts: [Part; PARTS],
    members: Vec<Member>,
    vacant_members: Vec<u32>,
    copies: Vec<Option<CopySpan<T>>>,
    vacant_copies: Vec<u32>,
    by_copy: ByCopy<u32>,
    views: u32,
}

impl<T> Default for IndexedSweep<T> {
    fn default() -> Self {
        Self {
            parts: std::array::from_fn(|_| Part::default()),
            members: Vec::new(),
            vacant_members: Vec::new(),
            copies: Vec::new(),
            vacant_copies: Vec::new(),
            by_copy: ByCopy::default(),
            views: 0,
        }
    }
}

impl<T> IndexedSweep<T> {
    fn clear(&mut self) {
        for part in &mut self.parts {
            part.slots.clear();
            part.revisiting = false;
        }
        self.members.clear();
        self.vacant_members.clear();
        self.copies.clear();
        self.vacant_copies.clear();
        self.by_copy.clear();
        self.views = 0;
    }

    /// Retain the old memberships until the part is read again. At the end
    /// of the pass, remove precisely the ones that were not seen anew.
    fn forget_part(&mut self, part: u32) {
        let part = &mut self.parts[part as usize];
        if part.revisiting {
            for slot in &mut part.slots {
                *slot &= !SEEN;
            }
        }
        part.revisiting = true;
    }

    fn set(&mut self, slot: u32, range: Option<Span<T>>) {
        let p = slot as usize % PARTS;
        let at = slot as usize / PARTS;
        let mark = if self.parts[p].revisiting { SEEN } else { 0 };
        let old = self.parts[p].slots.get(at).copied().unwrap_or(0) & !SEEN;
        let Some((owner, from, to)) = range else {
            if old != 0 {
                self.parts[p].slots[at] = 0;
                self.unlink(old - 1);
            }
            return;
        };

        if old != 0 {
            let member = &mut self.members[(old - 1) as usize];
            let copy = self.copies[member.copy as usize].as_mut().unwrap();
            if Arc::ptr_eq(&copy.span.0, &owner) {
                if (member.from, member.to) != (from, to) {
                    copy.exclude(member.from, member.to);
                    (member.from, member.to) = (from, to);
                    copy.include(from, to);
                }
                self.parts[p].slots[at] = old | mark;
                return;
            }
            self.unlink(old - 1);
        }
        let member = self.link(owner, from, to);
        let slots = &mut self.parts[p].slots;
        if slots.len() <= at {
            slots.resize(at + 1, 0);
        }
        slots[at] = (member + 1) | mark;
    }

    fn link(&mut self, owner: Arc<T>, from: u64, to: u64) -> u32 {
        let copies = &mut self.copies;
        let vacant = &mut self.vacant_copies;
        let copy = *self.by_copy.entry(copy_key(&owner)).or_insert_with(|| {
            let new = CopySpan {
                span: (owner, u64::MAX, 0),
                head: NONE,
                low_count: 0,
                high_count: 0,
                dirty: false,
            };
            if let Some(id) = vacant.pop() {
                copies[id as usize] = Some(new);
                id
            } else {
                let id = u32::try_from(copies.len()).expect("too many heap buffer copies");
                copies.push(Some(new));
                id
            }
        });
        let span = copies[copy as usize].as_mut().unwrap();
        let node = Member {
            copy,
            previous: NONE,
            next: span.head,
            from,
            to,
        };
        let index = if let Some(index) = self.vacant_members.pop() {
            self.members[index as usize] = node;
            index
        } else {
            let index = u32::try_from(self.members.len()).expect("too many heap views");
            assert!(index < SEEN - 1, "too many addressable heap views");
            self.members.push(node);
            index
        };
        if span.head != NONE {
            self.members[span.head as usize].previous = index;
        }
        span.head = index;
        span.include(from, to);
        self.views += 1;
        index
    }

    fn unlink(&mut self, index: u32) {
        let member = self.members[index as usize];
        let slot = &mut self.copies[member.copy as usize];
        let copy = slot.as_mut().unwrap();
        if member.previous == NONE {
            copy.head = member.next;
        } else {
            self.members[member.previous as usize].next = member.next;
        }
        if member.next != NONE {
            self.members[member.next as usize].previous = member.previous;
        }
        if copy.head == NONE {
            self.by_copy.remove(&copy_key(&copy.span.0));
            *slot = None;
            self.vacant_copies.push(member.copy);
        } else {
            copy.exclude(member.from, member.to);
        }
        self.vacant_members.push(index);
        self.views -= 1;
    }

    fn finish(&mut self) {
        for p in 0..PARTS {
            if !std::mem::take(&mut self.parts[p].revisiting) {
                continue;
            }
            for at in 0..self.parts[p].slots.len() {
                let slot = &mut self.parts[p].slots[at];
                if *slot & SEEN != 0 {
                    *slot &= !SEEN;
                } else if *slot != 0 {
                    let member = std::mem::take(slot) - 1;
                    self.unlink(member);
                }
            }
        }
        for copy in self.copies.iter_mut().flatten() {
            if !copy.dirty {
                continue;
            }
            (copy.span.1, copy.span.2) = (u64::MAX, 0);
            (copy.low_count, copy.high_count, copy.dirty) = (0, 0, false);
            let mut index = copy.head;
            while index != NONE {
                let member = self.members[index as usize];
                copy.include(member.from, member.to);
                index = member.next;
            }
        }
    }

    fn views(&self) -> u32 {
        self.views
    }

    fn len(&self) -> usize {
        self.by_copy.len()
    }

    fn values(&self) -> impl Iterator<Item = &Span<T>> {
        self.copies.iter().flatten().map(|copy| &copy.span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record<T>(ranges: &mut BufferRanges<T>) -> (u32, Vec<(usize, u64, u64)>) {
        let spans = ranges.spans();
        let mut records: Vec<_> = spans.values().map(|(copy, from, to)| (copy_key(copy), *from, *to)).collect();
        assert_eq!(records.len(), spans.len());
        records.sort_unstable();
        (spans.views, records)
    }

    #[test]
    fn index_matches_scan_through_sparse_revisits_and_remaps() {
        // Separate allocations with the same value must keep separate spans.
        let copies: Vec<_> = (0..22).map(|copy| Arc::new(copy / 2)).collect();
        let [mut scan, mut index] = [BufferRanges::new(false), BufferRanges::new(true)];
        let mut state = 0x73a0_dec5u64;
        let mut random = |below| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 32) as usize) % below
        };
        const SLOTS: u32 = 593;
        for pass in 0..2000 {
            let full = pass % 83 == 0;
            let part = pass % PARTS as u32;
            let revisiting = pass % 3 != 0;
            if full {
                scan.clear();
                index.clear();
            } else if revisiting {
                scan.forget_part(part);
                index.forget_part(part);
            }
            let slots: Vec<u32> = if full {
                (0..SLOTS).collect()
            } else if revisiting {
                (part..SLOTS).step_by(PARTS).filter(|_| random(5) != 0).collect()
            } else {
                Vec::new()
            };
            let changes: Vec<u32> = (0..23).map(|_| random(SLOTS as usize) as u32).collect();
            for slot in slots.into_iter().chain(changes) {
                let range = (random(4) != 0).then(|| {
                    let copy = copies[random(copies.len())].clone();
                    let from = (random(31) * 32) as u64;
                    let to = from + (random(10) * 64) as u64;
                    (copy, from, to)
                });
                scan.set(slot, range.clone());
                index.set(slot, range);
            }
            assert_eq!(record(&mut index), record(&mut scan), "pass {pass}");
        }
    }

    #[test]
    fn index_recomputes_unique_endpoints_and_releases_unseen_copies() {
        let copy = Arc::new(42);
        let key = copy_key(&copy);
        let weak = Arc::downgrade(&copy);
        let mut index = BufferRanges::new(true);
        index.set(3, Some((copy.clone(), 4, 96)));
        index.set(4, Some((copy.clone(), 16, 64)));
        index.set(5, Some((copy, 16, 64)));
        assert_eq!(record(&mut index), (3, vec![(key, 4, 96)]));
        index.forget_part(3);
        assert_eq!(record(&mut index), (2, vec![(key, 16, 64)]));
        assert!(weak.upgrade().is_some());
        index.forget_part(4);
        index.forget_part(5);
        assert_eq!(record(&mut index), (0, Vec::new()));
        assert!(weak.upgrade().is_none());
    }
}

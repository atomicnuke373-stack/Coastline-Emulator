//! GPU copy ordering from byte ranges and the highest earlier reader or
//! writer level at each range, without walking the command history.

use super::{Does, reads_writes};

type Range = (usize, usize);

#[derive(Clone, Copy, Default)]
struct Access {
    read: u32,
    write: u32,
}

impl Access {
    fn max(self, other: Self) -> Self {
        Self {
            read: self.read.max(other.read),
            write: self.write.max(other.write),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Node {
    // Levels are stored plus one. Zero means there was no earlier access.
    /// Highest levels that touch anything in this node.
    any: Access,
    /// Highest levels that cover this entire node.
    all: Access,
}

struct Levels {
    width: usize,
    nodes: Vec<Node>,
}

impl Levels {
    fn new(cells: usize) -> Self {
        let width = cells.next_power_of_two();
        Self {
            width,
            nodes: vec![Node::default(); width * 2],
        }
    }

    fn raise(&mut self, range: Range, access: Access) {
        self.mark(1, (0, self.width), range, access);
    }

    fn mark(&mut self, node: usize, at: Range, range: Range, access: Access) {
        if at.1 <= range.0 || range.1 <= at.0 || range.0 == range.1 {
            return;
        }
        let entry = &mut self.nodes[node];
        entry.any = entry.any.max(access);
        if range.0 <= at.0 && at.1 <= range.1 {
            entry.all = entry.all.max(access);
            return;
        }
        let mid = (at.0 + at.1) / 2;
        self.mark(node * 2, (at.0, mid), range, access);
        self.mark(node * 2 + 1, (mid, at.1), range, access);
    }

    fn maximum(&self, range: Range) -> Access {
        self.query(1, (0, self.width), range)
    }

    fn query(&self, node: usize, at: Range, range: Range) -> Access {
        if at.1 <= range.0 || range.1 <= at.0 || range.0 == range.1 {
            return Access::default();
        }
        let entry = self.nodes[node];
        if range.0 <= at.0 && at.1 <= range.1 {
            return entry.any;
        }
        let mid = (at.0 + at.1) / 2;
        entry
            .all
            .max(self.query(node * 2, (at.0, mid), range))
            .max(self.query(node * 2 + 1, (mid, at.1), range))
    }
}

pub(super) fn plan(steps: &[Does], order: &[usize]) -> Option<Vec<(usize, u32)>> {
    // A fill-only list is already linear. Small and mostly read lists
    // benefit more from the original memoized scan.
    if order.len() < 512 {
        return None;
    }
    let mut copies = 0;
    for &n in order {
        match steps[n] {
            // The reference also defines ordering for zero-size accesses.
            Does::Copy { len: 0, .. } | Does::Fill { len: 0, .. } => return None,
            Does::Copy { .. } => copies += 1,
            _ => {}
        }
    }
    if copies < 32 || copies * order.len() < 524_288 {
        return None;
    }
    Some(indexed(steps, order, copies))
}

fn indexed(steps: &[Does], order: &[usize], copies: usize) -> Vec<(usize, u32)> {
    // Split only at write boundaries. A future write covers either all
    // of a cell or none of it. Readers can be rounded to the cells they
    // touch, so their potentially far more numerous endpoints need no index.
    let mut edges = Vec::with_capacity(2 * copies);
    for &n in order {
        if let Does::Copy { dst, len, .. } = steps[n] {
            edges.extend([dst, dst + len]);
        }
    }
    edges.sort_unstable();
    edges.dedup();
    let cells = edges.len() - 1;
    let range = |(start, end): Range| {
        let first = edges.partition_point(|&x| x <= start).saturating_sub(1);
        let after = edges.partition_point(|&x| x < end).min(cells);
        (first.min(after), after)
    };
    let mut levels = Levels::new(cells);
    let mut out = Vec::with_capacity(order.len());
    for &n in order {
        let Some((read, write)) = reads_writes(&steps[n]) else {
            continue;
        };
        let read = range(read);
        let mut level = levels.maximum(read).write;
        if write.0 < write.1 {
            let write = range(write);
            let before = levels.maximum(write);
            level = level.max(before.read).max(before.write);
            levels.raise(
                write,
                Access {
                    read: 0,
                    write: level + 1,
                },
            );
        }
        levels.raise(
            read,
            Access {
                read: level + 1,
                write: 0,
            },
        );
        out.push((n, level));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::card_steps::order_levels;

    fn trace(size: usize, copy_every: usize, salt: u64) -> Vec<Does> {
        let mut seed = 0xc158_7060_048e_cb4bu64 ^ salt;
        (0..size)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let src = ((seed >> 6) as usize % 2_048) * 64 + (i % 17);
                let len = (seed as usize % 16 + 1) * 16;
                if i.is_multiple_of(copy_every) {
                    Does::Copy {
                        dst: ((seed >> 28) as usize % 2_048) * 64,
                        src,
                        len,
                        asked: true,
                    }
                } else {
                    Does::Fill {
                        src,
                        len,
                        asked: true,
                        to: true,
                    }
                }
            })
            .collect()
    }

    #[test]
    fn range_planning_preserves_copy_levels_and_flanking_reads() {
        for seed in 0..24 {
            let does = trace(1_513, 2 + seed % 13, seed as u64);
            let order: Vec<_> = (0..does.len()).filter(|i| (i + seed) % 17 != 3).collect();
            let copies = order
                .iter()
                .filter(|&&n| matches!(does[n], Does::Copy { .. }))
                .count();
            assert_eq!(
                indexed(&does, &order, copies),
                order_levels(&does, &order, true),
                "seed {seed}"
            );
        }
        let mut does = trace(2_048, 2, 0);
        let order: Vec<_> = (0..does.len()).collect();
        assert_eq!(
            plan(&does, &order).unwrap(),
            order_levels(&does, &order, true)
        );
        does[20] = Does::Fill {
            src: 128,
            len: 0,
            asked: true,
            to: true,
        };
        assert!(plan(&does, &order).is_none());
    }

    #[test]
    #[ignore = "synthetic timing; run explicitly in release mode"]
    fn benchmark_copy_range_planning() {
        use std::hint::black_box;
        for copy_every in [256, 32, 8, 2] {
            let does = trace(7_000, copy_every, 0);
            let order: Vec<_> = (0..does.len()).collect();
            let copies = does.len().div_ceil(copy_every);
            assert_eq!(
                indexed(&does, &order, copies),
                order_levels(&does, &order, true)
            );
            let measure = |planned: bool| {
                let start = std::time::Instant::now();
                for _ in 0..12 {
                    black_box(if planned {
                        indexed(&does, &order, copies)
                    } else {
                        order_levels(&does, &order, true)
                    });
                }
                start.elapsed().as_secs_f64() * 1e6 / 12.0
            };
            for round in 0..5 {
                let (baseline_us, indexed_us) = if round % 2 == 0 {
                    (measure(false), measure(true))
                } else {
                    let index = measure(true);
                    (measure(false), index)
                };
                eprintln!(
                    "copies={copies} round={round} baseline_us={baseline_us:.2} indexed_us={indexed_us:.2}"
                );
            }
        }
    }
}

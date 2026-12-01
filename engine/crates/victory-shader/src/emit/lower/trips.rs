//! Conservative trip proofs for simple scalar induction loops.
//!
//! The trip-count idea and scalar-operand decoding are adapted from
//! VIctory-NVIDIA 1d5362804a736c7b4f4d36857ee3da323c2a9115. This version
//! deliberately accepts only single-block loops, rejects arithmetic
//! overflow, and keeps a lower hard ceiling. Unproven loops keep the
//! existing stage watchdog; no guard is removed.

use std::collections::HashMap;

use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, Inst, Program, Reg, VCC, Value};

/// A static proof never raises a stage guard beyond this many iterations.
/// This is a per-loop bound, not a claim about a whole draw's GPU cost.
pub(super) const TRIP_CEILING: u32 = 1 << 12;

type Defs = HashMap<Value, (usize, Option<usize>)>;

/// Counts for reachable, single-block loops with exactly one self edge.
/// Every other reachable predecessor must be a forward edge, as those
/// are the entries at which the lowerer resets its independent guard.
pub(super) fn find(p: &Program, order: &[usize]) -> HashMap<usize, u32> {
    let mut rank = vec![None; p.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        rank[b] = Some(n);
    }
    let mut defs = Defs::new();
    for (b, block) in p.blocks.iter().enumerate() {
        for phi in &block.phis {
            defs.insert(phi.value, (b, None));
        }
        for (i, inst) in block.insts.iter().enumerate() {
            for &(_, value) in &inst.writes {
                defs.insert(value, (b, Some(i)));
            }
        }
    }
    let mut proven = HashMap::new();
    for &h in order {
        let preds = &p.blocks[h].preds;
        if preds.iter().filter(|&&q| q == h).count() != 1
            || preds
                .iter()
                .any(|&q| q != h && rank[q].is_some() && rank[q] >= rank[h])
        {
            continue;
        }
        if let Some(count) = constant_trip(p, &defs, &rank, h) {
            proven.insert(h, count);
        }
    }
    proven
}

fn constant_trip(p: &Program, defs: &Defs, rank: &[Option<usize>], h: usize) -> Option<u32> {
    let block = &p.blocks[h];
    let Exit::Branch { taken, not_taken } = block.exit else {
        return None;
    };
    if (taken == h) == (not_taken == h) {
        return None;
    }
    let branch = block.insts.last()?;
    let on_set = match branch.name() {
        "s_cbranch_scc1" => true,
        "s_cbranch_scc0" => false,
        _ => return None,
    };
    let condition = branch.read(Reg::Scc)?;
    if defs.get(&condition)?.0 != h {
        return None;
    }
    let cmp = def_inst(p, defs, condition)?;
    let name = cmp.name();
    let (op, counter, bound) = if let Some(op) = name.strip_prefix("s_cmpk_") {
        let Fields::Sop {
            src,
            imm: Some(imm),
            ..
        } = &cmp.fields
        else {
            return None;
        };
        let bound = if op.ends_with("_i32") {
            i32::from(*imm as i16) as u32
        } else {
            u32::from(*imm)
        };
        (op, scalar(cmp, src.first()?)?, bound)
    } else {
        let op = name.strip_prefix("s_cmp_")?;
        let Fields::Sop { src, .. } = &cmp.fields else {
            return None;
        };
        let (a, b) = (src.first()?, src.get(1)?);
        match (constant(p, defs, cmp, a), constant(p, defs, cmp, b)) {
            (None, Some(k)) => (op, scalar(cmp, a)?, k),
            (Some(k), None) => (swapped(op)?, scalar(cmp, b)?, k),
            _ => return None,
        }
    };
    let tested = chain(p, defs, h, counter)?;
    let phi = block.phis.iter().find(|phi| phi.value == tested.phi)?;
    if !matches!(phi.reg, Reg::S(c) if c < VCC) || phi.args.len() != block.preds.len() {
        return None;
    }
    let mut start = None;
    let mut update = None;
    for (&from, &value) in block.preds.iter().zip(&phi.args) {
        if rank[from].is_none() {
            continue;
        }
        if from == h {
            let next = chain(p, defs, h, value)?;
            if next.phi != tested.phi {
                return None;
            }
            update = Some(next);
        } else {
            let value = value_constant(p, defs, value)?;
            if start.is_some_and(|old| old != value) {
                return None;
            }
            start = Some(value);
        }
    }
    let (mut value, update) = (start?, update?);
    for count in 1..=TRIP_CEILING {
        // Both chains execute in this basic block, even on the final
        // iteration. Check every intermediate add/sub, not just the net
        // delta: cancellation must not hide signed or unsigned overflow.
        let test_value = tested.apply(value)?;
        let next = update.apply(value)?;
        if next == value {
            return None;
        }
        let scc = compare(op, test_value, bound)?;
        let destination = if scc == on_set { taken } else { not_taken };
        if destination != h {
            return Some(count);
        }
        value = next;
    }
    None
}

fn def_inst<'p>(p: &'p Program, defs: &Defs, value: Value) -> Option<&'p Inst> {
    let (block, Some(inst)) = defs.get(&value).copied()? else {
        return None;
    };
    p.blocks[block].insts.get(inst)
}

fn scalar(inst: &Inst, operand: &Operand) -> Option<Value> {
    match *operand {
        Operand::Scalar { code, dwords: 1 } if code < VCC => inst.read(Reg::S(code)),
        _ => None,
    }
}

fn compare(op: &str, value: u32, bound: u32) -> Option<bool> {
    Some(match op {
        "eq_i32" | "eq_u32" => value == bound,
        "lg_i32" | "lg_u32" => value != bound,
        "gt_i32" => (value as i32) > (bound as i32),
        "ge_i32" => (value as i32) >= (bound as i32),
        "lt_i32" => (value as i32) < (bound as i32),
        "le_i32" => (value as i32) <= (bound as i32),
        "gt_u32" => value > bound,
        "ge_u32" => value >= bound,
        "lt_u32" => value < bound,
        "le_u32" => value <= bound,
        _ => return None,
    })
}

fn swapped(op: &str) -> Option<&'static str> {
    Some(match op {
        "eq_i32" => "eq_i32",
        "eq_u32" => "eq_u32",
        "lg_i32" => "lg_i32",
        "lg_u32" => "lg_u32",
        "gt_i32" => "lt_i32",
        "ge_i32" => "le_i32",
        "lt_i32" => "gt_i32",
        "le_i32" => "ge_i32",
        "gt_u32" => "lt_u32",
        "ge_u32" => "le_u32",
        "lt_u32" => "gt_u32",
        "le_u32" => "ge_u32",
        _ => return None,
    })
}

fn constant(p: &Program, defs: &Defs, inst: &Inst, operand: &Operand) -> Option<u32> {
    match *operand {
        Operand::Const(c @ 128..=208) => crate::resource::inline(c),
        Operand::Literal(value) => Some(value),
        _ => value_constant(p, defs, scalar(inst, operand)?),
    }
}

fn value_constant(p: &Program, defs: &Defs, value: Value) -> Option<u32> {
    let inst = def_inst(p, defs, value)?;
    let Fields::Sop { src, imm, .. } = &inst.fields else {
        return None;
    };
    match inst.name() {
        "s_movk_i32" => Some(i32::from((*imm)? as i16) as u32),
        "s_mov_b32" => match *src.first()? {
            Operand::Const(c @ 128..=208) => crate::resource::inline(c),
            Operand::Literal(value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

struct Chain {
    phi: Value,
    /// In execution order, starting from `phi`.
    steps: Vec<Arithmetic>,
}

enum Arithmetic {
    AddI32(i32),
    SubI32(i32),
    AddU32(u32),
    SubU32(u32),
}

impl Chain {
    fn apply(&self, mut value: u32) -> Option<u32> {
        for step in &self.steps {
            value = match *step {
                Arithmetic::AddI32(k) => (value as i32).checked_add(k)? as u32,
                Arithmetic::SubI32(k) => (value as i32).checked_sub(k)? as u32,
                Arithmetic::AddU32(k) => value.checked_add(k)?,
                Arithmetic::SubU32(k) => value.checked_sub(k)?,
            };
        }
        Some(value)
    }
}

/// A header phi followed by scalar adds/subtracts of constants, all in
/// this single loop block. Other phi joins, moves, memory, lane values,
/// multiply/carry arithmetic and unusually long chains stay unproven.
fn chain(p: &Program, defs: &Defs, header: usize, mut value: Value) -> Option<Chain> {
    let mut steps = Vec::new();
    // Bound proof work independently of shader size as well as trip count.
    for _ in 0..=64 {
        let (block, index) = defs.get(&value).copied()?;
        if block != header {
            return None;
        }
        let Some(index) = index else {
            steps.reverse();
            return Some(Chain { phi: value, steps });
        };
        let inst = &p.blocks[block].insts[index];
        let Fields::Sop { src, dst, imm, .. } = &inst.fields else {
            return None;
        };
        let (from, operation) = match inst.name() {
            "s_addk_i32" => (
                scalar(inst, dst.as_ref()?)?,
                Arithmetic::AddI32(i32::from((*imm)? as i16)),
            ),
            name @ ("s_add_i32" | "s_add_u32" | "s_sub_i32" | "s_sub_u32") => {
                let (a, b) = (src.first()?, src.get(1)?);
                let (from, k) = match (constant(p, defs, inst, a), constant(p, defs, inst, b)) {
                    (None, Some(k)) => (scalar(inst, a)?, k),
                    (Some(k), None) if name.starts_with("s_add") => (scalar(inst, b)?, k),
                    _ => return None,
                };
                let operation = match name {
                    "s_add_i32" => Arithmetic::AddI32(k as i32),
                    "s_sub_i32" => Arithmetic::SubI32(k as i32),
                    "s_add_u32" => Arithmetic::AddU32(k),
                    "s_sub_u32" => Arithmetic::SubU32(k),
                    _ => unreachable!(),
                };
                (from, operation)
            }
            _ => return None,
        };
        steps.push(operation);
        value = from;
    }
    None
}

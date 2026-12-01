//! Exact integer reference checks for the operations emitted after folding.
//! Inputs remain runtime calls in the module, so constant folding cannot
//! turn the test into a comparison of two already-known constants.

use super::*;

fn program(bits: u32, divisor: u64) -> Module {
    let mut m = Module::default();
    let ty = m.int(bits);
    let void = m.void();
    let input_ty = m.func_ty(ty, vec![]);
    m.ptr(input_ty);
    let input = m.function("input", input_ty, Some(Attr::ReadNone), false);
    let output_ty = m.func_ty(void, vec![ty, ty]);
    m.ptr(output_ty);
    let output = m.function("output", output_ty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();
    let x = m.call(b, input, vec![]);
    let divisor = m.k(ty, bits, divisor);
    let quotient = m.bin(b, Bin::UDiv, x, divisor);
    let remainder = m.bin(b, Bin::URem, x, divisor);
    m.call(b, output, vec![quotient, remainder]);
    m.terminate(b, Term::Ret);
    m
}

/// Interpret the small emitted integer program. The expected values below
/// use Rust's division and remainder directly, independently of the
/// optimizer's decision to emit a shift or mask.
fn execute(m: &Module, input: u64) -> Vec<u64> {
    let mut values = vec![None; m.insts.len()];
    let mut output = Vec::new();
    let value = |values: &[Option<u64>], v: V| match v {
        V::Inst(i) => values[i as usize].expect("defined before use"),
        V::Const(i) => {
            let (ty, constant) = &m.consts[i as usize];
            let Const::Int(x) = constant else { panic!("integer constant") };
            *x as u64 & mask(m.int_bits(*ty).expect("integer type"))
        }
        _ => panic!("an instruction or constant"),
    };
    for &i in &m.blocks[0].body {
        let inst = &m.insts[i as usize];
        let result = match &inst.op {
            Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
                "input" => input & mask(m.int_bits(inst.ty).expect("integer input")),
                "output" => {
                    output = args.iter().map(|&v| value(&values, v)).collect();
                    0
                }
                _ => panic!("a test input or output"),
            },
            Op::Bin(op, a, b) => {
                let (a, b) = (value(&values, *a), value(&values, *b));
                match op {
                    Bin::UDiv => a / b,
                    Bin::URem => a % b,
                    Bin::LShr => a >> b,
                    Bin::And => a & b,
                    _ => panic!("unsigned division, remainder, shift or mask"),
                }
            }
            _ => panic!("an integer binary operation or a test call"),
        };
        values[i as usize] = Some(result);
    }
    output
}

fn count_divisions(m: &Module) -> usize {
    m.blocks
        .iter()
        .flat_map(|b| &b.body)
        .filter(|&&i| {
            matches!(m.insts[i as usize].op, Op::Bin(Bin::UDiv | Bin::URem, _, _))
        })
        .count()
}

#[test]
fn power_of_two_unsigned_operations_match_integer_reference() {
    for bits in [1, 8, 16, 32, 64] {
        for shift in 0..bits {
            let divisor = 1u64 << shift;
            let plain = program(bits, divisor);
            assert_eq!(count_divisions(&plain), 2);
            let inputs: Vec<u64> = if bits <= 8 {
                (0..=mask(bits)).collect()
            } else {
                let mut inputs = vec![
                    0, 1, divisor - 1, divisor, divisor + 1,
                    mask(bits), mask(bits) - 1, 1u64 << (bits - 1),
                    0xAAAA_AAAA_AAAA_AAAA, 0x5555_5555_5555_5555,
                ];
                let mut state = 0x9E37_79B9_7F4A_7C15u64;
                for _ in 0..128 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    inputs.push(state);
                }
                inputs.into_iter().map(|x| x & mask(bits)).collect()
            };
            for passes in [FOLD, FOLD | DEAD | REUSE, ALL] {
                let mut optimized = program(bits, divisor);
                optimized.optimise(passes);
                assert_eq!(count_divisions(&optimized), 0, "bits {bits}, divisor {divisor}");
                // The bitcode really changes, not only the Rust-side result.
                assert_ne!(plain.write(), optimized.write());
                for &x in &inputs {
                    let expected = vec![x / divisor, x % divisor];
                    assert_eq!(execute(&plain, x), expected);
                    assert_eq!(
                        execute(&optimized, x), expected,
                        "bits {bits}, divisor {divisor}, input {x}, passes {passes}",
                    );
                }
            }
        }
    }
}

#[test]
fn power_of_two_reduction_respects_the_fold_switch() {
    let mut m = program(32, 8);
    m.optimise(ALL & !FOLD);
    assert_eq!(count_divisions(&m), 2);
    assert_eq!(execute(&m, u64::from(u32::MAX)), vec![536_870_911, 7]);
}

#[test]
fn power_of_two_reduction_keeps_other_divisors_and_signed_operations() {
    for divisor in [0, 3, 6, 12, 0x8000_0001] {
        let mut m = program(32, divisor);
        m.optimise(ALL);
        assert_eq!(count_divisions(&m), 2, "divisor {divisor}");
        if divisor != 0 {
            assert_eq!(
                execute(&m, u64::from(u32::MAX)),
                vec![u64::from(u32::MAX) / divisor, u64::from(u32::MAX) % divisor],
            );
        }
    }
    let mut m = program(32, 8);
    for inst in &mut m.insts {
        if let Op::Bin(op, _, _) = &mut inst.op
            && *op == Bin::UDiv
        {
            *op = Bin::SDiv;
        }
    }
    m.optimise(ALL);
    assert!(m.blocks[0].body.iter().any(|&i| {
        matches!(m.insts[i as usize].op, Op::Bin(Bin::SDiv, _, _))
    }));
}

#[test]
fn power_of_two_reduction_keeps_runtime_divisors() {
    let mut m = program(32, 8);
    let input = V::Inst(m.blocks[0].body[0]);
    for inst in &mut m.insts {
        if let Op::Bin(Bin::UDiv | Bin::URem, _, divisor) = &mut inst.op {
            *divisor = input;
        }
    }
    m.optimise(ALL);
    assert_eq!(count_divisions(&m), 2);
    for input in [1, 2, 3, 8, 0x8000_0000, 0xFFFF_FFFF] {
        assert_eq!(execute(&m, input), vec![1, 0]);
    }
}

#[test]
fn power_of_two_thread_coordinates_preserve_flat_indices() {
    // These are the division/remainder pairs emitted when a console wave's
    // flat thread id is reconstructed as x/y/z for a fixed thread group.
    for [width, height, depth] in [[8u64, 8, 1], [8, 4, 4], [32, 2, 1], [16, 1, 4]] {
        let mut x = program(32, width);
        let mut y = program(32, height);
        let mut z = program(32, width * height);
        for m in [&mut x, &mut y, &mut z] {
            m.optimise(ALL);
            assert_eq!(count_divisions(m), 0);
        }
        for flat in 0..width * height * depth {
            let x_parts = execute(&x, flat);
            let got = [x_parts[1], execute(&y, x_parts[0])[1], execute(&z, flat)[0]];
            let expected = [flat % width, (flat / width) % height, flat / (width * height)];
            assert_eq!(got, expected);
            assert_eq!(got[0] + width * (got[1] + height * got[2]), flat);
        }
    }
}

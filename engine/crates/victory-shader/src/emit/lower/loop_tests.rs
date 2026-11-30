//! Synthetic ISA regressions for fixed-trip loops and retained watchdogs.
//!
//! Each loop increments a separate floating-point accumulator once per
//! body. Portable tests compare complete emitted DXIL against a translation
//! with an independently specified guard; the strict Windows fixture
//! executes that DXIL and reads the accumulator back from an RGBA32F target.

use super::trips;
use crate::emit::{self, HostShader};
use crate::native::{HwStage, NativeProgram, RootParam, RootType, StageIo};
use crate::{io, ir, resource, structure};

const ADD_ONE: u32 = 0x8102_8102; // s_add_i32 s2, s2, 1
const END: u32 = 0xBF81_0000;

/// Set only this test thread's policy, restoring it even after a panic.
struct Policy(Option<Option<u32>>);

impl Policy {
    fn set(limit: Option<u32>) -> Self {
        Self(emit::LOOP_LIMIT_FOR_TESTS.with(|v| v.replace(Some(limit))))
    }
}

impl Drop for Policy {
    fn drop(&mut self) {
        emit::LOOP_LIMIT_FOR_TESTS.with(|v| v.set(self.0));
    }
}

fn program(start: u32, arithmetic: &[u32], comparison: &[u32], back_on_set: bool) -> Vec<u32> {
    let mut words = vec![
        0xBE82_03FF,
        start,       // s_mov_b32 s2, literal
        0x7E00_0280, // v_mov_b32 v0, 0
    ];
    let header = words.len();
    words.push(0x0600_00F2); // v_add_f32 v0, 1.0, v0
    words.extend_from_slice(arithmetic);
    words.extend_from_slice(comparison);
    let relative = header as i32 - words.len() as i32 - 1;
    words.push(
        (if back_on_set {
            0xBF85_0000
        } else {
            0xBF84_0000
        }) | relative as u16 as u32,
    );
    words.extend([0xF800_180F, 0, END]); // exp mrt0, v0, v0, v0, v0 done vm
    words
}

fn counted(adds: usize, bound: u16) -> Vec<u32> {
    program(
        0,
        &vec![ADD_ONE; adds],
        &[0xB182_0000 | u32::from(bound)],
        false,
    )
}

fn old_counter() -> Vec<u32> {
    program(
        0,
        &[0x8103_8002, ADD_ONE], // s3 = old s2 + 0; s2 += 1
        &[0xB183_0200],          // s_cmpk_eq_i32 s3, 512
        false,
    )
}

fn runtime_bound() -> Vec<u32> {
    program(0, &[ADD_ONE], &[0xBF06_0002], false) // s_cmp_eq_u32 s2, s0
}

fn decoded(words: &[u32]) -> ir::Program {
    let code = words
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<_>>();
    ir::build(&code, false, 4).expect("synthetic GFX10 program decodes")
}

fn proof(words: &[u32]) -> Vec<u32> {
    let p = decoded(words);
    let mut counts = trips::find(&p, &ir::reverse_postorder(&p.blocks))
        .into_values()
        .collect::<Vec<_>>();
    counts.sort_unstable();
    counts
}

fn target() -> emit::container::SigElement {
    emit::container::SigElement {
        name: "SV_Target".into(),
        index: 0,
        kind: 16,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 15,
        half: false,
    }
}

fn pixel(words: &[u32], runtime: bool, limit: Option<u32>) -> HostShader {
    let _policy = Policy::set(limit);
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 4,
        layout: if runtime {
            vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }]
        } else {
            vec![]
        },
        used: vec![],
        io: StageIo::Ps {
            inputs: vec![],
            input_addr: 0,
            db_shader_control: 0,
            patches: vec![],
        },
        code: words.iter().flat_map(|v| v.to_le_bytes()).collect(),
    };
    let p = decoded(words);
    let st = structure::structure(&p).expect("loop structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("loop resources");
    let io = io::raise(&p, &native).expect("loop export");
    let output = emit::container::signature(&[target()], false);
    let bytes = crate::dxbc::build(&[(crate::dxbc::FourCC::OSG1, &output)]);
    let container = crate::dxbc::Container::parse(&bytes).unwrap();
    emit::emit(&container, &native, &p, &st, &io, &res).expect("loop lowers to DXIL")
}

#[test]
fn constant_trips_include_stride_and_preupdate_comparisons() {
    for (adds, bound, expected) in [(1, 64, 64), (1, 256, 256), (4, 1024, 256), (2, 1024, 512)] {
        assert_eq!(
            proof(&counted(adds, bound)),
            [expected],
            "adds={adds}, bound={bound}"
        );
    }
    assert_eq!(proof(&old_counter()), [513]);
    assert_eq!(proof(&counted(1, 4096)), [4096]);
    assert!(proof(&counted(1, 4097)).is_empty());
}

#[test]
fn signed_unsigned_swapped_and_sopk_comparisons_keep_their_meaning() {
    // eq, !=, >, >=, <, <= after incrementing. The branch continues
    // until eq/>/>=, or while !=/</<=. Inclusive relations need 513.
    for (op, back_on_set, expected) in [
        (0, false, 512),
        (1, true, 512),
        (2, false, 513),
        (3, false, 512),
        (4, true, 512),
        (5, true, 513),
    ] {
        for unsigned in [false, true] {
            let sopc = op + if unsigned { 6 } else { 0 };
            let words = program(0, &[ADD_ONE], &[0xBF00_FF02 | sopc << 16, 512], back_on_set);
            assert_eq!(proof(&words), [expected], "SOPC op={sopc}");
            let reverse = [0, 1, 4, 5, 2, 3][op as usize] + if unsigned { 6 } else { 0 };
            let words = program(
                0,
                &[ADD_ONE],
                &[0xBF00_02FF | reverse << 16, 512],
                back_on_set,
            );
            assert_eq!(proof(&words), [expected], "swapped SOPC op={reverse}");
            let sopk = op + if unsigned { 9 } else { 3 };
            let words = program(0, &[ADD_ONE], &[0xB002_0200 | sopk << 23], back_on_set);
            assert_eq!(proof(&words), [expected], "SOPK op={sopk}");
        }
    }
    assert_eq!(
        proof(&program((-512i32) as u32, &[ADD_ONE], &[0xBF04_8002], true)),
        [512]
    );
    assert_eq!(
        proof(&program((-512i32) as u32, &[ADD_ONE], &[0xBF0A_8002], true)),
        [1]
    );
    assert_eq!(
        proof(&program(
            0,
            &[0x8182_8102],
            &[0xBF02_FF02, (-512i32) as u32],
            true
        )),
        [512]
    );
    assert_eq!(
        proof(&program(0, &[0xB782_0002], &[0xB182_0400], false)),
        [512]
    ); // addk 2
}

#[test]
fn wrapping_stalled_and_data_dependent_loops_remain_unproven() {
    // Both would reach the bound by wrapping, which this proof declines.
    for (start, update, bound) in [
        (0x7FFF_FF00, ADD_ONE, 0x8000_0100),
        (0xFFFF_FF00, 0x8002_8102, 0x0000_0100),
    ] {
        assert!(proof(&program(start, &[update], &[0xBF06_FF02, bound], false)).is_empty());
    }
    // Net +1 is not enough: +2 overflows before -1 cancels it.
    for (start, update) in [
        (0x7FFF_FFFE, [0x8102_8202, 0x8182_8102]),
        (0xFFFF_FFFE, [0x8002_8202, 0x8082_8102]),
    ] {
        assert!(proof(&program(start, &update, &[0xBF06_FF02, start + 1], false)).is_empty());
    }
    assert!(
        proof(&counted(2, 513)).is_empty(),
        "unreachable equality target"
    );
    assert!(
        proof(&program(0, &[0x8102_8002], &[0xB182_0200], false)).is_empty(),
        "zero step"
    );
    assert!(
        proof(&runtime_bound()).is_empty(),
        "root data is not a constant"
    );
    let mut loaded = vec![0xF400_00C0, 0xFA00_0000, 0xBF8C_C07F]; // s_load_dword s3
    loaded.extend(program(0, &[ADD_ONE], &[0xBF06_0302], false));
    assert!(proof(&loaded).is_empty(), "memory data is not a constant");
    assert!(
        proof(&counted(65, 650)).is_empty(),
        "proof work has a chain bound"
    );
}

#[test]
fn an_explicit_default_number_has_a_distinct_cache_policy() {
    let _default = Policy::set(None);
    let stage = emit::translation_fingerprint();
    assert_eq!(emit::loop_limit(), emit::DEFAULT_LOOP_LIMIT);
    let _explicit = Policy::set(Some(emit::DEFAULT_LOOP_LIMIT));
    assert_eq!(emit::loop_limit(), emit::DEFAULT_LOOP_LIMIT);
    assert_ne!(stage, emit::translation_fingerprint());
}

#[test]
fn multi_block_loops_and_inconsistent_entries_keep_the_guard() {
    // The explicit forward branch splits the body into two blocks.
    let two_blocks = [
        0xBE82_0380,
        0x7E00_0280,
        0x0600_00F2,
        0xBF82_0000,
        ADD_ONE,
        0xB182_0200,
        0xBF84_FFFB,
        0xF800_180F,
        0,
        END,
    ];
    assert!(proof(&two_blocks).is_empty());
    // Two forward entries: equal starts are safe, different starts are
    // deliberately rejected rather than guessing a worst-case count.
    for second in [0x80, 0x81] {
        let words = [
            0x7E00_0280,
            0xBF06_8000,
            0xBF85_0002,
            0xBE82_0380,
            0xBF82_0001,
            0xBE82_0300 | second,
            0x0600_00F2,
            ADD_ONE,
            0xB182_0200,
            0xBF84_FFFC,
            0xF800_180F,
            0,
            END,
        ];
        assert_eq!(
            proof(&words),
            if second == 0x80 { vec![512] } else { vec![] }
        );
    }
    // The loop's normal exit re-enters it from a second backedge. The
    // lowerer's guard would not reset there, so no static exemption.
    let mut reentry = counted(1, 512);
    reentry.truncate(reentry.len() - 3);
    reentry.push(0xBE82_0380);
    let relative = 3 - reentry.len() as i32 - 1;
    reentry.extend([0xBF82_0000 | relative as u16 as u32, END]);
    assert!(proof(&reentry).is_empty());
}

#[test]
fn inferred_guards_match_complete_explicit_limit_translations() {
    // These expected guards are independent of `trips::find`; compare
    // emitted containers, not a field recording the analysis result.
    for (words, runtime, guard) in [
        (counted(1, 64), false, 128),
        (counted(4, 1024), false, 256),
        (counted(2, 1024), false, 512),
        (old_counter(), false, 513),
        (counted(1, 4096), false, 4096),
        (counted(1, 4097), false, 128),
        (counted(2, 513), false, 128),
        (runtime_bound(), true, 128),
    ] {
        let automatic = pixel(&words, runtime, None);
        let explicit = pixel(&words, runtime, Some(guard));
        assert_eq!(
            automatic.dxil, explicit.dxil,
            "expected emitted guard {guard}"
        );
        if guard > 128 {
            assert_ne!(automatic.dxil, pixel(&words, runtime, Some(128)).dxil);
        }
    }
    let words = counted(2, 1024);
    for limit in [1, 64, 256, emit::DEFAULT_LOOP_LIMIT] {
        assert_ne!(
            pixel(&words, false, Some(limit)).dxil,
            pixel(&words, false, None).dxil,
            "explicit {limit} must override the inferred 512"
        );
    }
}

#[test]
#[ignore = "requires VICTORY_TEST_DXC and VICTORY_TEST_DXV executable paths"]
fn emitted_loop_guards_validate_and_disassemble() {
    for (words, runtime, policy, expected) in [
        (counted(4, 1024), false, None, 256),
        (counted(2, 1024), false, None, 512),
        (old_counter(), false, None, 513),
        (counted(1, 4096), false, None, 4096),
        (counted(1, 4097), false, None, 128),
        (runtime_bound(), true, None, 128),
        (counted(2, 1024), false, Some(64), 64),
        (
            counted(2, 1024),
            false,
            Some(emit::DEFAULT_LOOP_LIMIT),
            emit::DEFAULT_LOOP_LIMIT,
        ),
    ] {
        let dxil = pixel(&words, runtime, policy).dxil;
        let dump = super::image_store_tests::validate_and_dump(&dxil);
        let guards = dump
            .lines()
            .filter(|line| line.contains(" = icmp ult i32 ") || line.contains(" = icmp uge i32 "))
            .collect::<Vec<_>>();
        assert_eq!(guards.len(), 1, "one independent unsigned guard: {dump}");
        assert!(
            guards[0].ends_with(&format!(", {expected}")),
            "wrong guard: {}",
            guards[0]
        );
    }
}

#[cfg(windows)]
fn position_vertex() -> HostShader {
    use emit::bitcode::{Attr, Term};
    let mut shader = emit::shader::Shader::new(false);
    let mut position = target();
    position.name = "POSITION".into();
    position.kind = 0;
    shader.inputs = vec![position.clone()];
    position.name = "SV_Position".into();
    position.kind = 3;
    position.interp = 4;
    shader.outputs = vec![position];
    for column in 0..4 {
        let input = [
            shader.m.i32(0),
            shader.m.i32(0),
            shader.m.i8(column),
            shader.m.undef(shader.t.i32),
        ];
        let value = shader.op(
            shader.entry,
            "loadInput.f32",
            Attr::ReadNone,
            shader.t.f32,
            4,
            &input,
        );
        let output = [shader.m.i32(0), shader.m.i32(0), shader.m.i8(column), value];
        shader.op(
            shader.entry,
            "storeOutput.f32",
            Attr::NoUnwind,
            shader.t.void,
            5,
            &output,
        );
    }
    shader.m.terminate(shader.entry, Term::Ret);
    HostShader {
        stage: HwStage::Vs,
        dxil: shader.finish(),
        user_data: vec![],
        samplers: vec![],
        static_samplers: vec![],
        root_cbvs: vec![],
        root_srvs: vec![],
        root_uavs: vec![],
        root_indexed_views: vec![],
    }
}

#[test]
#[cfg(windows)]
#[ignore = "requires an explicitly available D3D12 WARP adapter"]
fn constant_trip_loops_gpu_readback() {
    use emit::host::{Draw, Host, Root};
    let _one = emit::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let host = Host::new(true).expect("required WARP adapter for loop execution fixture");
    let vertex = position_vertex();
    let vertices = [
        -1.0, 1.0, 0.5, 1.0, -1.0, -3.0, 0.5, 1.0, 3.0, 1.0, 0.5, 1.0,
    ];
    for (label, words, bound, policy, expected) in [
        ("fixed 256", counted(4, 1024), None, None, 256.0),
        ("fixed 512", counted(2, 1024), None, None, 512.0),
        ("preupdate 513", old_counter(), None, None, 513.0),
        ("ceiling 4096", counted(1, 4096), None, None, 4096.0),
        ("over ceiling", counted(1, 4097), None, None, 128.0),
        ("data bound 512", runtime_bound(), Some(512), None, 128.0),
        ("data bound 64", runtime_bound(), Some(64), None, 64.0),
        ("override 64", counted(2, 1024), None, Some(64), 64.0),
    ] {
        let fragment = pixel(&words, bound.is_some(), policy);
        let (root, pso) = host
            .pipeline(&vertex, &fragment)
            .expect("loop fixture pipeline");
        let pixels = host
            .draw(
                &root,
                &pso,
                &Draw {
                    roots: vec![
                        (0, Root::Constants(vec![0])),
                        (1, Root::Constants(vec![bound.unwrap_or(0)])),
                    ],
                    textures: &[],
                    samplers: &[],
                    vertices: &vertices,
                    stride: 16,
                    size: (4, 4),
                    mesh_groups: 0,
                },
            )
            .unwrap_or_else(|e| panic!("{label}: draw failed: {e}"));
        assert_eq!(
            pixels.len(),
            16,
            "{label}: readback must contain the whole target"
        );
        for (index, pixel) in pixels.iter().enumerate() {
            assert_eq!(*pixel, [expected; 4], "{label}: pixel {index}");
        }
        eprintln!("WARP loop fixture {label}: all 16 pixels accumulated {expected}");
    }
    eprintln!("constant-trip WARP execution/readback fixture passed");
}

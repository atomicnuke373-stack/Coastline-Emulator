//! Regression coverage for typed stores with packed source components.
//!
//! The expected channel values below are independently expanded from AMD's
//! RDNA2 ISA, sections 8.2.1 and 8.2.5. Windows execution/readback coverage
//! lives in `emit::size_tests`; portable checks exercise real ISA decoding,
//! resource tracking and DXIL lowering, not a duplicate packing helper.

use super::Lowered;
use super::tests::S_ENDPGM;
use crate::ShaderError;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};

fn lower_store(words: &[u32]) -> Result<Lowered, ShaderError> {
    // Retain the original portable cases' 512-byte LDS allocation. The
    // execution fixture below explicitly declares none because its store
    // instructions have no LDS or cross-lane dependency.
    lower_store_with_lds(words, true)
}

fn lower_store_with_lds(words: &[u32], lds: bool) -> Result<Lowered, ShaderError> {
    lower_store_at(words, lds, 0, &[0], [0; 16])
}

fn lower_store_at(
    words: &[u32],
    lds: bool,
    slot: u8,
    offsets: &[u32],
    digest: [u8; 16],
) -> Result<Lowered, ShaderError> {
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 256,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 0,
            slot,
        }],
        used: offsets
            .iter()
            .map(|&table_offset_dwords| UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords,
                lower_bound: 0,
                stride: 0,
                dwords: 8,
                user_data: 0,
                slot,
            })
            .collect(),
        io: StageIo::Cs(ComputeIo {
            rsrc2: (u32::from(lds) << 15) | (2 << 1),
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = crate::ir::build(&native.code, native.wave64, native.vgprs)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = crate::io::raise(&p, &native)?;
    super::lower_native(
        &super::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        },
        digest,
    )
}

/// A one-thread 2D store. Only supplied VGPRs are initialized, so reading
/// disabled channels accidentally is a translation failure.
fn program(op: u32, mask: u32, d16: bool, data: &[u32]) -> Vec<u32> {
    let mut words = vec![
        0xBE84_0300,
        0xBE85_0380, // descriptor-table pointer s[4:5]
        0xF40C_0202,
        0xFA00_0000, // descriptor -> s[8:15]
        0x7E00_0280,
        0x7E02_0280, // x = y = 0
    ];
    for (k, &value) in data.iter().enumerate() {
        words.extend([0x7E00_02FF | ((3 + k as u32) << 17), value]);
    }
    words.extend([op | mask << 8, 0x0002_0300 | u32::from(d16) << 31, S_ENDPGM]);
    words
}

const STORE_2D: u32 = 0xF020_1008;

/// The exact shader executed by the Windows readback fixture. It has one
/// table-backed texture UAV and no guest-memory address bindings. Do not
/// prepend size_tests::TABLE: its unused raw-buffer descriptor prefetch
/// materializes USER_VIEW_ADDRESS user data that the table-only runner
/// cannot supply.
pub(in crate::emit) fn partial_store_shader(mask: u32, d16: bool) -> crate::emit::HostShader {
    let shader = lower_store_with_lds(&partial_store_program(mask, d16), false)
        .expect("GPU store fixture translates");
    assert_eq!(
        shader.wave_size, None,
        "the fixture has no cross-lane dependency"
    );
    crate::emit::HostShader {
        stage: crate::native::HwStage::Cs,
        dxil: shader.dxil,
        user_data: shader.user_data,
        samplers: shader.samplers,
        static_samplers: Vec::new(),
        root_cbvs: shader.root_cbvs,
        root_srvs: shader.root_srvs,
        root_uavs: shader.root_uavs,
        root_indexed_views: Vec::new(),
    }
}

fn partial_store_program(mask: u32, d16: bool) -> Vec<u32> {
    let mut words = program(STORE_2D, 15, false, &[9.0f32.to_bits(); 4]);
    assert_eq!(words.pop(), Some(S_ENDPGM));
    let values = if d16 {
        vec![0xC000_3C00, 0x4400_3800] // 1, -2, 0.5, 4, low half first
    } else {
        [1.0f32, -2.0, 0.5, 4.0].map(f32::to_bits).to_vec()
    };
    for (index, value) in values.into_iter().enumerate() {
        words.extend([0x7E00_02FF | ((index as u32 + 3) << 17), value]);
    }
    words.extend([
        STORE_2D | mask << 8,
        0x0002_0300 | u32::from(d16) << 31,
        S_ENDPGM,
    ]);
    words
}

// This is a valid RGB9E5 word. Interpreted as an f32 it is a signaling NaN.
pub(in crate::emit) const PACKED_ATLAS_TEXEL: u32 = 0x7f80_c001;

const PACKED_ATLAS_SITES: [([u8; 16], usize); 2] = [
    (
        0xfcd23200_7a61d757_b052632e_dd2bdebd_u128.to_be_bytes(),
        0x43c0,
    ),
    (
        0x92328756_091f4dd7_62494dc0_7e8d80ac_u128.to_be_bytes(),
        0x709c,
    ),
];

fn position_store(words: &mut Vec<u32>, pc: usize) {
    let inst = words.len() - 3;
    words.splice(inst..inst, std::iter::repeat_n(0xBF80_0000, pc / 4 - inst)); // s_nop
}

fn atlas_store(slot: u8, offset: u32, digest: [u8; 16], pc: usize) -> Lowered {
    let mut words = program(
        STORE_2D,
        15,
        false,
        &[
            PACKED_ATLAS_TEXEL,
            1.0f32.to_bits(),
            2.0f32.to_bits(),
            3.0f32.to_bits(),
        ],
    );
    words[3] |= 4 * offset; // Load the eight dwords of this UAV.
    position_store(&mut words, pc);
    lower_store_at(&words, false, slot, &[offset], digest).expect("atlas store lowers")
}

#[test]
fn packed_atlas_store_changes_only_the_identified_shader_and_table_entry() {
    for (digest, pc) in PACKED_ATLAS_SITES {
        let mut other_digest = digest;
        other_digest[15] ^= 1;
        assert_ne!(
            atlas_store(1, 104, digest, pc).dxil,
            atlas_store(1, 104, other_digest, pc).dxil
        );
        assert_eq!(
            atlas_store(1, 104, digest, pc + 4).dxil,
            atlas_store(1, 104, other_digest, pc).dxil
        );
        for (slot, offset) in [(1, 96), (0, 104)] {
            assert_eq!(
                atlas_store(slot, offset, digest, pc).dxil,
                atlas_store(slot, offset, other_digest, pc).dxil
            );
        }
    }
}

#[test]
#[ignore = "requires VICTORY_TEST_DXC and a DXIL validator"]
fn packed_atlas_store_lowers_to_uint32_and_keeps_the_other_entry_float() {
    for (digest, pc) in PACKED_ATLAS_SITES {
        let packed = validate_and_dump(&atlas_store(1, 104, digest, pc).dxil);
        let ordinary = validate_and_dump(&atlas_store(1, 96, digest, pc).dxil);
        assert!(packed.contains("call void @dx.op.textureStore.i32("));
        assert!(packed.contains("%dx.types.ResourceProperties { i32 4098, i32 261 }"));
        assert!(!packed.contains("call void @dx.op.textureStore.f32("));
        assert!(ordinary.contains("call void @dx.op.textureStore.f32("));
        assert!(!ordinary.contains("call void @dx.op.textureStore.i32("));
    }
}

pub(in crate::emit) fn packed_atlas_store_shader() -> crate::emit::HostShader {
    let (digest, pc) = PACKED_ATLAS_SITES[0];
    let shader = atlas_store(1, 104, digest, pc);
    crate::emit::HostShader {
        stage: HwStage::Cs,
        dxil: shader.dxil,
        user_data: shader.user_data,
        samplers: shader.samplers,
        static_samplers: Vec::new(),
        root_cbvs: shader.root_cbvs,
        root_srvs: shader.root_srvs,
        root_uavs: shader.root_uavs,
        root_indexed_views: Vec::new(),
    }
}

fn joined_store(float_offset: u32, digest: [u8; 16]) -> Lowered {
    const JOINED_STORE_PC: usize = 0x2c8;
    const UINT_OFFSET: u32 = 24;
    let mut words = vec![
        0xBE84_0300,
        0xBE85_0380, // descriptor table s[4:5]
        0xBF06_8000, // s_cmp_eq_u32 s0, 0: a runtime input
        0xBF85_0000, // s_cbranch_scc1 to the packed path
    ];
    let branch = words.len() - 1;
    let float_channels = [1.0f32, -2.0, 4.0, 0.5].map(f32::to_bits);
    let first_path = if float_offset == UINT_OFFSET {
        [PACKED_ATLAS_TEXEL ^ 1; 4]
    } else {
        float_channels
    };
    fn load_and_write(words: &mut Vec<u32>, offset: u32, data: [u32; 4]) {
        words.extend([0xF40C_0202, 0xFA00_0000 | 4 * offset]); // UAV -> s[8:15]
        for (n, value) in data.into_iter().enumerate() {
            words.extend([0x7E00_02FF | ((3 + n as u32) << 17), value]);
        }
    }
    load_and_write(&mut words, float_offset, first_path);
    let skip = words.len();
    words.push(0xBF82_0000); // s_branch past the packed path
    let packed = words.len();
    load_and_write(&mut words, UINT_OFFSET, [PACKED_ATLAS_TEXEL; 4]);
    let join = words.len();
    words[branch] |= (packed - branch - 1) as u32;
    words[skip] |= (join - skip - 1) as u32;
    words.extend([
        0x7E00_0280,
        0x7E02_0280, // x = y = 0
        STORE_2D | 15 << 8,
        0x0002_0300,
        S_ENDPGM,
    ]);
    position_store(&mut words, JOINED_STORE_PC);
    lower_store_at(&words, false, 1, &[float_offset, UINT_OFFSET], digest)
        .expect("joined store lowers")
}

const JOINED_STORE_DIGEST: [u8; 16] = 0x3cd0c3e6_9a110678_367a804c_183ffebd_u128.to_be_bytes();

#[test]
fn packed_stores_follow_the_descriptor_origin_at_a_join() {
    for alternate in [16, 24] {
        assert_ne!(
            joined_store(alternate, JOINED_STORE_DIGEST).dxil,
            joined_store(alternate, [0; 16]).dxil,
        );
    }
}

#[test]
#[ignore = "requires VICTORY_TEST_DXC and a DXIL validator"]
fn joined_store_keeps_the_native_uint_and_float_successors() {
    let homogeneous = validate_and_dump(&joined_store(24, JOINED_STORE_DIGEST).dxil);
    assert_eq!(
        homogeneous
            .matches("call void @dx.op.textureStore.i32(")
            .count(),
        1
    );
    assert!(!homogeneous.contains("call void @dx.op.textureStore.f32("));
    assert!(!homogeneous.contains("phi i1"));

    let mixed = validate_and_dump(&joined_store(16, JOINED_STORE_DIGEST).dxil);
    assert_eq!(
        mixed.matches("call void @dx.op.textureStore.i32(").count(),
        1
    );
    assert_eq!(
        mixed.matches("call void @dx.op.textureStore.f32(").count(),
        1
    );
    let origin = mixed
        .lines()
        .find(|line| line.contains("phi i1"))
        .expect("origin phi");
    assert!(
        origin.contains("true") && origin.contains("false"),
        "{origin}"
    );
    let (pred, _) = origin.trim().split_once(" = ").unwrap();
    let dispatch = mixed
        .lines()
        .find(|line| line.contains(&format!("br i1 {pred},")))
        .expect("typed branch follows that exact origin phi");
    let labels: Vec<_> = dispatch
        .split("label %")
        .skip(1)
        .map(|s| s.trim().trim_end_matches(','))
        .collect();
    assert_eq!(labels.len(), 2, "{dispatch}");
    let branch = |label: &str| {
        let start = mixed
            .lines()
            .position(|line| {
                line.starts_with(&format!("{label}:"))
                    || line
                        .trim_start()
                        .starts_with(&format!("; <label>:{label} "))
            })
            .unwrap_or_else(|| panic!("typed successor {label} missing\n{mixed}"));
        mixed
            .lines()
            .skip(start + 1)
            .take_while(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(branch(labels[0]).contains("@dx.op.textureStore.i32("));
    assert!(branch(labels[1]).contains("@dx.op.textureStore.f32("));
    for value in [1.0f32, -2.0, 4.0, 0.5] {
        assert!(
            mixed.contains(&value.to_bits().cast_signed().to_string()),
            "{mixed}"
        );
    }
}

#[test]
fn gpu_store_fixture_does_not_require_an_unrelated_wave_size() {
    use crate::dxbc::{Container, FourCC};
    let wave_range = |dxil: &[u8]| {
        let container = Container::parse(dxil).unwrap();
        let psv = container.part(FourCC::PSV0).unwrap().data;
        // PSV runtime-info size, followed by min/max lane counts at
        // runtime-info offsets16 and20, independent of emitted IR text.
        assert_eq!(u32::from_le_bytes(psv[..4].try_into().unwrap()), 48);
        let min = u32::from_le_bytes(psv[20..24].try_into().unwrap());
        let max = u32::from_le_bytes(psv[24..28].try_into().unwrap());
        (min, max)
    };
    for d16 in [false, true] {
        for mask in 1..=15 {
            let words = partial_store_program(mask, d16);
            let old = lower_store(&words).expect("LDS-declaring control translates");
            assert_eq!(old.wave_size, Some(32));
            assert_eq!(wave_range(&old.dxil), (32, 32));
            let shader = partial_store_shader(mask, d16);
            assert_eq!(wave_range(&shader.dxil), (0, u32::MAX));
        }
    }
}

#[test]
fn gpu_store_fixture_requires_only_its_texture_table() {
    for d16 in [false, true] {
        for mask in 1..=15 {
            let shader = partial_store_shader(mask, d16);
            assert_eq!(
                shader.user_data,
                [crate::emit::UserData {
                    index: 0,
                    slot: 0,
                    root: RootType::Table,
                    dword: 0,
                }],
                "mask={mask:#x}, d16={d16}: the runner binds table entry zero"
            );
            assert!(shader.root_cbvs.is_empty());
            assert!(shader.root_srvs.is_empty());
            assert!(shader.root_uavs.is_empty());
            assert!(shader.root_indexed_views.is_empty());
        }
    }
}

// Source channels are 1, -2, 0.5, 4. Missing output channels are zero.
// Explicit cases include sparse masks: the nth enabled channel consumes
// the nth source, irrespective of its destination channel number.
const EXPECTED: [[f32; 4]; 15] = [
    [1.0f32, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [1.0, -2.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [1.0, 0.0, -2.0, 0.0],
    [0.0, 1.0, -2.0, 0.0],
    [1.0, -2.0, 0.5, 0.0],
    [0.0, 0.0, 0.0, 1.0],
    [1.0, 0.0, 0.0, -2.0],
    [0.0, 1.0, 0.0, -2.0],
    [1.0, -2.0, 0.0, 0.5],
    [0.0, 0.0, 1.0, -2.0],
    [1.0, 0.0, -2.0, 0.5],
    [0.0, 1.0, -2.0, 0.5],
    [1.0, -2.0, 0.5, 4.0],
];

#[test]
fn partial_stores_match_explicit_whole_texel_stores() {
    let packed = [1.0f32, -2.0, 0.5, 4.0].map(f32::to_bits);
    for (index, channels) in EXPECTED.into_iter().enumerate() {
        let mask = index as u32 + 1;
        let count = mask.count_ones() as usize;
        let partial = lower_store(&program(STORE_2D, mask, false, &packed[..count]))
            .unwrap_or_else(|e| panic!("mask {mask:#x}: {e}"));
        let whole = lower_store(&program(STORE_2D, 15, false, &channels.map(f32::to_bits)))
            .expect("explicit whole-texel reference lowers");
        assert_eq!(partial.dxil, whole.dxil, "mask {mask:#x}");
    }
}

#[test]
fn partial_d16_stores_consume_only_packed_source_registers() {
    let packed = [0xC000_3C00u32, 0x4400_3800];
    for mask in 1u32..=15 {
        let registers = mask.count_ones().div_ceil(2) as usize;
        let shader = lower_store(&program(STORE_2D, mask, true, &packed[..registers]))
            .unwrap_or_else(|e| panic!("d16 mask {mask:#x}: {e}"));
        assert!(!shader.dxil.is_empty());
    }
}

/// DXIL containers can number constants differently even when the
/// instructions agree. Compare the official disassembler's result for
/// explicit half conversion versus a d16 store, and validate both.
#[test]
#[ignore = "requires VICTORY_TEST_DXC and a DXIL validator"]
fn partial_d16_stores_match_explicit_conversions_and_whole_texel_stores() {
    let packed = [0xC000_3C00u32, 0x4400_3800]; // 1, -2, 0.5, 4
    for (index, channels) in EXPECTED.into_iter().enumerate() {
        let mask = index as u32 + 1;
        let registers = mask.count_ones().div_ceil(2) as usize;
        let shader = lower_store(&program(STORE_2D, mask, true, &packed[..registers]))
            .unwrap_or_else(|e| panic!("d16 mask {mask:#x}: {e}"));
        // Independent ISA spelling: explicit half-to-float conversions
        // into four destination channels, followed by an ordinary full
        // 32-bit store. No partial-store or d16-store logic is used by
        // this reference program. A zero channel is written explicitly.
        let mut reference = program(STORE_2D, 15, false, &[]);
        let store = reference.split_off(reference.len() - 3);
        for (k, value) in channels.into_iter().enumerate() {
            let destination = (k as u32 + 3) << 17;
            if value == 0.0 {
                reference.push(0x7E00_0280 | destination); // v_mov_b32 0
            } else {
                let half = match value {
                    1.0 => 0xC000_3C00,
                    -2.0 => 0xC000,
                    0.5 => 0x4400_3800,
                    4.0 => 0x4400,
                    _ => unreachable!(),
                };
                reference.extend([0x7E00_16FF | destination, half]); // v_cvt_f32_f16
            }
        }
        reference.extend(store);
        let reference = lower_store(&reference).expect("explicit half conversions lower");
        assert_eq!(
            validate_and_dump(&shader.dxil),
            validate_and_dump(&reference.dxil),
            "d16 mask {mask:#x}: reference conversion differs"
        );
        // Validate the exact two-store programs used by Windows too:
        // full nonzero initialization followed by f32/d16 partial stores.
        for d16 in [false, true] {
            validate_and_dump(&partial_store_shader(mask, d16).dxil);
        }
    }
}

pub(super) fn validate_and_dump(dxil: &[u8]) -> String {
    let dxc = std::env::var_os("VICTORY_TEST_DXC").expect("set VICTORY_TEST_DXC to dxc");
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "coastline-shader-{}-{now}-{serial}",
        std::process::id()
    ));
    std::fs::create_dir(&path).expect("create isolated shader fixture directory");
    let scratch = Scratch(path);
    let file = scratch.0.join("shader.dxil");
    std::fs::write(&file, dxil).unwrap();
    if let Some(dxv) = std::env::var_os("VICTORY_TEST_DXV") {
        let validation = std::process::Command::new(dxv)
            .arg(&file)
            .output()
            .expect("run dxv");
        assert!(
            validation.status.success(),
            "DXIL validation failed: {}{}",
            String::from_utf8_lossy(&validation.stdout),
            String::from_utf8_lossy(&validation.stderr)
        );
    } else {
        #[cfg(windows)]
        {
            use crate::emit::validator::Validator;
            let mut validator = Validator::load(Validator::default_path().as_deref())
                .expect("load the Windows SDK DXIL validator");
            validator
                .validate(&mut dxil.to_vec())
                .expect("DXIL validation failed");
        }
        #[cfg(not(windows))]
        panic!("set VICTORY_TEST_DXV to dxv");
    }
    let dump = std::process::Command::new(dxc)
        .arg("-dumpbin")
        .arg(&file)
        .output()
        .expect("run dxc");
    assert!(
        dump.status.success(),
        "DXIL disassembly failed: {}",
        String::from_utf8_lossy(&dump.stderr)
    );
    String::from_utf8(dump.stdout).expect("DXIL disassembly is UTF-8")
}

fn counter_program(mask: u32, d16: bool, value: u32) -> Vec<u32> {
    let mut words = program(STORE_2D, mask, d16, &[]);
    let store = words.split_off(words.len() - 3);
    words.extend([
        0x7E04_0283, // v2 = 3
        0xF044_3108,
        0x0002_0200, // image_atomic_add establishes integer view
        value,       // v3 = 9, or the returned (unknown) counter value
    ]);
    for register in 4..=6 {
        words.push(0x7E00_0289 | register << 17); // remaining components = 9
    }
    words.extend(store);
    words
}

#[test]
fn stores_to_atomic_counter_views_keep_integer_types() {
    let one = lower_store(&counter_program(1, false, 0x7E06_0289)).unwrap();
    let four = lower_store(&counter_program(15, false, 0x7E06_0289)).unwrap();
    // Both write [9,9,9,9] through the same integer descriptor. A float
    // store would write the bits of 9 interpreted as a float instead.
    assert_eq!(one.dxil, four.dxil);
    assert!(lower_store(&counter_program(1, true, 0x7E06_0289)).is_ok());
    assert!(lower_store(&counter_program(1, true, 0x7E06_0302)).is_err());
    for mask in [3, 5, 15] {
        assert!(lower_store(&counter_program(mask, true, 0x7E06_0289)).is_err());
    }
    assert!(matches!(
        lower_store(&counter_program(0, false, 0x7E06_0289)),
        Err(ShaderError::Unsupported {
            what: "an image store with no channels",
            ..
        })
    ));
}

#[test]
fn zero_mask_store_is_not_reinterpreted_as_one_channel() {
    // The RDNA2 reference establishes the nonzero masks' packing rules.
    // Keep the zero case explicitly unsupported until its memory effect
    // has an independently established native reference.
    for d16 in [false, true] {
        let result = lower_store(&program(STORE_2D, 0, d16, &[9]));
        assert!(matches!(
            result,
            Err(ShaderError::Unsupported {
                what: "an image store with no channels",
                ..
            })
        ));
    }
}

#[test]
fn mip_and_packed_store_opcodes_remain_unsupported() {
    for op in [0xF024_1008, 0xF028_1008, 0xF02C_1008] {
        let result = lower_store(&program(op, 1, false, &[1.0f32.to_bits()]));
        assert!(matches!(
            result,
            Err(ShaderError::Unsupported {
                what: "an image store to a mip level",
                ..
            })
        ));
    }
}

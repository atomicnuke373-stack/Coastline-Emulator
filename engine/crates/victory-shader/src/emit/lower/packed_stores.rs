//! Known RGB9E5 stores from the title's native compute shaders.
//!
//! Each entry is a full DXBC digest with native instruction byte offsets
//! and root table 1 UAV dword offsets. The native dataflow along that
//! descriptor's path produces an RGB9E5 word, and captured dispatches bind
//! an R32_UINT view at that table entry. Several kernels share an instruction
//! between that packed path and a native float path. The instruction and UAV
//! origin are both needed, even when the captured bindings alias.

pub(super) type Site = (usize, u32);

pub(super) fn for_digest(digest: [u8; 16]) -> &'static [Site] {
    let key = u128::from_be_bytes(digest);
    SHADERS
        .iter()
        .find_map(|&(id, sites)| (key == id).then_some(sites))
        .unwrap_or_default()
}

const SHADERS: &[(u128, &[Site])] = &[
    // GenerateDiffusionHierarchy_Upscale
    (0x3cd0c3e6_9a110678_367a804c_183ffebd, &[(0x2c8, 24)]),
    // ScreenProbes_PrefilterRadianceMips
    (
        0x2ca7bbf7_4a8add18_32f772f8_82e39571,
        &[(0x9b4, 56), (0x10b4, 40), (0x17b4, 64)],
    ),
    // ptfx_lightAtlas_Sprite
    (0x92328756_091f4dd7_62494dc0_7e8d80ac, &[(0x709c, 104)]),
    // SkyView
    (
        0x193e6b5b_e3bb0bc0_1ab8bb2e_72ec7bb0,
        &[(0xd7c, 16), (0xd84, 32)],
    ),
    // Primary_SpatialFilter
    (
        0x2e059cb3_4e54d20a_8c48789c_986fc024,
        &[
            (0x10f0, 40),
            (0x1114, 40),
            (0x1130, 40),
            (0x1154, 40),
            (0x117c, 40),
            (0x11ac, 40),
            (0x11c8, 40),
            (0x11e4, 40),
            (0x120c, 40),
        ],
    ),
    // FinalGather_0
    (0xff325958_a4135c86_45dedc53_4e1c2f3c, &[(0x1eec, 120)]),
    // Primary_Shade
    (0x37ee8403_48480864_00e6ff60_6b256048, &[(0x17418, 112)]),
    // ScreenProbes_TemporalResolve_ReflectiveCaustics
    (
        0xa3ab37da_548ffa81_1c937735_c8fe8058,
        &[(0x12c4, 184), (0x1718, 152), (0x1b48, 160)],
    ),
    // Primary_ShadeCopy
    (
        0xe0de242a_972d0539_39a34f13_26e651b6,
        &[
            (0x334, 104),
            (0x33c, 96),
            (0x360, 96),
            (0x37c, 96),
            (0x3a4, 96),
            (0x3cc, 96),
            (0x400, 96),
            (0x41c, 96),
            (0x438, 96),
            (0x5ac, 96),
            (0x7ac, 112),
            (0x7d0, 112),
            (0x7ec, 112),
            (0x814, 112),
            (0x83c, 112),
            (0x870, 112),
            (0x88c, 112),
            (0x8a8, 112),
            (0xa0c, 112),
            (0xb20, 72),
            (0xb44, 72),
            (0xb60, 72),
            (0xb88, 72),
            (0xbb0, 72),
            (0xbe4, 72),
            (0xc00, 72),
            (0xc1c, 72),
            (0xd74, 72),
        ],
    ),
    // GenerateDiffusionHierarchy_Downscale
    (0x159c2613_6490ccf3_87579ebc_b2fef9da, &[(0x618, 16)]),
    // ScreenProbes_Inject
    (0x0f42d8e0_b8e9dbaa_b6b0aa7c_332dc992, &[(0x2120, 120)]),
    // UpdateHistory
    (0xcf641f46_8ce0ff76_11bd01aa_c2c2c1ef, &[(0x1fc, 48)]),
    // TemporalResolve2_Opaque_FrameStatistics
    (0x2b53ca68_7fa9a5e8_68fc6003_627bc60e, &[(0x1ee4, 144)]),
    // SkyRadianceCache_Camera_BlurAndApply
    (0x88c1aeee_56dfa3bb_296286dc_ecaa209d, &[(0x4a4, 16)]),
    // ScreenProbes_RadianceSpatialFilter
    (0x7238682a_dd311c58_61677884_6e9c9330, &[(0x1a5c, 112)]),
    // FinalGather_1
    (0xf75c3d45_4a44e1f9_4debb9a7_0ca62527, &[(0x2bcc, 120)]),
    // ReconstructRaymarchClassifiedNoAlpha
    (
        0x39f4c2a2_1a3053fd_81148d27_c1d3e95d,
        &[(0x3e1c, 192), (0x3e28, 176)],
    ),
    // TemporalResolve2_Water
    (
        0x47601715_41e027a3_741102a4_78b9ca3e,
        &[
            (0x12f9c, 144),
            (0x1304c, 144),
            (0x13108, 144),
            (0x131a4, 144),
        ],
    ),
    // AerialPerspectiveVolumes
    (
        0xe250dbbd_6bffde89_71cd431a_1dce7e61,
        &[
            (0x618, 40),
            (0x6a0, 16),
            (0x750, 80),
            (0x7b4, 48),
            (0x824, 24),
        ],
    ),
    // CloudMultiScatteringCache_TimeSliced
    (
        0x84a3d658_f538209c_88927b78_f669bddb,
        &[(0x1f78, 40), (0x1f84, 56)],
    ),
    // SceneColorTemporalResolveDualOutputWithLumaDOFAware
    (
        0x87e6a65c_c86e8ed8_92deadb5_389ad6c4,
        &[(0xf70, 72), (0x1010, 88)],
    ),
    // SkyRadianceCache_Camera_Reconstruct
    (0xd4288536_f2dea2bb_69b80e41_d6ad5a98, &[(0x3a4, 32)]),
    // SceneColorTemporalResolveDualOutputDOFAware
    (
        0xde0fbc9e_7a07872a_9e212424_9694a66c,
        &[(0xed0, 72), (0xf70, 88)],
    ),
    // ptfx_lightAtlas_NonLocalLights_Sprite
    (0xfcd23200_7a61d757_b052632e_dd2bdebd, &[(0x43c0, 104)]),
    // SkyRadianceCache_Camera_Gather
    (0x13b91096_3264f58a_ce836be3_422ad61c, &[(0x2500, 24)]),
    // ReconstructRaymarchClassifiedFull
    (
        0xe6494554_8af684d9_bbc81947_2271d5f7,
        &[(0x44d4, 192), (0x44dc, 176), (0x44e4, 144)],
    ),
    // BilateralBlur
    (0x79c4fc6d_8f0b7fb4_2720aa4a_e9dc5948, &[(0x848, 48)]),
];

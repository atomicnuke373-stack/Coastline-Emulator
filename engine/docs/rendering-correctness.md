# Rendering correctness work

Base: Coastline repository commit `7c7980793759ed74e1ab60c89f5ffe0fa5f01db4`.
The imported engine revision recorded by that release is
`cbed6f15b9c84e751f3656445b6cb6accb8ab9dd`.

This branch is an experimental source change, not a measured gameplay release.
The branch's commit and generated validation manifest identify its exact source.

## Implemented changes

### Packed image-store components

The shader translator now handles nonzero partial-channel `image_store` masks.
It consumes enabled source components in packed register order, expands missing
channels to zero, and emits a complete typed store. The same mapping is applied
to packed half-precision values. Stores to views also used for atomics preserve
their integer interpretation. Zero masks and unsupported packed/mip variants
remain explicit failures until their semantics are established.

Tests lower actual instruction streams and compare them with independently
expanded full-texel stores. The optional DXC/DXIL-validator test validates and
disassembles half-precision cases. A separate explicitly invoked Windows fixture
requires a D3D12 device and checks stored pixels. The existing translator source
fingerprint invalidates older cached translations automatically.

### Proven fixed-length shader loops

The existing pixel-stage watchdog can truncate a valid 256- or 512-iteration
loop at 128 iterations. A conservative static proof now permits a larger bound
for single-block scalar induction loops whose entry values, arithmetic and exit
condition establish a finite count. Every reachable external entry must supply
the same constant. Intermediate signed or unsigned overflow disqualifies the
proof, and the proven count cannot exceed 4,096. Other loops retain the existing
stage watchdogs. This is a bound on one loop, not a guarantee about total draw
cost, especially with nesting or expensive loop bodies.

An explicit user loop-limit override retains precedence. The cache fingerprint
distinguishes an explicit limit from the implicit stage policy even when their
numeric values coincide, and includes the new analysis module. Regression
fixtures exercise actual instruction streams and their emitted loop bounds;
Windows execution is separately required before packaging.

### Staging content identity

Texture refresh now distinguishes unreadable memory from valid zero-valued
contents using successful memory-read byte counts. A content digest is published
only after detiling succeeds. Watched copies invalidate old digests, while a
separate initialized flag prevents that invalidation from treating an existing
staging allocation as new. Completely unreadable snapshots retain the last
accepted image. The existing sparse refresh throttle remains.

The portable content tests exercise the production state helper. The explicit
Windows `texture::stream_tests::sparse_texture_reuse_readback` fixture additionally
requires a D3D12 device and compares GPU readback bytes with independently defined
linear RGBA8 pixels. It covers sparse/zero/unreadable transitions and staging
reuse. Passing helper tests is not a substitute for this upload/readback check.
The write-watch check invokes the production refresh operation directly; it
does not validate the runtime's write-journal event source. A failed detile
invalidates its digest for retry, but does not roll back partially converted
staging bytes. Transactional conversion is a separate remaining issue.

### Rendering health observations

Diagnostics builds accept `VICTORY_RENDER_HEALTH_LOG=<path>`. The value `1` writes
`render-health.csv` under `VICTORY_CACHE_DIR` (or the temporary directory). The
Coastline launcher supplies a separate per-session path next to its frame CSV.

Schema 1 contains a frame identifier, elapsed host time and these per-present
counter deltas:

| Column | Observed event |
| --- | --- |
| `placed_texture_uav_null` | A placed writable texture falls through to an unsupported/null view. |
| `placed_texture_srv_null` | A placed readable texture cannot be mirrored. |
| `incompatible_format_copies` | A copy/resolve is skipped by the stand-in-format compatibility check. |
| `late_depth_conversions` | A depth-plane consumer reaches a conversion deferred until list close. |
| `memory_fault_entries_observed` | Entries collected from the address-memory fault readback. |
| `memory_pages_refused` | Page candidates rejected by the residency eligibility check. |
| `rt_size_requests_recorded` | Recognized RT size-query dispatches recorded, regardless of the optional wait switch. |

The first row includes observations before the first successful present. Later
rows are cumulative-counter differences. These are bounded atomic counters with
one optional CSV write per successful present; they add no GPU queries or waits.
They are **host observation times**, not exact attribution to the GPU frame that
caused an event. In particular, fault readback can arrive later, and a rejected
page candidate is not necessarily an executed invalid memory access. Recognized
size-query counts do not establish result freshness or successful submission.

Zero counts do not prove correct rendering. Nonzero counts identify cases to
capture and reproduce. Existing contextual logs remain useful for resource and
shader details. Disable optional file output when measuring its overhead.

## Withdrawn depth workaround and known WARP limitation

Windows WARP execution exposed an inherited failure: a pipeline requesting
depth bounds while ordinary depth testing was disabled did not reject pixels
outside the bounds. Direct and replayed commands, newly created and loaded PSOs,
and commands before and after PSO binding all reproduced it. Reading the depth
buffer confirmed the expected stored value. An independent control with ordinary
depth testing set to `ALWAYS` and depth writes set to `ZERO` produced the required
accept/reject results.

The initial failure and visibility control are recorded in
[Windows validation run 46468078488](https://github.com/atomicnuke373-stack/Coastline-Emulator/actions/runs/46468078488).
The intended behaviour follows the
[Microsoft depth-bounds specification](https://microsoft.github.io/DirectX-Specs/d3d/DepthBoundsTest.html);
Microsoft's [sample](https://github.com/microsoft/DirectX-Graphics-Samples/blob/master/Samples/Desktop/D3D12DepthBoundsTest/src/D3D12DepthBoundsTest.cpp)
also enables bounds while disabling ordinary depth testing.

Expanded execution in
[Windows validation run 46475717318](https://github.com/atomicnuke373-stack/Coastline-Emulator/actions/runs/46475717318)
rejected that workaround. The ALWAYS/no-write state corrected the visible pixels
but suppressed required UAV writes from late pixel shaders on rejected pixels,
with both writable and read-only depth views. The unmodified native control
preserved those writes while incorrectly drawing the rejected pixels. Correct
colour alone did not establish equivalent shader behaviour.

**The production normalization and its cache policy were withdrawn.** Graphics
and mesh pipelines again use the title's native depth state. ALWAYS/no-write
remains only as a diagnostic control. This branch does not fix depth-bounds
conformance or the separate deferred depth-plane conversion problem below.

The original strict conformance test retains the specification's pixel/depth/UAV
expectations and remains directly runnable. The broad WARP suite explicitly
excludes that one test and records its name and reason. A separate required WARP
diagnostic checks device identity, valid descriptors, pipeline creation/loading,
command replay, actual depth values, pixel writes and the debug error queue. It
compares production behaviour with independent native controls and reports either
conformance or the specific observed WARP limitation; other discrepancies fail.
No-DSV cases use an UNKNOWN-format PSO, as required by D3D12 validation.

The validation manifest and BUILD-INFO distinguish the known limitation from
successful rendering corrections. Experimental packaging requires the diagnostic
to execute plus every other suite and targeted graphics gate to pass. It does
not certify full depth conformance. Hardware and gameplay results remain
unverified. Live stencil operations and NaNs stored in the depth buffer are not
covered by this execution matrix.

## Validation commands

Run from the repository root on Windows with the pinned toolchain available:

```powershell
./scripts/validate-rendering.ps1
./scripts/package-rendering.ps1
```

Packaging requires successful validation of the same committed source and checks
the binary hashes. The required depth diagnostic records conformance separately;
the known WARP limitation described above is allowed only in the explicitly
experimental package and is disclosed in its manifest and BUILD-INFO. The three
new graphics fixtures and all other required suites must pass. The archive
includes source and validation evidence. It excludes game data, saves, runtime
caches and optional vendor SDKs.

To run the strict depth-bounds conformance test separately on Windows:

```powershell
cd engine
cargo +1.98.1 test --locked -p victory-gpu --features diagnostics pipeline::host::tests::depth_bounds_pipeline_loads_and_filters_draws -- --exact --nocapture --test-threads=1
```

It still fails when the device exhibits the documented bounds-ignored behaviour;
the diagnostic does not change those strict expectations.

Portable compiler/format tests and production helper tests run in CI separately.
The Windows-only backend has existing non-Windows compilation gaps; portable
helper tests do not claim that the whole GPU crate is supported on Linux.

## Open implementation and validation work

| Area | Remaining work and evidence required |
| --- | --- |
| Placed writable views | Establish supported resource flags, aliases, ownership and view lifetime; prove actual writes/readbacks before enabling a new path. |
| CPU/GPU ownership | Reproduce CPU writes following GPU writes to the same allocation or alias; track the actual latest generation. |
| Depth bounds | Reproduce native behaviour on physical GPUs and implement a faithful repair preserving late pixel-shader effects; the withdrawn ALWAYS/no-write workaround is not equivalent on the tested WARP device. |
| Depth and format conversions | Reproduce dependent same-list reads and incompatible copies; insert faithful conversions at the required use boundary. |
| Shader joins and wave64 | Implement missing semantics exposed by stricter analysis; a global strict-mode toggle alone can remove currently drawing shaders. |
| Sampling and numerical modes | Compare representative shaders against an independent reference before changing derivative/rounding behaviour. |
| RT compacted sizes | Trace request, producing submission, completion, readback, CPU consumption and destination allocation by generation. A coarse wait has not established correctness. |
| RT memory faults | Establish required residency before critical producers; replay only when atomic/other side effects are accounted for. |
| Water, heat haze and full lighting | Restore deliberately omitted passes after their inputs and shader semantics are correct. |
| Native DXR | Separate feasibility project after a trustworthy compute/reference path; preserve geometry, identifiers, transforms and hit semantics. |
| Resolution/profile and reconstruction | Independent effective settings and motion/depth/exposure validation need matched scene evidence. |
| Performance and HDR | Profile the validated paths, then optimize. HDR requires complete colour/presentation handling. |

No frame-rate uplift, PortWatch score, console visual parity or full ray-tracing
fix is established by these source changes or by software-device fixtures.

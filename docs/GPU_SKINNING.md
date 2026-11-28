# GPU skinning in the WASM/WebGPU renderer

The 3D pass can now render a **real skinned glTF 2.0 model**: vertex positions
and normals are transformed on the GPU by joint matrices sampled from embedded
glTF animation clips. The previous baked-pose / rigid-GLB path stays intact and
is used whenever the skinned asset is absent or fails to load.

Files involved: `web/src/model.rs`, `web/src/skin.rs`, `web/src/pipeline3d.rs`,
`web/src/renderer.rs`. The skinned asset is produced separately (see
`docs/Skinned_Assets.md`) at `assets/models/skinned/player_skinned.glb`.

## Data flow

```
GLB bytes
  -> model::parse_glb_with_skin
       ParsedGeometry        [pos(3), normal(3), colour(3)] per vertex + indices
       ParsedSkin            JOINTS_0 (u32x4), WEIGHTS_0 (f32x4) per vertex,
                             joint node indices + inverse bind matrices,
                             node hierarchy (rest TRS + parent), animation clips
  -> SkinnedAsset::from_parsed / sample(clip, t)
       Vec<f32>              joint_count * 16 floats (column-major mat4s)
  -> Scene3D::set_joints     GPU storage buffer @group(0) @binding(1)
  -> vs_skinned              four weighted joint matrices per vertex, then the
                             per-instance model transform, view-proj and flat
                             lighting from the shared fragment shader
```

`ParsedGeometry` deliberately keeps its original four fields: generated terrain
and the built-in quads construct it directly, and non-skinned GLBs behave
exactly as before. Skin data is returned separately in `ParsedSkin`.

## Parsing (`model.rs`)

* `parse_glb(bytes)` — unchanged legacy API; parses skin data internally and
  discards it.
* `parse_glb_with_skin(bytes) -> (ParsedGeometry, ParsedSkin)` — also exposes:
  * `SkinData { joints, inverse_bind_matrices }`. Joint slots are compact
    indices; **slot 0 is a reserved identity joint** so unused influences and
    non-skinned primitives in the same document are harmless.
  * JOINTS_0 are remapped from glTF node indices to those slots. WEIGHTS_0 are
    read as `f32x4` (glTF normalises them).
  * `NodeInfo { parent, translation, rotation, scale }` for every glTF node.
    Rotations are `[x, y, z, w]`, matching glTF and the sampler.
  * `AnimationClip { name, duration, channels }`, each channel holding a target
    node index, TRS property, interpolation mode, keyframe times and values.
    Clip names come from the glTF animation name, or `clip_<index>` when unnamed.
* Skinned primitives keep **mesh-local** positions/normals (the glTF spec says
  the skinned mesh node's transform is ignored); non-skinned primitives are
  still baked through their node world transform, as before.
* `upload_skinned_geometry()` uploads the base vertex buffer plus two extra
  vertex buffers (`glb_joints0` as `Uint32x4`, `glb_weights0` as `Float32x4`).

## Sampling (`skin.rs`)

`SkinnedAsset` is pure Rust — no `gltf` lifetimes, no WebGPU — so it is unit
testable on the host. Its API:

| Method | Purpose |
|---|---|
| `from_parsed(ParsedSkin) -> Option<SkinnedAsset>` | `None` for non-skinned documents |
| `clip_names()`, `clip_duration(name)` | clip discovery |
| `find_clip(name)` | exact, punctuation/case-insensitive, alias (`attack_1` ↔ `attack`, `hit_light` ↔ `hurt`, …), substring, then first clip |
| `sample(clip, t, wrap)` / `sample_named(name, t, wrap)` | `joint_count * 16` floats |

Sampling steps:

1. `t` is wrapped with `rem_euclid(duration)` when `wrap` is true (negative and
   huge times are safe); otherwise clamped to `[0, duration]`.
2. Each node's animated TRS starts from its rest values. Channels override the
   targeted property: translation/scale lerp linearly, rotation uses shortest
   arc quaternion **slerp**; `STEP` holds the previous key.
3. Local matrices are `T * R * S`. World matrices are composed along the parent
   chain in one forward pass (glTF guarantees parent indices precede children).
4. `joint_matrix[i] = world(joint_node[i]) * inverse_bind_matrix[i]`, flattened
   column-major into the output array. The identity slot stays identity.

`CUBICSPLINE` clips are read as their spline vertices and interpolated linearly
rather than with tangents. The generated player clips are all `LINEAR`, so this
does not affect the shipped asset.

## GPU path (`pipeline3d.rs`)

* A second pipeline, `vs_skinned`, is built from the same WGSL module as the
  flat `vs_main`/`fs_main`. Both share one bind-group layout:
  binding 0 = camera/lighting uniform, binding 1 = read-only storage array of
  joint matrices. The flat shader simply ignores binding 1.
* `Instance` gained `joint_offset: u32` (streamed as a real `Uint32` vertex
  attribute at byte 80 of the 84-byte instance record). All instances share one
  buffer; several skinned characters can therefore use different matrix slices
  of the same joint buffer. The player currently uses offset 0.
* Skinned draws bind four vertex buffers: base `[pos, normal, colour]`, joints,
  weights, instances. Flat draws keep the original two-buffer layout; their
  instance layout ignores the trailing joint offset word. The extra word is
  benign because both pipelines use the same 84-byte stride.
* `Scene3D::set_joints(device, queue, matrices)` (re)creates the storage buffer
  when a larger skeleton appears and rewrites the bind group.
* `Group` records whether its model is skinned, so one `record()` call mixes
  flat GLBs, billboards and skinned characters in the same render pass.

WGSL skinning blends four matrices, then transforms position and normal:

```wgsl
let skin = joints[off + idx.x] * w0.x + ... + joints[off + idx.w] * w0.w;
let wp = model * (skin * vec4(pos, 1.0));
out.normal = normalize((model * skin * vec4(normal, 0.0)).xyz);
```

Joint indices are clamped to the allocated array length for robust access.
Normals use the upper 3x3 of the blended matrix (adequate for this low-poly,
mostly rigid art).

## Renderer integration (`renderer.rs`)

* `fetch_3d_models()` additionally makes a best-effort request for
  `assets/models/skinned/player_skinned.glb`. It is **not** added to
  `GLB_MODELS` (generated from `assets/models/*.glb` only) and a 404 is not an
  error — the bytes are stashed in a thread-local slot.
* `finish_3d_scene()` parses those bytes, appends the skinned model as one extra
  slot after the generated models, and keeps a `SkinnedAsset` plus the current
  clip/time on `App`.
* `update_3d_scene()` selects the clip through the existing `player_anim_clip`
  (`idle`, `walk`, `attack_1`, `dodge_roll`, `hit_light`), advances a clip-local
  clock by the frame delta, restarts it on a state change, samples the joint
  matrices into the storage buffer, and places one skinned instance at the
  player's position/facing. Procedural bob/stride/lean is suppressed only on
  this path. If the asset is missing or fails to parse, the original
  `player_pose_model` baked-frame path and rigid `player` GLB are used unchanged.
* The 3D status line reports the active skin clip and playback time.

## Verification

* `cargo check --target wasm32-unknown-unknown -p wasm_game` — passes.
* WGSL parsed and validated with naga 30 (`parse_str` + `Validator`): 3 entry
  points, 2 globals, no errors.
* `web/src/skin.rs` unit tests (host): distinct joint matrices for distinct
  times, forward/backward loop wrap, quaternion slerp, hierarchy + inverse
  bind composition, clip alias discovery.
* Additional host harness against the real `player_skinned.glb`: 672 vertices,
  22 joint slots (identity + 21 joints), 5 clips (`idle`, `walk`, `attack_1`,
  `dodge_roll`, `hit_light`), distinct matrices at t=0 vs t=0.3 for every clip;
  legacy `player.glb` still parses with no skin data and identical vertices.
  Note: `cargo test -p wasm_game --lib` cannot link on a Linux host because the
  pre-existing `SurfaceTarget::Canvas` calls are wasm-only; the pure sampler and
  parser were exercised through the temporary host harness instead.

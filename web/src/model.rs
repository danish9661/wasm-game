//! GLB -> GPU-ready mesh data for the additive 3D render path.
//!
//! Art contract (docs/ART_DIRECTION.md): Y-up, base at y = 0, one flat material
//! per colour, < 500 triangles. We bake each glTF node transform into the vertex
//! positions/normals and copy the material base colour into a per-vertex colour
//! attribute, so every model ends up as one interleaved vertex buffer + one u32
//! index buffer that the simple flat/lit pipeline in `pipeline3d` can draw with
//! instancing. No PBR, no textures, no heavy math dependency.

/// Pure CPU glTF animation sampler (declared here so `lib.rs` stays untouched).
#[path = "skin.rs"]
pub mod skin;

/// Tiny column-major 4x4 matrix helpers. Shared with `pipeline3d` so the 3D
/// path stays self-contained and does not need `glam`.
pub(crate) mod math4 {
    pub type Mat4 = [[f32; 4]; 4];

    pub fn identity() -> Mat4 {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    /// `a * b` (both column-major: `m[column][row]`).
    pub fn multiply(a: &Mat4, b: &Mat4) -> Mat4 {
        let mut out = [[0.0f32; 4]; 4];
        for c in 0..4 {
            for r in 0..4 {
                out[c][r] = a[0][r] * b[c][0]
                    + a[1][r] * b[c][1]
                    + a[2][r] * b[c][2]
                    + a[3][r] * b[c][3];
            }
        }
        out
    }

    pub fn translation(x: f32, y: f32, z: f32) -> Mat4 {
        let mut m = identity();
        m[3][0] = x;
        m[3][1] = y;
        m[3][2] = z;
        m
    }

    pub fn scaling(x: f32, y: f32, z: f32) -> Mat4 {
        let mut m = identity();
        m[0][0] = x;
        m[1][1] = y;
        m[2][2] = z;
        m
    }

    /// Right-handed rotation around +Y (matches glTF convention).
    pub fn rotation_y(rad: f32) -> Mat4 {
        let (c, s) = (rad.cos(), rad.sin());
        [
            [c, 0.0, -s, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [s, 0.0, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    /// Right-handed rotation around +X: tips a figure forward/back after the
    /// yaw has been applied (pitch lean for animated characters).
    pub fn rotation_x(rad: f32) -> Mat4 {
        let (c, s) = (rad.cos(), rad.sin());
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, c, s, 0.0],
            [0.0, -s, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    /// Right-handed rotation around +Z: side-to-side lean in local space.
    pub fn rotation_z(rad: f32) -> Mat4 {
        let (c, s) = (rad.cos(), rad.sin());
        [
            [c, s, 0.0, 0.0],
            [-s, c, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    /// Transform a point (applies translation + w divide).
    pub fn transform_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
        let x = m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0];
        let y = m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1];
        let z = m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2];
        let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
        if w.abs() > 1e-8 && (w - 1.0).abs() > 1e-8 {
            [x / w, y / w, z / w]
        } else {
            [x, y, z]
        }
    }

    /// Transform a direction/normal with the upper 3x3 and renormalise.
    /// (The assets use rigid transforms and uniform scale, so an inverse
    /// transpose is unnecessary here.)
    pub fn transform_direction(m: &Mat4, v: [f32; 3]) -> [f32; 3] {
        let x = m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2];
        let y = m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2];
        let z = m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2];
        let len = (x * x + y * y + z * z).sqrt();
        if len > 1e-8 {
            [x / len, y / len, z / len]
        } else {
            [0.0, 1.0, 0.0]
        }
    }

    /// Orthographic projection with WebGPU's 0..1 depth range.
    /// `n`/`f` are positive distances in front of the camera; view-space z is
    /// negative there.
    pub fn ortho(left: f32, right: f32, bottom: f32, top: f32, n: f32, f: f32) -> Mat4 {
        let mut m = identity();
        m[0][0] = 2.0 / (right - left);
        m[1][1] = 2.0 / (top - bottom);
        m[2][2] = 1.0 / (n - f);
        m[3][0] = -(right + left) / (right - left);
        m[3][1] = -(top + bottom) / (top - bottom);
        m[3][2] = n / (n - f);
        m
    }

    /// Right-handed look-at: camera looks down view-space -Z.
    pub fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat4 {
        let sub = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] {
            [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
        };
        let cross = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let dot = |a: [f32; 3], b: [f32; 3]| -> f32 {
            a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
        };
        let norm = |v: [f32; 3]| -> [f32; 3] {
            let l = (dot(v, v)).sqrt();
            if l > 1e-8 {
                [v[0] / l, v[1] / l, v[2] / l]
            } else {
                [0.0, 1.0, 0.0]
            }
        };
        let z = norm(sub(eye, target)); // "backward"
        let x = norm(cross(up, z)); // "right"
        let y = cross(z, x); // "up"
        [
            [x[0], y[0], z[0], 0.0],
            [x[1], y[1], z[1], 0.0],
            [x[2], y[2], z[2], 0.0],
            [-dot(x, eye), -dot(y, eye), -dot(z, eye), 1.0],
        ]
    }
}

/// Floats per vertex: position xyz, normal xyz, colour rgb.
pub const MODEL_VERTEX_FLOATS: usize = 9;
pub const MODEL_VERTEX_STRIDE: u64 = (MODEL_VERTEX_FLOATS * 4) as u64;

// --- glTF skinning / animation data ---------------------------------------
// Everything in this section is plain owned data (no `gltf` lifetimes, no GPU
// resources) so the sampler in `skin.rs` can run on the host in unit tests.

/// One skin: the node index of every joint (skin order) and its inverse bind
/// matrix. `joint_matrix[i] = world(joints[i]) * inverse_bind_matrices[i]`.
#[derive(Clone, Debug, Default)]
pub struct SkinData {
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Vec<math4::Mat4>,
}

/// Rest transform of one glTF node. Animation channels override these values
/// before the local matrix `T * R * S` is built by the sampler.
#[derive(Clone, Debug)]
pub struct NodeInfo {
    pub parent: Option<usize>,
    pub translation: [f32; 3],
    /// Quaternion in `[x, y, z, w]` order (glTF convention).
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for NodeInfo {
    fn default() -> Self {
        Self {
            parent: None,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

/// Which TRS property an animation channel drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimProperty {
    Translation,
    Rotation,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimInterpolation {
    Step,
    Linear,
    /// glTF cubic splines carry in/out tangents. The sampler falls back to
    /// linear interpolation between the spline vertices (documented in
    /// docs/GPU_SKINNING.md); authored clips use LINEAR.
    CubicSpline,
}

/// One parsed glTF animation channel: times (seconds) and the matching values.
#[derive(Clone, Debug)]
pub struct AnimChannel {
    pub node: usize,
    pub property: AnimProperty,
    pub interpolation: AnimInterpolation,
    pub times: Vec<f32>,
    /// 3 floats for translation/scale, 4 for rotation `[x, y, z, w]`.
    pub values: Vec<[f32; 4]>,
}

/// A named clip: a bundle of channels sharing one timeline.
#[derive(Clone, Debug, Default)]
pub struct AnimationClip {
    pub name: String,
    pub duration: f32,
    pub channels: Vec<AnimChannel>,
}

/// One GPU-ready GLB model. Geometries from every mesh primitive and every
/// node are merged into a single vertex/index pair; node transforms and
/// material colours are already baked into the vertices.
///
/// For a skinned GLB the mesh-local positions/normals are kept instead (the
/// vertex shader applies the joint matrices) and `joint_buffer`/`weight_buffer`
/// carry the per-vertex `JOINTS_0` / `WEIGHTS_0` attributes.
pub struct Model {
    pub name: String,
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub vertex_count: u32,
    pub index_count: u32,
    /// Material base colours seen while parsing (diagnostics / future use).
    pub base_colours: Vec<[f32; 3]>,
    /// True when this model needs the skinned pipeline.
    pub skinned: bool,
    /// `u32x4` joint indices, one per vertex (skinned models only).
    pub joint_buffer: Option<wgpu::Buffer>,
    /// `f32x4` weights, one per vertex (skinned models only).
    pub weight_buffer: Option<wgpu::Buffer>,
}

/// Reinterpret an f32 slice as raw bytes for `queue.write_buffer`.
/// (Avoids pulling `bytemuck` in just for a cast.)
fn f32_bytes(data: &[f32]) -> &[u8] {
    // SAFETY: f32 is 4 bytes with no padding, and every bit pattern is valid u8.
    unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 4) }
}

fn u32_bytes(data: &[u32]) -> &[u8] {
    // SAFETY: u32 is 4 bytes with no padding.
    unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 4) }
}

/// Upload bytes to a freshly-created vertex/index buffer.
fn upload_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    bytes: &[u8],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        // wgpu requires a non-zero size that is a multiple of 4.
        size: bytes.len().max(4) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !bytes.is_empty() {
        queue.write_buffer(&buffer, 0, bytes);
    }
    buffer
}

/// Per-vertex skin attributes gathered alongside the normal vertex stream.
/// Slot 0 is a reserved identity joint, so any non-skinned primitive in a
/// skinned document can safely reference it with weight 1.
struct SkinContext {
    /// glTF node index -> global joint slot (slot 0 is the identity joint).
    slots: std::collections::HashMap<usize, u32>,
    joints: Vec<[u32; 4]>,
    weights: Vec<[f32; 4]>,
}

/// Recursively walk a glTF node tree, appending transformed geometry.
/// When `skin` is `Some`, skinned primitives keep mesh-local positions (the
/// shader applies the joints) and contribute JOINTS_0 / WEIGHTS_0 values.
fn walk_node(
    node: gltf::Node<'_>,
    parent: &math4::Mat4,
    buffers: &[gltf::buffer::Data],
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u32>,
    base_colours: &mut Vec<[f32; 3]>,
    skin: &mut Option<SkinContext>,
) {
    // glTF matrices are column-major, matching our Mat4 layout directly.
    let world = math4::multiply(parent, &node.transform().matrix());

    // Skill-generated colliders are glTF nodes named *_col / *_collider. They
    // are gameplay metadata, not artwork: drawing them made featureless white
    // cubes appear in the world. Skip the mesh but still walk children.
    let node_name = node.name().unwrap_or("").to_ascii_lowercase();
    let is_collider = node_name.ends_with("_col") || node_name.contains("collider");
    if is_collider {
        for child in node.children() {
            walk_node(child, &world, buffers, vertices, indices, base_colours, &mut *skin);
        }
        return;
    }

    if let Some(mesh) = node.mesh() {
        for primitive in mesh.primitives() {
            // We only draw triangles; points/lines are not part of the art spec.
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = primitive.reader(|buffer| Some(&buffers[buffer.index()].0));
            let positions: Vec<[f32; 3]> = match reader.read_positions() {
                Some(iter) => iter.collect(),
                None => continue,
            };
            if positions.is_empty() {
                continue;
            }
            let normals: Option<Vec<[f32; 3]>> = reader.read_normals().map(|it| it.collect());
            // A skinned mesh's node transform is ignored by the glTF spec: the
            // joint matrices already carry the world transforms. Keep the
            // mesh-local positions/normals so the GPU can skin them.
            let skinned_prim = node.skin().is_some() && skin.is_some();
            let joints: Vec<[u32; 4]> = match (skinned_prim, reader.read_joints(0)) {
                (true, Some(j)) => j
                    .into_u16()
                    .map(|v| {
                        let ctx = skin.as_ref().unwrap();
                        [
                            *ctx.slots.get(&(v[0] as usize)).unwrap_or(&0),
                            *ctx.slots.get(&(v[1] as usize)).unwrap_or(&0),
                            *ctx.slots.get(&(v[2] as usize)).unwrap_or(&0),
                            *ctx.slots.get(&(v[3] as usize)).unwrap_or(&0),
                        ]
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let weights: Vec<[f32; 4]> = match (skinned_prim, reader.read_weights(0)) {
                (true, Some(w)) => w.into_f32().collect(),
                _ => Vec::new(),
            };
            let primitive_indices: Vec<u32> = match reader.read_indices() {
                Some(iter) => iter.into_u32().collect(),
                None => (0..positions.len() as u32).collect(),
            };

            // Flat-shaded low-poly: use the material base colour as the vertex
            // colour, falling back to white if a primitive has no material.
            let factor = primitive
                .material()
                .pbr_metallic_roughness()
                .base_color_factor();
            let colour = [factor[0], factor[1], factor[2]];
            base_colours.push(colour);

            let base = (vertices.len() / MODEL_VERTEX_FLOATS) as u32;
            for (i, p) in positions.iter().enumerate() {
                let (wp, n) = if skinned_prim {
                    (
                        *p,
                        match normals.as_ref() {
                            Some(ns) => ns[i],
                            None => [0.0, 1.0, 0.0],
                        },
                    )
                } else {
                    (
                        math4::transform_point(&world, *p),
                        match normals.as_ref() {
                            Some(ns) => math4::transform_direction(&world, ns[i]),
                            None => [0.0, 1.0, 0.0],
                        },
                    )
                };
                vertices.extend_from_slice(&[
                    wp[0], wp[1], wp[2], // position
                    n[0], n[1], n[2], // normal
                    colour[0], colour[1], colour[2], // vertex colour
                ]);
                if let Some(ctx) = skin.as_mut() {
                    // This runs for every vertex when the document has a skin,
                    // keeping the skin attribute arrays aligned with `vertices`.
                    if skinned_prim {
                        ctx.joints.push(joints.get(i).copied().unwrap_or([0; 4]));
                        ctx.weights.push(weights.get(i).copied().unwrap_or([1.0, 0.0, 0.0, 0.0]));
                    } else {
                        ctx.joints.push([0; 4]);
                        ctx.weights.push([1.0, 0.0, 0.0, 0.0]);
                    }
                }
            }
            for index in primitive_indices {
                indices.push(base + index);
            }
        }
    }

    for child in node.children() {
        walk_node(child, &world, buffers, vertices, indices, base_colours, skin);
    }
}

/// Parsed geometry, before GPU upload. Kept separate so the glTF conversion
/// can be tested on the host without a WebGPU device.
///
/// This struct intentionally keeps its original four fields: generated terrain
/// and the built-in quads construct it directly. Skin data travels separately
/// in `ParsedSkin` so those call sites stay untouched.
pub struct ParsedGeometry {
    pub name: String,
    pub vertices: Vec<f32>,
    pub indices: Vec<u32>,
    pub base_colours: Vec<[f32; 3]>,
}

/// All glTF data needed to sample and render a skin, kept out of
/// `ParsedGeometry` for backward compatibility.
#[derive(Clone, Debug, Default)]
pub struct ParsedSkin {
    /// True when at least one skinned primitive and a skin were found.
    pub skinned: bool,
    pub joints: Vec<[u32; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub skin: Option<SkinData>,
    pub animations: Vec<AnimationClip>,
    pub nodes: Vec<NodeInfo>,
}

/// Unit billboard quad in the local XY plane, normal facing +Z. Instances are
/// rotated to face the isometric camera and tinted per sprite, so HP bars,
/// projectiles, loot, particles and weather can be drawn by the same 3D pass
/// instead of disappearing when the 2.5D path is toggled off.
pub fn unit_quad() -> ParsedGeometry {
    ParsedGeometry {
        name: "billboard".to_string(),
        vertices: vec![
            -1.0, -1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
            1.0, -1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
            1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
            -1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
        base_colours: vec![[1.0, 1.0, 1.0]],
    }
}

/// Flat ground quad in the local XZ plane, normal +Y. Used for sprites that
/// lie on the terrain (puddles, telegraph rings, loot diamonds, floors) so
/// they are not drawn as upright cards when the 3D pass is active.
pub fn unit_ground_quad() -> ParsedGeometry {
    ParsedGeometry {
        name: "ground_quad".to_string(),
        vertices: vec![
            -1.0, 0.0, -1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0,
            1.0, 0.0, -1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0,
            1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0,
            -1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0,
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
        base_colours: vec![[1.0, 1.0, 1.0]],
    }
}

/// Parse a GLB into interleaved vertices + u32 indices, baking node transforms
/// and material base colours. No GPU resources involved. Skin data (if any)
/// is parsed as well but discarded here, keeping this legacy API unchanged.
pub fn parse_glb(bytes: &[u8]) -> Result<ParsedGeometry, String> {
    Ok(parse_glb_with_skin(bytes)?.0)
}

/// Parse both the drawable geometry and the skin/animation data of a GLB.
/// The latter is independent of `ParsedGeometry` so existing callers (generated
/// terrain, quads, baked-pose GLBs) keep their original layout and behaviour.
pub fn parse_glb_with_skin(bytes: &[u8]) -> Result<(ParsedGeometry, ParsedSkin), String> {
    let (document, buffers, _images) =
        gltf::import_slice(bytes).map_err(|e| format!("gltf import failed: {e}"))?;

    // Node table: parents are needed to rebuild animated world matrices.
    let mut nodes: Vec<NodeInfo> = Vec::new();
    for node in document.nodes() {
        let (translation, rotation, scale) = node.transform().decomposed();
        nodes.push(NodeInfo {
            parent: None,
            translation,
            rotation,
            scale,
        });
    }
    for node in document.nodes() {
        let parent = node.index();
        for child in node.children() {
            if let Some(info) = nodes.get_mut(child.index()) {
                info.parent = Some(parent);
            }
        }
    }

    // Skins: slot 0 is a reserved identity joint. JOINTS_0 values are glTF
    // *node* indices, so remap them to these compact slots at parse time.
    let mut skin_data = SkinData {
        joints: vec![usize::MAX],
        inverse_bind_matrices: vec![math4::identity()],
    };
    let mut slots = std::collections::HashMap::new();
    for skin in document.skins() {
        let ibms: Vec<math4::Mat4> = skin
            .reader(|buffer| Some(&buffers[buffer.index()].0))
            .read_inverse_bind_matrices()
            .map(|it| it.collect())
            .unwrap_or_default();
        for (j, joint) in skin.joints().enumerate() {
            let node_index = joint.index();
            if !slots.contains_key(&node_index) {
                let slot = skin_data.joints.len() as u32;
                slots.insert(node_index, slot);
                skin_data.joints.push(node_index);
                skin_data
                    .inverse_bind_matrices
                    .push(ibms.get(j).copied().unwrap_or_else(math4::identity));
            }
        }
    }
    // `slots` contains glTF joint nodes only; slot 0 (identity) lives in
    // `skin_data`, so one real joint is enough to enable the skinned path.
    let has_skin = !slots.is_empty();

    let mut skin_ctx = if has_skin {
        Some(SkinContext {
            slots,
            joints: Vec::new(),
            weights: Vec::new(),
        })
    } else {
        None
    };

    let mut vertices: Vec<f32> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut base_colours: Vec<[f32; 3]> = Vec::new();

    // Prefer the default scene; fall back to walking all root nodes when a
    // document has no scene set (still produces geometry for such assets).
    if let Some(scene) = document.scenes().next() {
        for root in scene.nodes() {
            walk_node(
                root,
                &math4::identity(),
                &buffers,
                &mut vertices,
                &mut indices,
                &mut base_colours,
                &mut skin_ctx,
            );
        }
    } else {
        for root in document.nodes() {
            walk_node(
                root,
                &math4::identity(),
                &buffers,
                &mut vertices,
                &mut indices,
                &mut base_colours,
                &mut skin_ctx,
            );
        }
    }

    if indices.is_empty() {
        return Err("GLB contained no triangle geometry".to_string());
    }

    // Animation channels: owned times/values so sampling needs neither the
    // document nor the GLB bytes.
    let mut animations: Vec<AnimationClip> = Vec::new();
    for anim in document.animations() {
        let mut duration = 0.0f32;
        let mut channels = Vec::new();
        for channel in anim.channels() {
            let target = channel.target();
            let property = match target.property() {
                gltf::animation::Property::Translation => AnimProperty::Translation,
                gltf::animation::Property::Rotation => AnimProperty::Rotation,
                gltf::animation::Property::Scale => AnimProperty::Scale,
                gltf::animation::Property::MorphTargetWeights => continue,
            };
            let interpolation = match channel.sampler().interpolation() {
                gltf::animation::Interpolation::Step => AnimInterpolation::Step,
                gltf::animation::Interpolation::Linear => AnimInterpolation::Linear,
                gltf::animation::Interpolation::CubicSpline => AnimInterpolation::CubicSpline,
            };
            let reader = channel.reader(|buffer| Some(&buffers[buffer.index()].0));
            let times: Vec<f32> = reader.read_inputs().map(|it| it.collect()).unwrap_or_default();
            if times.is_empty() {
                continue;
            }
            duration = duration.max(times[times.len() - 1]);
            let values: Vec<[f32; 4]> = match reader.read_outputs() {
                Some(gltf::animation::util::ReadOutputs::Translations(v)) => v
                    .map(|t| [t[0], t[1], t[2], 0.0])
                    .collect(),
                Some(gltf::animation::util::ReadOutputs::Scales(v)) => {
                    v.map(|s| [s[0], s[1], s[2], 0.0]).collect()
                }
                Some(gltf::animation::util::ReadOutputs::Rotations(r)) => {
                    r.into_f32().map(|q| [q[0], q[1], q[2], q[3]]).collect()
                }
                _ => continue,
            };
            if values.len() < times.len() {
                continue;
            }
            channels.push(AnimChannel {
                node: target.node().index(),
                property,
                interpolation,
                times,
                values,
            });
        }
        if channels.is_empty() {
            continue;
        }
        let name = anim
            .name()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("clip_{}", anim.index()));
        animations.push(AnimationClip {
            name,
            duration,
            channels,
        });
    }

    let name = document
        .scenes()
        .next()
        .and_then(|s| s.name().map(str::to_owned))
        .unwrap_or_else(|| "model".to_string());
    let geometry = ParsedGeometry {
        name,
        vertices,
        indices,
        base_colours,
    };
    let ctx = skin_ctx.unwrap_or(SkinContext {
        slots: std::collections::HashMap::new(),
        joints: Vec::new(),
        weights: Vec::new(),
    });
    let vertex_count = geometry.vertices.len() / MODEL_VERTEX_FLOATS;
    let skinned = has_skin
        && ctx.joints.len() == vertex_count
        && ctx.weights.len() == vertex_count;
    let parsed_skin = ParsedSkin {
        skinned,
        joints: ctx.joints,
        weights: ctx.weights,
        skin: if has_skin { Some(skin_data) } else { None },
        animations,
        nodes,
    };
    Ok((geometry, parsed_skin))
}

/// Upload already-parsed `[pos(3), normal(3), colour(3)]` geometry.
///
/// Shared by the GLB loader and the generated terrain heightfield so both go
/// through exactly one vertex/index layout for the 3D pipeline.
pub fn upload_geometry(
    parsed: ParsedGeometry,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> Model {
    let ParsedGeometry {
        name,
        vertices,
        indices,
        base_colours,
    } = parsed;
    let vertex_buffer = upload_buffer(
        device,
        queue,
        "glb_vertices",
        f32_bytes(&vertices),
    );
    // Index buffers need INDEX usage, not VERTEX — build it separately.
    let index_bytes = u32_bytes(&indices);
    let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("glb_indices"),
        size: index_bytes.len().max(4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !index_bytes.is_empty() {
        queue.write_buffer(&index_buffer, 0, index_bytes);
    }

    Model {
        name,
        vertex_buffer,
        index_buffer,
        vertex_count: (vertices.len() / MODEL_VERTEX_FLOATS) as u32,
        index_count: indices.len() as u32,
        base_colours,
        skinned: false,
        joint_buffer: None,
        weight_buffer: None,
    }
}

/// Upload geometry together with JOINTS_0 / WEIGHTS_0 as separate vertex
/// buffers. The base `[pos, normal, colour]` layout is unchanged; the skinned
/// pipeline binds these two extra buffers at slots 1 and 2.
pub fn upload_skinned_geometry(
    parsed: ParsedGeometry,
    skin: ParsedSkin,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> Model {
    let mut model = upload_geometry(parsed, device, queue);
    if !skin.skinned {
        return model;
    }
    let mut joint_u32: Vec<u32> = Vec::with_capacity(skin.joints.len() * 4);
    for j in &skin.joints {
        joint_u32.extend_from_slice(j);
    }
    let mut weights: Vec<f32> = Vec::with_capacity(skin.weights.len() * 4);
    for w in &skin.weights {
        weights.extend_from_slice(w);
    }
    let joint_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("glb_joints0"),
        size: (joint_u32.len() * 4).max(4) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !joint_u32.is_empty() {
        queue.write_buffer(&joint_buffer, 0, u32_bytes(&joint_u32));
    }
    let weight_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("glb_weights0"),
        size: (weights.len() * 4).max(4) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !weights.is_empty() {
        queue.write_buffer(&weight_buffer, 0, f32_bytes(&weights));
    }
    model.skinned = true;
    model.joint_buffer = Some(joint_buffer);
    model.weight_buffer = Some(weight_buffer);
    model
}

/// Parse a GLB and upload its geometry to the GPU.
///
/// Uses the `gltf` crate (with its default `import`/`utils` features) for
/// parsing, then bakes node transforms + material colours into interleaved
/// `[pos(3), normal(3), colour(3)]` vertices and u32 indices.
pub fn load_glb(
    bytes: &[u8],
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> Result<Model, String> {
    Ok(upload_geometry(parse_glb(bytes)?, device, queue))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn asset(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("assets")
            .join("models")
            .join(format!("{name}.glb"))
    }

    #[test]
    fn parses_real_demo_assets() {
        for name in ["player", "tree", "house", "campfire", "rock", "crystal", "banner"] {
            let bytes = std::fs::read(asset(name)).expect("demo GLB missing");
            let parsed = parse_glb(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(parsed.vertices.len() % MODEL_VERTEX_FLOATS, 0, "{name}");
            assert!(!parsed.indices.is_empty(), "{name} has no indices");
            assert!(!parsed.base_colours.is_empty(), "{name} has no material");
            let vertex_count = parsed.vertices.len() / MODEL_VERTEX_FLOATS;
            for i in &parsed.indices {
                assert!((*i as usize) < vertex_count, "{name}: index out of range");
            }
            for v in &parsed.vertices {
                assert!(v.is_finite(), "{name}: non-finite vertex component");
            }
            eprintln!(
                "{name}: {} verts, {} indices, {} colours",
                vertex_count,
                parsed.indices.len(),
                parsed.base_colours.len()
            );
        }
    }
}

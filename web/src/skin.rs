//! Pure CPU skinning sampler for glTF 2.0 animations.
//!
//! Given the parsed node hierarchy, skin and animation channels from
//! [`crate::model::parse_glb_with_skin`], this module produces the flat matrix
//! array the vertex shader consumes: one column-major `mat4` per joint slot.
//!
//! `joint_matrix[i] = world(node_of_joint_i) * inverse_bind_matrix[i]`
//!
//! There is no WebGPU dependency here, so the whole sampling path is testable
//! on the host. Translation and scale interpolate linearly, rotations use
//! quaternion slerp (shorter arc). Step interpolation holds the previous
//! keyframe; cubic-spline clips are approximated by linear interpolation
//! between their spline vertices.

use crate::model::math4::{self, Mat4};
use crate::model::{
    AnimChannel, AnimInterpolation, AnimProperty, AnimationClip, NodeInfo, ParsedSkin, SkinData,
};

/// Parsed, owned data required to sample one skeleton.
pub struct SkinnedAsset {
    pub skin: SkinData,
    pub nodes: Vec<NodeInfo>,
    pub animations: Vec<AnimationClip>,
    /// Number of `mat4`s in a sampled matrix array (includes the identity slot).
    pub joint_count: usize,
}

impl SkinnedAsset {
    /// Build an asset from parsed GLB data. Returns `None` for a non-skinned
    /// document, so callers can keep the baked-pose fallback unchanged.
    pub fn from_parsed(parsed: ParsedSkin) -> Option<Self> {
        if !parsed.skinned {
            return None;
        }
        let skin = parsed.skin?;
        let joint_count = skin.joints.len();
        Some(Self {
            skin,
            nodes: parsed.nodes,
            animations: parsed.animations,
            joint_count,
        })
    }

    /// Names of all discovered clips, in document order.
    pub fn clip_names(&self) -> Vec<&str> {
        self.animations.iter().map(|c| c.name.as_str()).collect()
    }

    /// Duration (seconds) of a named clip, if it exists.
    pub fn clip_duration(&self, name: &str) -> Option<f32> {
        self.find_clip(name).map(|c| c.duration)
    }

    /// Find a clip by exact name, normalised name, common alias, or substring.
    /// The first clip is the last resort: a skinned GLB with any animation can
    /// still play something if its names do not match the gameplay states.
    pub fn find_clip(&self, name: &str) -> Option<&AnimationClip> {
        if self.animations.is_empty() {
            return None;
        }
        let key = normalise(name);
        for clip in &self.animations {
            if normalise(&clip.name) == key {
                return Some(clip);
            }
        }
        // Gameplay state names -> common authored clip names.
        let aliases: &[&str] = match key.as_str() {
            "attack1" => &["attack", "slash", "strike"],
            "attack" => &["attack1", "slash", "strike"],
            "hitlight" => &["hurt", "hit", "hitlight"],
            "hurt" => &["hitlight", "hit"],
            "dodgeroll" => &["dodge", "roll"],
            "run" => &["walk", "run"],
            _ => &[],
        };
        for alias in aliases {
            for clip in &self.animations {
                if normalise(&clip.name) == *alias {
                    return Some(clip);
                }
            }
        }
        for clip in &self.animations {
            let cn = normalise(&clip.name);
            if cn.contains(&key) || key.contains(&cn) {
                return Some(clip);
            }
        }
        self.animations.first()
    }

    /// Sample a named clip into a flat array of `joint_count * 16` floats.
    /// `wrap = true` loops with `rem_euclid`, so negative and very large times
    /// stay well behaved.
    pub fn sample_named(&self, name: &str, time: f32, wrap: bool) -> Vec<f32> {
        match self.find_clip(name) {
            Some(clip) => self.sample(clip, time, wrap),
            None => self.identity_matrices(),
        }
    }

    /// Sample a specific clip.
    pub fn sample(&self, clip: &AnimationClip, time: f32, wrap: bool) -> Vec<f32> {
        let mut out = self.identity_matrices();
        if clip.channels.is_empty() || clip.duration <= 0.0 {
            return out;
        }
        let t = if wrap && clip.duration > 0.0 {
            time.rem_euclid(clip.duration)
        } else {
            time.max(0.0).min(clip.duration)
        };

        // Animated local TRS values, seeded with each node's rest transform.
        let mut trs: Vec<([f32; 3], [f32; 4], [f32; 3])> = self
            .nodes
            .iter()
            .map(|n| (n.translation, n.rotation, n.scale))
            .collect();
        for channel in &clip.channels {
            if channel.node >= trs.len() || channel.times.is_empty() {
                continue;
            }
            let value = sample_channel(channel, t);
            let slot = &mut trs[channel.node];
            match channel.property {
                AnimProperty::Translation => slot.0 = [value[0], value[1], value[2]],
                AnimProperty::Rotation => slot.1 = value,
                AnimProperty::Scale => slot.2 = [value[0], value[1], value[2]],
            }
        }

        // glTF requires child node indices to be greater than their parent's,
        // so one forward pass resolves every world matrix.
        let mut locals: Vec<Mat4> = trs
            .iter()
            .map(|(t, r, s)| from_trs(*t, *r, *s))
            .collect();
        let mut world: Vec<Mat4> = Vec::with_capacity(locals.len());
        for (i, local) in locals.drain(..).enumerate() {
            let parent = self.nodes.get(i).and_then(|n| n.parent);
            let m = match parent {
                Some(p) if p < world.len() => math4::multiply(&world[p], &local),
                _ => local,
            };
            world.push(m);
        }

        for (slot, node_index) in self.skin.joints.iter().enumerate() {
            let m = match *node_index {
                usize::MAX => math4::identity(), // reserved identity slot
                n => match world.get(n) {
                    Some(joint_world) => math4::multiply(
                        joint_world,
                        &self.skin.inverse_bind_matrices[slot],
                    ),
                    None => math4::identity(),
                },
            };
            let base = slot * 16;
            for (c, col) in m.iter().enumerate() {
                out[base + c * 4..base + c * 4 + 4].copy_from_slice(col);
            }
        }
        out
    }

    fn identity_matrices(&self) -> Vec<f32> {
        let mut out = vec![0.0f32; self.joint_count * 16];
        for slot in 0..self.joint_count {
            let base = slot * 16;
            for i in 0..4 {
                out[base + i * 4 + i] = 1.0;
            }
        }
        out
    }
}

/// Case/punctuation-insensitive clip key: the asset may call it `Attack_1`
/// while gameplay calls it `attack_1`.
fn normalise(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Interpolate one channel's values at time `t`. Returns `[f32; 4]` for every
/// property; translation/scale only use the first three components.
fn sample_channel(channel: &AnimChannel, t: f32) -> [f32; 4] {
    let times = &channel.times;
    let values = &channel.values;
    if t <= times[0] {
        return values[0];
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return values[last];
    }
    let mut hi = 1;
    while hi < times.len() && times[hi] < t {
        hi += 1;
    }
    let i = hi - 1;
    let span = times[hi] - times[i];
    let f = if span > 1e-8 {
        ((t - times[i]) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if channel.interpolation == AnimInterpolation::Step {
        return values[i];
    }
    // Linear and cubic-spline (approximated by its spline vertices) both
    // blend the neighbouring keyframe values here.
    let a = values[i];
    let b = values[hi];
    let mut out = [0.0f32; 4];
    for k in 0..4 {
        out[k] = a[k] + (b[k] - a[k]) * f;
    }
    if channel.property == AnimProperty::Rotation {
        out = slerp(a, b, f);
    }
    out
}

/// Shortest-arc spherical interpolation of two quaternions `[x, y, z, w]`.
fn slerp(a: [f32; 4], b: [f32; 4], f: f32) -> [f32; 4] {
    let mut b = b;
    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    if dot < 0.0 {
        for x in &mut b {
            *x = -*x;
        }
        dot = -dot;
    }
    if dot > 0.9995 {
        let mut out = [0.0f32; 4];
        for k in 0..4 {
            out[k] = a[k] + (b[k] - a[k]) * f;
        }
        return normalise_quat(out);
    }
    let theta = dot.clamp(-1.0, 1.0).acos();
    let sin_theta = theta.sin();
    if sin_theta.abs() < 1e-6 {
        return a;
    }
    let wa = ((1.0 - f) * theta).sin() / sin_theta;
    let wb = (f * theta).sin() / sin_theta;
    normalise_quat([
        a[0] * wa + b[0] * wb,
        a[1] * wa + b[1] * wb,
        a[2] * wa + b[2] * wb,
        a[3] * wa + b[3] * wb,
    ])
}

fn normalise_quat(q: [f32; 4]) -> [f32; 4] {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len > 1e-8 {
        [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// Column-major `translation * rotation * scale` from glTF TRS values.
fn from_trs(t: [f32; 3], q: [f32; 4], s: [f32; 3]) -> Mat4 {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let r = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + z * w),
            2.0 * (x * z - y * w),
            0.0,
        ],
        [
            2.0 * (x * y - z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z + x * w),
            0.0,
        ],
        [
            2.0 * (x * z + y * w),
            2.0 * (y * z - x * w),
            1.0 - 2.0 * (x * x + y * y),
            0.0,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let mut m = math4::identity();
    for c in 0..3 {
        for r2 in 0..3 {
            m[c][r2] = r[c][r2] * s[c];
        }
    }
    m[3][0] = t[0];
    m[3][1] = t[1];
    m[3][2] = t[2];
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AnimInterpolation, AnimProperty};

    fn channel(node: usize, property: AnimProperty, times: &[f32], values: &[[f32; 4]]) -> AnimChannel {
        AnimChannel {
            node,
            property,
            interpolation: AnimInterpolation::Linear,
            times: times.to_vec(),
            values: values.to_vec(),
        }
    }

    /// Root -> hip -> head, with an identity slot at 0. The hip translates
    /// along X over a 2 s loop; the head rotates but returns to its start.
    fn fixture() -> SkinnedAsset {
        let nodes = vec![
            NodeInfo::default(),
            NodeInfo {
                parent: Some(0),
                ..NodeInfo::default()
            },
            NodeInfo {
                parent: Some(1),
                ..NodeInfo::default()
            },
        ];
        let skin = SkinData {
            joints: vec![usize::MAX, 1, 2],
            inverse_bind_matrices: vec![
                math4::identity(),
                math4::translation(-1.0, 0.0, 0.0),
                math4::identity(),
            ],
        };
        let clip = AnimationClip {
            name: "walk".to_string(),
            duration: 2.0,
            channels: vec![
                channel(
                    1,
                    AnimProperty::Translation,
                    &[0.0, 1.0, 2.0],
                    &[[0.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0]],
                ),
                channel(
                    2,
                    AnimProperty::Rotation,
                    &[0.0, 2.0],
                    &[
                        [0.0, 0.0, 0.0, 1.0],
                        [0.0, 0.0, 0.0, 1.0],
                    ],
                ),
            ],
        };
        let parsed = ParsedSkin {
            skinned: true,
            joints: Vec::new(),
            weights: Vec::new(),
            skin: Some(skin),
            animations: vec![clip],
            nodes,
        };
        SkinnedAsset::from_parsed(parsed).unwrap()
    }

    fn joint(m: &[f32], slot: usize) -> Mat4 {
        let b = slot * 16;
        let mut out = math4::identity();
        for c in 0..4 {
            out[c].copy_from_slice(&m[b + c * 4..b + c * 4 + 4]);
        }
        out
    }

    #[test]
    fn distinct_times_produce_distinct_joint_matrices() {
        let asset = fixture();
        let a = asset.sample_named("walk", 0.0, true);
        let b = asset.sample_named("walk", 1.0, true);
        assert_ne!(a, b, "t=0 and t=1 must differ");
        // World translation 1 applied to an inverse bind translation of -1:
        // the resulting joint matrix is the identity at the loop midpoint.
        let mid = joint(&b, 1);
        assert!((mid[3][0]).abs() < 1e-5, "expected identity, got {mid:?}");
        let start = joint(&a, 1);
        assert!((start[3][0] + 1.0).abs() < 1e-5, "expected -1 translation");
    }

    #[test]
    fn loop_wraps_forward_and_backward() {
        let asset = fixture();
        let at_zero = asset.sample_named("walk", 0.0, true);
        assert_eq!(at_zero, asset.sample_named("walk", 2.0, true));
        assert_eq!(at_zero, asset.sample_named("walk", -2.0, true));
        assert_eq!(
            asset.sample_named("walk", 1.5, true),
            asset.sample_named("walk", -0.5, true)
        );
    }

    #[test]
    fn rotation_uses_slerp() {
        let q90 = [0.0, (std::f32::consts::FRAC_PI_4).sin(), 0.0, (std::f32::consts::FRAC_PI_4).cos()];
        let mut asset = fixture();
        asset.animations[0].channels[1].values[1] = q90;
        let half = joint(&asset.sample_named("walk", 1.0, true), 2);
        // Halfway between the two keys is a 45° rotation, not 22.5°.
        let expected = std::f32::consts::FRAC_PI_4.cos();
        assert!((half[0][0] - expected).abs() < 1e-4, "got {}", half[0][0]);
        // Unwrapped t = duration keeps the final key; wrapped it returns to 0.
        let end = joint(&asset.sample(&asset.animations[0], 2.0, false), 2);
        assert!((end[0][0]).abs() < 1e-4, "90° about Y has m[0][0] = 0");
    }

    #[test]
    fn hierarchy_and_inverse_bind_matrices_are_applied() {
        let asset = fixture();
        let m = joint(&asset.sample_named("walk", 0.6, true), 2);
        // Head sits under the hip, which has moved 0.6 along X at t=0.6.
        assert!((m[3][0] - 0.6).abs() < 1e-4, "got {:?}", m[3]);
    }

    #[test]
    fn clip_discovery_handles_aliases_and_unknown_names() {
        let asset = fixture();
        assert_eq!(asset.clip_names(), vec!["walk"]);
        assert_eq!(asset.clip_duration("Walk"), Some(2.0));
        assert!(asset.find_clip("attack_1").is_some(), "falls back to first clip");
        assert_eq!(asset.sample_named("no_such_clip", 1.0, true).len(), asset.joint_count * 16);
    }
}

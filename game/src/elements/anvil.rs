//! Anvil: a shadowed stone base, tapered metal waist and a bright working
//! face, with a horn/heel balancing the silhouette and a dark hardy hole.
//! An occasional glint sweeps the face on a deterministic phase.

use crate::elements::prim::{anim_seed, shade, Part};

pub(crate) fn build(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    anim_time: f32,
) -> Vec<Part> {
    let metal = color;
    let seed = anim_seed(cx, cy);
    let glint = {
        let t = (anim_time * 0.5 + seed).fract();
        if t > 0.92 { ((t - 0.92) / 0.08).min(1.0) } else { 0.0 }
    };
    let mut parts = vec![
        // Shadowed base and a two-step waist that tapers toward the face.
        Part::vquad(cx, cy - 5.0, 7.0, 5.0, shade(metal, 0.55), alpha, true),
        Part::vquad(cx, cy - 9.0, 5.5, 5.0, shade(metal, 0.72), alpha, true),
        Part::vquad(cx, cy - 12.0, 4.0, 4.0, shade(metal, 0.88), alpha, false),
        // Working face, plus horn and heel so the sprite stays tile-centered.
        Part::diamond(cx, cy - 13.0, 11.0, 4.0, 0.0, shade(metal, 1.2), alpha, true),
        Part::diamond(cx - 9.5, cy - 13.0, 5.5, 2.0, 0.0, shade(metal, 1.05), alpha, true),
        Part::diamond(cx + 9.5, cy - 12.5, 4.0, 2.5, 0.0, shade(metal, 0.95), alpha, true),
        // Hardy hole punched into the face.
        Part::diamond(cx + 2.0, cy - 13.0, 1.5, 1.2, 0.0, [0.06, 0.06, 0.07], alpha, false),
    ];
    if glint > 0.01 {
        parts.push(Part::diamond(cx + 4.0, cy - 13.5, 2.0, 2.0, 0.0, [0.95, 0.95, 0.90], glint * 0.8, false));
    }
    parts
}

//! Chest: iron-banded wooden box with a gilded lid resting slightly ajar.
//! A dark seam under the rim, a lock plate and paired corner studs give the
//! small sprite readable structure at gameplay size. The lid shimmers with a
//! deterministic per-instance phase.

use crate::elements::prim::{anim_seed, shade, Part};

pub(crate) fn build(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    anim_time: f32,
) -> Vec<Part> {
    let wood = [0.45, 0.30, 0.14];
    let iron = [0.28, 0.24, 0.19];
    let gold = color;
    let seed = anim_seed(cx, cy);
    let shimmer = (anim_time * 2.5 + seed).sin() * 0.15 + 0.85;
    vec![
        // Box: shaded shell plus a lit front face (base stays on the ground).
        Part::vquad(cx, cy - 16.0, 13.0, 16.0, shade(wood, 0.8), alpha, true),
        Part::vquad(cx, cy - 15.0, 12.0, 14.0, wood, alpha, false),
        // Gilded isometric lid, lifted a touch so it reads as slightly open.
        Part::diamond(cx, cy - 20.0, 14.0, 6.0, 1.5, shade(gold, shimmer), alpha, true),
        // Lid seam: a dark reveal along the front lip sells the open state.
        Part::vquad(cx, cy - 13.4, 12.0, 1.6, shade(wood, 0.35), alpha, false),
        // Iron bands wrapping the front, kept inside the silhouette.
        Part::vquad(cx - 8.0, cy - 13.0, 1.4, 12.0, shade(iron, shimmer), alpha, false),
        Part::vquad(cx + 8.0, cy - 13.0, 1.4, 12.0, shade(iron, shimmer), alpha, false),
        // Lock plate and keyhole on the face.
        Part::diamond(cx, cy - 9.5, 3.2, 3.2, 0.0, shade(gold, shimmer), alpha, false),
        Part::diamond(cx, cy - 9.5, 1.1, 1.3, 0.0, [0.08, 0.07, 0.06], alpha, false),
        // Corner studs on the lid rim (symmetric pairs).
        Part::diamond(cx - 10.0, cy - 19.0, 1.1, 1.1, 1.5, shade(gold, shimmer * 1.1), alpha, false),
        Part::diamond(cx + 10.0, cy - 19.0, 1.1, 1.1, 1.5, shade(gold, shimmer * 1.1), alpha, false),
    ]
}

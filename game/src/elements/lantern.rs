//! Lantern: a metal-framed glass box on a post, with a hook and base.
//! The panes glow warmly and flicker on a deterministic per-instance phase.

use crate::elements::prim::{anim_seed, shade, Part};

pub(crate) fn build(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    anim_time: f32,
) -> Vec<Part> {
    let post = [0.30, 0.22, 0.14];
    let metal = [0.32, 0.30, 0.28];
    let seed = anim_seed(cx, cy);
    let flick = 0.85 + 0.15 * (anim_time * 12.0 + seed).sin();
    let glass = shade(color, flick);
    vec![
        // Post, foot and hanging hook — all anchored to the tile.
        Part::vquad(cx, cy - 17.0, 2.0, 17.0, shade(post, 0.85), alpha, true),
        Part::diamond(cx, cy - 1.5, 4.0, 1.5, 0.0, shade(metal, 0.8), alpha, true),
        Part::vquad(cx, cy - 29.0, 1.0, 3.0, metal, alpha, false),
        Part::diamond(cx, cy - 31.0, 1.6, 1.6, 0.0, metal, alpha, true),
        // Warm bloom behind the panes.
        Part::diamond(cx, cy - 21.0, 9.0, 9.0, 0.0, [1.0, 0.72, 0.28], 0.12 * alpha, false),
        // Glass panes and a brighter inner flame.
        Part::vquad(cx, cy - 26.0, 4.0, 8.0, glass, alpha * 0.9, false),
        Part::diamond(cx, cy - 22.0, 3.0, 4.5, 0.0, shade(glass, 1.2), alpha, false),
        // Frame rails and caps drawn last so they read as the metal cage.
        Part::vquad(cx - 5.0, cy - 27.0, 1.0, 10.0, metal, alpha, true),
        Part::vquad(cx + 5.0, cy - 27.0, 1.0, 10.0, metal, alpha, true),
        Part::diamond(cx, cy - 27.5, 5.5, 1.5, 0.0, shade(metal, 1.15), alpha, true),
        Part::diamond(cx, cy - 16.5, 5.5, 1.5, 0.0, shade(metal, 0.85), alpha, true),
    ]
}

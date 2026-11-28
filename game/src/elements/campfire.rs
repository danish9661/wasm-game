//! Campfire: crossed logs inside a stone ring, with a layered flame, a warm
//! emissive core and a few drifting embers. All motion is driven by
//! `anim_time` plus a per-instance seed, so it stays deterministic.

use crate::elements::prim::{anim_seed, shade, Part};

pub(crate) fn build(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    anim_time: f32,
) -> Vec<Part> {
    let log = [0.30, 0.20, 0.12];
    let stone = [0.46, 0.45, 0.46];
    let seed = anim_seed(cx, cy);
    let flick = 0.82 + 0.18 * (anim_time * 11.0 + seed).sin();
    let flame = shade(color, flick); // orange from StructureKind::Campfire
    let core = shade([1.0, 0.88, 0.42], flick);
    let sway = (anim_time * 7.0 + seed).sin() * 0.9;
    let mut parts = vec![
        // Soft warm halo, drawn behind everything and kept above the ground.
        Part::diamond(cx, cy - 16.0, 24.0, 14.0, 0.0, [1.0, 0.55, 0.18], 0.09 * alpha, false),
        Part::diamond(cx, cy - 16.0, 15.0, 11.0, 0.0, [1.0, 0.70, 0.30], 0.13 * alpha, false),
        // Stone ring: a higher back pair and a lower front pair.
        Part::diamond(cx - 12.0, cy - 3.5, 3.5, 2.6, 0.0, shade(stone, 0.85), alpha, true),
        Part::diamond(cx + 12.0, cy - 3.5, 3.5, 2.6, 0.0, shade(stone, 0.85), alpha, true),
        Part::diamond(cx - 5.0, cy - 2.2, 3.0, 2.2, 0.0, stone, alpha, true),
        Part::diamond(cx + 5.0, cy - 2.2, 3.0, 2.2, 0.0, stone, alpha, true),
        // Crossed logs: two stubby uprights plus a flat log laid across them.
        Part::vquad(cx - 6.0, cy - 9.0, 2.6, 9.0, shade(log, 0.85), alpha, true),
        Part::vquad(cx + 6.0, cy - 7.0, 2.6, 7.0, log, alpha, true),
        Part::diamond(cx, cy - 5.0, 10.0, 2.2, 0.0, shade(log, 1.15), alpha, false),
        // Layered flame: outer tongue, brighter mid tongue, emissive core.
        Part::diamond(cx + sway, cy - 14.0, 8.0, 11.0, 0.0, flame, alpha, true),
        Part::diamond(cx + sway * 0.5, cy - 18.0, 5.0, 7.0, 0.0, shade(flame, 1.1), alpha, true),
        Part::diamond(cx + sway * 0.4, cy - 18.5, 2.8, 4.5, 0.0, core, alpha, false),
    ];
    // Embers rise and fade on staggered, deterministic phases.
    for i in 0..3 {
        let drift = (anim_time * 0.8 + seed * 0.16 + i as f32 * 0.37).fract();
        let ex = cx + ((i as f32 + seed) * 2.4).sin() * (4.0 + i as f32 * 2.0);
        let ey = cy - 20.0 - drift * 12.0;
        let ea = (1.0 - drift) * 0.75 * alpha;
        parts.push(Part::diamond(ex, ey, 0.9, 1.2, 0.0, shade([1.0, 0.75, 0.30], flick), ea, false));
    }
    parts
}

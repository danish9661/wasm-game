//! Barrel: a wooden cask built from lit face + stave seams, bound by two
//! iron hoops and capped with a top rim. The whole body creaks gently on a
//! deterministic per-instance phase; hoops stay centered on the tile.

use crate::elements::prim::{anim_seed, shade, Part};

pub(crate) fn build(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    anim_time: f32,
) -> Vec<Part> {
    let wood = color;
    let iron = [0.26, 0.24, 0.22];
    let seed = anim_seed(cx, cy);
    let creak = (anim_time * 0.8 + seed).sin() * 0.3;
    vec![
        // Shaded shell and lit front face.
        Part::vquad(cx + creak, cy - 16.0, 8.0, 16.0, shade(wood, 0.78), alpha, true),
        Part::vquad(cx + creak * 0.9, cy - 15.0, 7.4, 14.0, wood, alpha, false),
        // Stave seams: two dark joints and one lit strip between them.
        Part::vquad(cx + creak * 0.9 - 3.4, cy - 14.5, 0.6, 13.0, shade(wood, 0.62), alpha, false),
        Part::vquad(cx + creak * 0.9 + 3.4, cy - 14.5, 0.6, 13.0, shade(wood, 0.62), alpha, false),
        Part::vquad(cx + creak * 0.9 - 1.1, cy - 14.5, 0.6, 13.0, shade(wood, 1.10), alpha, false),
        // Iron hoops, slightly wider than the body so they read as bands.
        Part::vquad(cx + creak * 0.5, cy - 12.8, 8.7, 2.6, iron, alpha, true),
        Part::vquad(cx + creak * 0.5, cy - 4.8, 8.7, 2.6, iron, alpha, true),
        // Top rim with a darker opening inset.
        Part::diamond(cx + creak, cy - 16.5, 8.0, 2.0, 0.0, shade(wood, 1.15), alpha, true),
        Part::diamond(cx + creak, cy - 16.5, 5.5, 1.2, 0.0, shade(wood, 0.75), alpha, false),
    ]
}

//! Pillar: a tapered, fluted column on a chamfered two-step foot, with a
//! carved capital, an abacus and a small sigil on the shaft. Kept about one
//! tile wide; interior bands never carry skirts, so no dark seams split the
//! shaft into plinths.

use crate::elements::prim::{shade, Part};

pub(crate) fn build(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    _anim_time: f32,
) -> Vec<Part> {
    let stone = color;
    let dark = shade(stone, 0.54);
    let lit = shade(stone, 1.25);
    vec![
        // Two-step chamfered foot.
        Part::vquad(cx, cy - 3.0, 11.0, 3.0, shade(stone, 0.66), alpha, true),
        Part::diamond(cx, cy - 3.0, 11.0, 3.4, 0.0, shade(stone, 0.95), alpha, false),
        Part::vquad(cx, cy - 4.2, 11.0, 0.9, lit, alpha, false),
        Part::vquad(cx, cy - 7.0, 9.0, 4.0, shade(stone, 0.78), alpha, false),
        Part::diamond(cx, cy - 7.0, 9.2, 2.6, 0.0, shade(stone, 1.05), alpha, false),
        // Shaft: one skirted mass, then progressively narrower faces from the
        // flared base to the neck so the column tapers instead of reading flat.
        Part::vquad(cx, cy - 37.0, 5.4, 30.0, shade(stone, 0.85), alpha, true),
        Part::vquad(cx, cy - 16.0, 6.8, 9.0, shade(stone, 0.92), alpha, false),
        Part::vquad(cx, cy - 26.0, 6.0, 10.0, shade(stone, 0.96), alpha, false),
        Part::vquad(cx, cy - 37.0, 5.4, 11.0, shade(stone, 1.02), alpha, false),
        // Flutes and their bright ridges, mirrored.
        Part::vquad(cx - 3.6, cy - 35.0, 0.7, 26.0, dark, alpha, false),
        Part::vquad(cx + 3.6, cy - 35.0, 0.7, 26.0, dark, alpha, false),
        Part::vquad(cx - 2.2, cy - 34.0, 0.6, 24.0, shade(stone, 1.16), alpha, false),
        Part::vquad(cx + 2.2, cy - 34.0, 0.6, 24.0, shade(stone, 1.16), alpha, false),
        // Stone courses: dark joint with a thin lit lip below.
        Part::vquad(cx, cy - 13.0, 6.8, 1.3, dark, alpha, false),
        Part::vquad(cx, cy - 11.7, 6.8, 0.8, lit, alpha, false),
        Part::vquad(cx, cy - 22.0, 6.0, 1.3, dark, alpha, false),
        Part::vquad(cx, cy - 20.7, 6.0, 0.8, lit, alpha, false),
        Part::vquad(cx, cy - 31.0, 5.4, 1.3, dark, alpha, false),
        Part::vquad(cx, cy - 29.7, 5.4, 0.8, lit, alpha, false),
        // Small incised sigil high on the shaft.
        Part::diamond(cx, cy - 26.5, 2.1, 2.8, 0.0, dark, alpha, false),
        Part::diamond(cx, cy - 26.5, 1.0, 1.5, 0.0, lit, alpha, false),
        // Echinus ring, capital, abacus and finial.
        Part::diamond(cx, cy - 38.5, 7.0, 1.8, 0.0, dark, alpha, false),
        Part::vquad(cx, cy - 41.0, 6.8, 4.0, shade(stone, 0.98), alpha, false),
        Part::vquad(cx, cy - 43.0, 9.0, 2.5, shade(stone, 1.06), alpha, false),
        Part::diamond(cx, cy - 43.5, 9.5, 2.6, 0.0, lit, alpha, false),
        Part::vquad(cx, cy - 47.5, 2.4, 3.5, shade(stone, 1.0), alpha, false),
        Part::diamond(cx, cy - 48.0, 3.2, 1.8, 0.0, lit, alpha, false),
    ]
}

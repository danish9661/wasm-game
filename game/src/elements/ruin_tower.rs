//! RuinTower: a broken stone watchtower — crenellated crown with a sheared
//! middle merlon, layered courses, a dark window with an ember inside, cracks
//! and a hole in the masonry, and fallen stones at its foot. Ominous accents
//! and the ragged top keep it distinct from an intact wall or pillar.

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
    let dark = shade(stone, 0.46);
    let cap = shade(stone, 1.14);
    let ember = [0.76, 0.30, 0.16];
    let mut parts = vec![
        // Main shaft and its grounded base.
        Part::vquad(cx, cy - 38.0, 10.0, 38.0, shade(stone, 0.82), alpha, true),
        Part::vquad(cx, cy - 4.0, 12.0, 4.0, shade(stone, 0.68), alpha, false),
        Part::vquad(cx, cy - 4.4, 12.0, 1.0, cap, alpha, false),
        // Broken crown: two surviving merlons, a shorter middle stub, chips.
        Part::vquad(cx, cy - 40.0, 12.0, 3.0, shade(stone, 0.74), alpha, false),
        Part::vquad(cx - 8.0, cy - 47.0, 3.2, 7.0, cap, alpha, false),
        Part::vquad(cx + 8.0, cy - 47.0, 3.2, 7.0, cap, alpha, false),
        Part::diamond(cx - 8.0, cy - 47.5, 3.4, 1.2, 0.0, shade(stone, 1.3), alpha, false),
        Part::diamond(cx + 8.0, cy - 47.5, 3.4, 1.2, 0.0, shade(stone, 1.3), alpha, false),
        Part::vquad(cx, cy - 44.0, 3.2, 4.0, shade(stone, 0.9), alpha, false),
        Part::diamond(cx - 5.5, cy - 45.5, 2.0, 2.0, 0.0, shade(stone, 0.58), alpha, false),
        Part::diamond(cx + 5.5, cy - 45.5, 2.0, 2.0, 0.0, shade(stone, 0.58), alpha, false),
        // Narrow window: dark void, bright jambs and lintel, ember at its foot.
        Part::vquad(cx, cy - 29.0, 3.6, 10.0, shade(stone, 0.26), alpha, false),
        Part::vquad(cx - 4.6, cy - 29.0, 0.9, 10.0, cap, alpha, false),
        Part::vquad(cx + 4.6, cy - 29.0, 0.9, 10.0, cap, alpha, false),
        Part::diamond(cx, cy - 38.2, 6.0, 1.8, 0.0, cap, alpha, false),
        Part::diamond(cx, cy - 27.0, 1.8, 3.0, 0.0, ember, alpha * 0.9, false),
        // A hole blown through the lower courses, with a chipped bright rim.
        Part::diamond(cx, cy - 13.0, 3.2, 3.6, 0.0, shade(stone, 0.28), alpha, false),
        Part::vquad(cx - 3.8, cy - 16.0, 0.8, 6.0, cap, alpha, false),
        Part::vquad(cx + 3.8, cy - 16.0, 0.8, 6.0, cap, alpha, false),
        // Cracks branching away from the hole, mirrored about the centre.
        Part::diamond(cx - 6.0, cy - 21.0, 0.9, 3.2, 0.0, dark, alpha, false),
        Part::diamond(cx + 6.0, cy - 21.0, 0.9, 3.2, 0.0, dark, alpha, false),
        Part::diamond(cx - 4.6, cy - 18.0, 2.0, 0.8, 0.0, dark, alpha, false),
        Part::diamond(cx + 4.6, cy - 18.0, 2.0, 0.8, 0.0, dark, alpha, false),
    ];

    // Stone courses with alternating vertical joints break up the shaft face.
    for (i, top) in [-34.0, -26.0, -18.0, -10.0].iter().enumerate() {
        parts.push(Part::vquad(cx, cy + top, 10.0, 1.2, dark, alpha, false));
        parts.push(Part::vquad(cx, cy + top + 1.2, 10.0, 0.8, cap, alpha, false));
        let joints: &[f32] = if i % 2 == 0 { &[-5.0, 5.0] } else { &[0.0] };
        for j in joints {
            parts.push(Part::vquad(cx + j, cy + top + 2.0, 0.9, 6.0, dark, alpha, false));
        }
    }

    // Fallen masonry on both sides of the base.
    parts.push(Part::diamond(cx - 14.0, cy - 1.5, 3.5, 2.2, 0.0, shade(stone, 0.74), alpha, false));
    parts.push(Part::diamond(cx + 14.0, cy - 1.5, 3.5, 2.2, 0.0, shade(stone, 0.74), alpha, false));
    parts.push(Part::diamond(cx - 9.5, cy - 0.8, 2.4, 1.5, 0.0, shade(stone, 0.9), alpha, false));
    parts.push(Part::diamond(cx + 9.5, cy - 0.8, 2.4, 1.5, 0.0, shade(stone, 0.9), alpha, false));

    parts
}

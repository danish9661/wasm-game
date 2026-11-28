//! Wall: a low coursed stone blockwork wall — staggered joints, mortar lines
//! and a capped top that catches the light. Used both in the world ring and in
//! interiors, so it must read as masonry and not as one flat grey slab.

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
    let mortar = shade(stone, 0.46);
    let lit = shade(stone, 1.18);
    let mut parts = vec![
        // Single skirted face supplies the outline; all courses sit inside it.
        Part::vquad(cx, cy - 24.0, 10.0, 24.0, shade(stone, 0.84), alpha, true),
        Part::vquad(cx, cy - 2.0, 10.5, 2.0, shade(stone, 0.68), alpha, false),
        Part::vquad(cx, cy - 2.4, 10.5, 0.7, lit, alpha, false),
        // Isometric cap and a thin bright arris along its front edge.
        Part::diamond(cx, cy - 24.0, 10.5, 3.6, 0.0, shade(stone, 1.04), alpha, false),
        Part::diamond(cx, cy - 25.4, 8.5, 1.3, 0.0, lit, alpha, false),
    ];

    // Four courses of blockwork: a dark bed joint, a lit lip below it, and
    // staggered vertical joints so long runs never read as one slab.
    for (i, top) in [-19.0, -13.0, -7.0].iter().enumerate() {
        parts.push(Part::vquad(cx, cy + top, 10.0, 1.2, mortar, alpha, false));
        parts.push(Part::vquad(cx, cy + top + 1.2, 10.0, 0.8, lit, alpha, false));
        let joints: &[f32] = if i % 2 == 0 { &[-5.0, 5.0] } else { &[0.0] };
        for j in joints {
            parts.push(Part::vquad(cx + j, cy + top + 2.0, 0.9, 6.0, mortar, alpha, false));
        }
    }
    parts.push(Part::vquad(cx, cy - 24.0, 0.9, 5.0, mortar, alpha, false));

    // A few lighter corner blocks hint at individual stones without clutter.
    parts.push(Part::diamond(cx - 8.0, cy - 10.0, 1.8, 2.0, 0.0, shade(stone, 1.06), alpha, false));
    parts.push(Part::diamond(cx + 8.0, cy - 10.0, 1.8, 2.0, 0.0, shade(stone, 1.06), alpha, false));
    parts.push(Part::diamond(cx - 8.0, cy - 17.0, 1.8, 2.0, 0.0, shade(stone, 1.06), alpha, false));
    parts.push(Part::diamond(cx + 8.0, cy - 17.0, 1.8, 2.0, 0.0, shade(stone, 1.06), alpha, false));

    parts
}

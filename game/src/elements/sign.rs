//! Sign: a wooden post carrying a board, with a carved arrow and scratch
//! marks on its face. The board wobbles slightly in the wind on a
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
    let post = [0.50, 0.34, 0.18];
    let board = color;
    let mark = [0.92, 0.84, 0.62];
    let seed = anim_seed(cx, cy);
    let wobble = (anim_time * 1.8 + seed).sin() * 0.8;
    vec![
        // Post rooted at the ground.
        Part::vquad(cx, cy - 13.0, 2.0, 13.0, shade(post, 0.8), alpha, true),
        // Isometric back plate plus a flat face for the markings.
        Part::diamond(cx + wobble, cy - 18.5, 11.0, 5.0, 0.0, shade(board, 0.7), alpha, true),
        Part::vquad(cx + wobble, cy - 22.5, 9.5, 8.5, board, alpha, true),
        // Carved scratch marks and a pale arrow pointing right.
        Part::vquad(cx + wobble - 2.0, cy - 20.5, 2.6, 1.0, shade(board, 0.5), alpha, false),
        Part::vquad(cx + wobble - 2.0, cy - 17.5, 2.6, 1.0, shade(board, 0.5), alpha, false),
        Part::vquad(cx + wobble + 1.0, cy - 19.3, 3.5, 1.2, mark, alpha, false),
        Part::diamond(cx + wobble + 5.0, cy - 19.3, 2.2, 2.2, 0.0, mark, alpha, false),
    ]
}

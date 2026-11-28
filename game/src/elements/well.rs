//! Well: a coursed stone ring with a visible water pool, a stepped pitched
//! roof carried on twin posts, and a bucket hanging from a rope. At gameplay
//! size the warm bucket and blue water read against the surrounding stone.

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
    let lit = shade(stone, 1.18);
    let water = [0.18, 0.40, 0.66];
    let sparkle = [0.52, 0.74, 0.92];
    let rope = [0.50, 0.37, 0.22];
    let wood = [0.44, 0.31, 0.19];
    let wood_lip = [0.70, 0.52, 0.30];
    vec![
        // Stone ring: one skirted body, coursed face with alternating joints.
        Part::vquad(cx, cy - 13.0, 13.0, 13.0, shade(stone, 0.72), alpha, true),
        Part::vquad(cx, cy - 12.0, 11.0, 11.0, shade(stone, 0.86), alpha, false),
        Part::vquad(cx, cy - 7.5, 13.0, 1.2, dark, alpha, false),
        Part::vquad(cx, cy - 6.3, 13.0, 0.8, lit, alpha, false),
        Part::vquad(cx - 6.5, cy - 13.0, 0.9, 5.5, dark, alpha, false),
        Part::vquad(cx + 6.5, cy - 13.0, 0.9, 5.5, dark, alpha, false),
        Part::vquad(cx, cy - 6.6, 0.9, 6.0, dark, alpha, false),
        // Isometric rim, shadowed mouth and the water surface inside it.
        Part::diamond(cx, cy - 13.5, 15.0, 6.0, 0.0, shade(stone, 1.02), alpha, true),
        Part::diamond(cx - 11.0, cy - 14.5, 2.4, 1.7, 0.0, lit, alpha, false),
        Part::diamond(cx + 11.0, cy - 14.5, 2.4, 1.7, 0.0, lit, alpha, false),
        Part::diamond(cx, cy - 13.0, 10.0, 4.4, 0.0, shade(stone, 0.24), alpha, false),
        Part::diamond(cx, cy - 12.4, 8.2, 3.6, 0.0, water, alpha, false),
        Part::diamond(cx - 2.4, cy - 12.9, 3.2, 1.1, 0.0, sparkle, alpha * 0.9, false),
        Part::diamond(cx + 3.6, cy - 11.6, 1.6, 0.8, 0.0, sparkle, alpha * 0.8, false),
        // Twin posts carrying the roof, mirrored about the well mouth.
        Part::vquad(cx - 10.5, cy - 31.0, 1.8, 18.0, shade(stone, 0.66), alpha, false),
        Part::vquad(cx + 10.5, cy - 31.0, 1.8, 18.0, shade(stone, 0.66), alpha, false),
        Part::vquad(cx - 10.5, cy - 30.0, 0.6, 16.0, shade(stone, 0.98), alpha, false),
        Part::vquad(cx + 10.5, cy - 30.0, 0.6, 16.0, shade(stone, 0.98), alpha, false),
        // Stepped pitched roof: eave, slopes, ridge.
        Part::vquad(cx, cy - 29.5, 15.0, 3.0, shade(stone, 0.62), alpha, true),
        Part::vquad(cx, cy - 32.5, 12.0, 3.0, shade(stone, 0.82), alpha, false),
        Part::vquad(cx, cy - 35.0, 8.5, 2.5, shade(stone, 1.0), alpha, false),
        Part::vquad(cx, cy - 37.0, 4.5, 2.0, shade(stone, 1.16), alpha, false),
        Part::diamond(cx, cy - 37.5, 5.5, 2.0, 0.0, shade(stone, 1.24), alpha, false),
        // Rope and bucket, hung centrally so the silhouette stays symmetric.
        Part::vquad(cx, cy - 33.0, 0.9, 13.0, rope, alpha, false),
        Part::vquad(cx, cy - 21.0, 3.0, 4.0, wood, alpha, false),
        Part::diamond(cx, cy - 21.0, 3.4, 1.1, 0.0, wood_lip, alpha, false),
        Part::vquad(cx, cy - 17.8, 3.0, 0.8, shade(wood, 0.65), alpha, false),
    ]
}

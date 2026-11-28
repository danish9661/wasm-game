//! Statue: a carved sentinel on a stepped, banded plinth. A single skirted
//! body mass supplies the silhouette; the lighter pieces layered on top sculpt
//! shoulders, a draped robe and hanging arms. Every carved detail is mirrored
//! about the tile centre so the figure stays symmetric at gameplay size.

use crate::elements::prim::{shade, Part};

pub(crate) fn build(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    _anim_time: f32,
) -> Vec<Part> {
    let s = color;
    let dark = shade(s, 0.5);
    let lit = shade(s, 1.22);
    vec![
        // Stepped plinth: broad foot, chamfered lip, carved band, narrower die.
        Part::vquad(cx, cy - 4.0, 11.0, 4.0, shade(s, 0.66), alpha, true),
        Part::diamond(cx, cy - 4.0, 11.5, 3.2, 0.0, shade(s, 0.94), alpha, false),
        Part::vquad(cx, cy - 5.4, 11.0, 1.0, lit, alpha, false),
        Part::vquad(cx, cy - 9.0, 9.0, 4.0, shade(s, 0.8), alpha, false),
        Part::vquad(cx, cy - 9.4, 9.0, 0.9, shade(s, 1.15), alpha, false),
        Part::vquad(cx, cy - 14.0, 7.5, 5.0, shade(s, 0.88), alpha, false),
        Part::diamond(cx, cy - 14.0, 8.0, 2.8, 0.0, shade(s, 1.08), alpha, false),
        // Subtle emblem cut into the pedestal face.
        Part::diamond(cx, cy - 11.0, 2.6, 2.6, 0.0, dark, alpha, false),
        Part::diamond(cx, cy - 11.0, 1.3, 1.5, 0.0, shade(s, 1.3), alpha, false),
        // Figure: shoulders, tapered robe, drapery folds and a hem shadow.
        Part::vquad(cx, cy - 35.0, 8.0, 21.0, shade(s, 0.82), alpha, true),
        Part::vquad(cx, cy - 35.0, 8.0, 6.0, lit, alpha, false),
        Part::vquad(cx, cy - 29.0, 6.4, 15.0, shade(s, 0.94), alpha, false),
        Part::vquad(cx - 3.4, cy - 29.0, 0.9, 15.0, shade(s, 0.62), alpha, false),
        Part::vquad(cx + 3.4, cy - 29.0, 0.9, 15.0, shade(s, 0.62), alpha, false),
        Part::vquad(cx - 1.4, cy - 28.0, 0.8, 13.0, shade(s, 1.15), alpha, false),
        Part::vquad(cx + 1.4, cy - 28.0, 0.8, 13.0, shade(s, 1.15), alpha, false),
        Part::vquad(cx, cy - 15.2, 6.4, 1.2, shade(s, 0.6), alpha, false),
        // Arms hanging clear of the robe, mirrored, with carved hands.
        Part::vquad(cx - 7.2, cy - 34.0, 2.0, 14.0, shade(s, 0.8), alpha, false),
        Part::vquad(cx + 7.2, cy - 34.0, 2.0, 14.0, shade(s, 0.8), alpha, false),
        Part::diamond(cx - 7.2, cy - 20.0, 2.0, 2.4, 0.0, shade(s, 1.0), alpha, false),
        Part::diamond(cx + 7.2, cy - 20.0, 2.0, 2.4, 0.0, shade(s, 1.0), alpha, false),
        // Neck, head, carved brow and eye sockets.
        Part::vquad(cx, cy - 38.0, 2.4, 5.0, shade(s, 0.7), alpha, false),
        Part::diamond(cx, cy - 42.0, 5.6, 7.0, 0.0, shade(s, 1.05), alpha, true),
        Part::diamond(cx, cy - 42.5, 4.2, 5.4, 0.0, shade(s, 1.2), alpha, false),
        Part::vquad(cx, cy - 47.0, 4.4, 2.6, shade(s, 0.78), alpha, false),
        Part::diamond(cx, cy - 47.0, 5.2, 1.6, 0.0, lit, alpha, false),
        Part::diamond(cx - 2.0, cy - 42.0, 1.1, 1.2, 0.0, dark, alpha, false),
        Part::diamond(cx + 2.0, cy - 42.0, 1.1, 1.2, 0.0, dark, alpha, false),
        Part::diamond(cx, cy - 38.8, 1.3, 0.9, 0.0, dark, alpha, false),
    ]
}

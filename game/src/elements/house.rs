//! Default world buildings (House / Cabin / Hut / Inn / Barn / Watchtower)
//! scattered through villages and the countryside so the world reads as
//! lived-in. Each is a substantial, proper building rather than a flat
//! silhouette: stone/wood walls, pitched or gambrel roofs, chimneys with
//! drifting smoke, lit windows and doorways that glow with a hint of the warm
//! interior beyond.

use crate::elements::prim::{shade, Part};

/// `kind`: 0 = house (stone, two storeys), 1 = cabin (wood), 2 = hut (small,
/// thatched), 3 = inn (broad tavern with a sign), 4 = barn (gambrel red barn),
/// 5 = watchtower (tall stone tower with a beacon).
pub(crate) fn build(
    kind: u8,
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _facing: (f32, f32),
    anim_time: f32,
) -> Vec<Part> {
    match kind {
        4 => barn(cx, cy, color, alpha, anim_time),
        5 => watchtower(cx, cy, color, alpha, anim_time),
        _ => cottage(kind, cx, cy, color, alpha, anim_time),
    }
}

/// House / Cabin / Hut / Inn: a walled building with a lit timber frame,
/// glowing windows, a hearth-lit doorway, a pitched roof with ridge shadow
/// and a smoking chimney. Walls carry horizontal courses + vertical posts;
/// every window gets a lintel, sill and shutter pair so facades read as
/// framed construction instead of flat color slabs.
fn cottage(
    kind: u8,
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    anim_time: f32,
) -> Vec<Part> {
    // (wall_w, wall_h, roof_h, roof_col, door_w, win_per, floors, lit_ratio)
    // `lit_ratio` is the share of windows burning warm at any moment: houses
    // glow in patchwork (some panes dark) so the village reads inhabited,
    // not floodlit. Roofs run dark against brightened walls so each house
    // reads as wall + lid instead of one mud slab; shutters below pick out
    // each home's color.
    let (wall_w, wall_h, roof_h, roof_col, door_w, win_per, floors, lit_ratio) = match kind {
        0 => (92.0, 110.0, 67.0, [0.30, 0.19, 0.13], 19.0, 2, 2, 0.7),
        1 => (74.0, 88.0, 56.0, [0.34, 0.20, 0.11], 15.0, 1, 1, 0.6),
        2 => (56.0, 65.0, 45.0, [0.55, 0.41, 0.18], 11.0, 1, 1, 0.5),
        // Inn: a broad, warm two-storey tavern — nearly every pane lit.
        _ => (110.0, 102.0, 50.0, [0.26, 0.15, 0.12], 22.0, 2, 2, 0.9),
    };
    let thatch = kind == 2;
    // Shutter / door accent per home, so houses tell apart at a glance.
    let accent = match kind {
        0 => [0.55, 0.18, 0.14], // house: deep red
        1 => [0.20, 0.38, 0.20], // cabin: forest green
        2 => [0.20, 0.35, 0.55], // hut: ocean blue
        _ => [0.55, 0.38, 0.14], // inn: brass gold
    };
    let wall = color;
    let dark = shade(wall, 0.62);
    let frame = shade(wall, 0.74);
    let lit = [1.0, 0.86, 0.46];
    // Hearth ember breathes: the doorway glows a touch brighter on a slow
    // cycle so entered homes feel occupied. Shared by door + threshold.
    let ember = 0.9 + 0.1 * (anim_time * 1.7).sin();
    let mut parts = Vec::new();

    // Foundation plinth.
    parts.push(Part::vquad(
        cx,
        cy - 5.0,
        wall_w / 2.0 + 2.0,
        5.0,
        dark,
        alpha,
        true,
    ));
    // Main wall block.
    parts.push(Part::vquad(
        cx,
        cy - wall_h,
        wall_w / 2.0,
        wall_h,
        wall,
        alpha,
        true,
    ));
    // Horizontal courses: stone bands on masonry, log seams + protruding
    // log ends on the cabin. Vertical posts at corners and center frame it.
    let courses = if thatch { 3 } else { 5 };
    for i in 1..courses {
        let yy = cy - wall_h + (wall_h * i as f32 / courses as f32);
        parts.push(Part::vquad(
            cx,
            yy,
            wall_w / 2.0 - 1.0,
            1.6,
            shade(wall, 0.82),
            alpha * 0.7,
            false,
        ));
        if kind == 1 {
            // Rounded log ends poking past the corners.
            for side in [-1.0, 1.0] {
                parts.push(Part::vquad(
                    cx + side * (wall_w / 2.0 - 2.5),
                    yy - 0.4,
                    2.0,
                    2.4,
                    dark,
                    alpha * 0.85,
                    false,
                ));
            }
        }
    }
    let post_col = shade(wall, 0.55);
    for px in [-wall_w / 2.0 + 2.0, 0.0, wall_w / 2.0 - 2.0] {
        parts.push(Part::vquad(
            cx + px,
            cy - wall_h,
            1.6,
            wall_h,
            post_col,
            alpha * 0.75,
            false,
        ));
    }
    // Windows in patchwork: a deterministic per-pane roll against `lit_ratio`
    // decides burning vs dark, so each house keeps its own lived-in pattern
    // across frames (no flicker) while the street reads varied.
    // Lit panes get shutters + crossbars + a wash; dark panes get a cold
    // blue-grey glass that catches a little skylight. A lintel and sill above
    // and below every opening give the facade readable joinery.
    let dark_glass = [0.24, 0.30, 0.38];
    let mut pane: u32 = (kind as u32).wrapping_mul(97).wrapping_add(13);
    for f in 0..floors {
        let fy = cy - wall_h * (0.42 + f as f32 * 0.40);
        for _ in 0..win_per {
            for side in [-1.0, 1.0] {
                pane = pane.wrapping_mul(1664525).wrapping_add(1013904223);
                let lit_pane = (pane % 100) < (lit_ratio * 100.0) as u32;
                let wx = cx + side * wall_w * 0.27;
                // Stone/timber surround: lintel, two shutters, sill.
                parts.push(Part::vquad(wx, fy - 9.0, 5.6, 1.8, frame, alpha, false));
                parts.push(Part::vquad(wx, fy + 0.4, 5.6, 1.8, frame, alpha, false));
                parts.push(Part::vquad(wx - 5.7, fy - 4.0, 1.8, 8.0, accent, alpha, false));
                parts.push(Part::vquad(wx + 5.7, fy - 4.0, 1.8, 8.0, accent, alpha, false));
                parts.push(Part::vquad(wx, fy - 4.0, 4.0, 8.0, [0.22, 0.16, 0.10], alpha, false));
                if lit_pane {
                    parts.push(Part::vquad(wx, fy - 3.0, 3.0, 6.0, lit, alpha, false));
                    parts.push(Part::vquad(wx, fy - 3.0, 0.4, 6.0, [0.22, 0.16, 0.10], alpha, false));
                    parts.push(Part::vquad(wx, fy - 0.4, 3.0, 0.4, [0.22, 0.16, 0.10], alpha, false));
                    // Lamplight wash: soft warm pool beneath each burning window.
                    parts.push(Part::diamond(wx, fy + 8.0, 6.5, 4.5, 0.0, [1.0, 0.72, 0.32], alpha * 0.16, false));
                } else {
                    parts.push(Part::vquad(wx, fy - 3.0, 3.0, 6.0, dark_glass, alpha, false));
                    parts.push(Part::vquad(wx, fy - 3.0, 3.0, 1.2, shade(dark_glass, 1.5), alpha * 0.8, false));
                }
            }
        }
    }
    // Glowing doorway with an arched cap, jambs + lintel, a brighter hearth
    // ember inside, and a warm threshold wash pooling at the step.
    let door_y = cy - door_w * 1.8;
    parts.push(Part::vquad(
        cx,
        door_y,
        door_w / 2.0,
        door_w * 1.8,
        shade(wall, 0.4),
        alpha,
        true,
    ));
    parts.push(Part::diamond(
        cx,
        door_y - 1.0,
        door_w / 2.0 + 1.0,
        4.0,
        0.0,
        shade(wall, 0.55),
        alpha,
        false,
    ));
    parts.push(Part::vquad(
        cx,
        door_y + 2.0,
        door_w / 2.0 - 1.5,
        door_w * 1.8 - 4.0,
        [0.48, 0.32, 0.13],
        alpha * 0.9,
        false,
    ));
    parts.push(Part::vquad(cx, door_y - 7.4, door_w / 2.0 + 3.0, 2.4, frame, alpha, false));
    for side in [-1.0, 1.0] {
        parts.push(Part::vquad(cx + side * (door_w / 2.0 + 1.2), door_y + 1.0, 1.6, door_w * 1.8 - 1.0, frame, alpha, false));
    }
    parts.push(Part::diamond(
        cx,
        door_y + door_w * 0.9,
        4.2,
        4.2,
        0.0,
        [1.0 * ember, 0.68 * ember, 0.26 * ember],
        alpha,
        false,
    ));
    // Threshold wash: hearth light spilling out of the open door.
    parts.push(Part::diamond(
        cx,
        cy + 2.0,
        door_w / 2.0 + 4.0,
        4.5,
        0.0,
        [1.0 * ember, 0.70 * ember, 0.30 * ember],
        alpha * 0.18,
        false,
    ));
    // A hanging inn sign for kind 3: stout post, broad board with a gold
    // fascia so it reads at distance; tucked close to the wall.
    if kind == 3 {
        parts.push(Part::vquad(cx + wall_w / 2.0 - 0.5, cy - wall_h * 0.62, 1.5, 10.0, [0.30, 0.20, 0.12], alpha, true));
        parts.push(Part::vquad(cx + wall_w / 2.0 + 8.0, cy - wall_h * 0.58, 11.0, 9.0, [0.45, 0.30, 0.18], alpha, true));
        parts.push(Part::vquad(cx + wall_w / 2.0 + 7.0, cy - wall_h * 0.55, 9.0, 2.5, [0.95, 0.80, 0.40], alpha, false));
    }
    // Pitched roof, set off from the wall by a deep eave shadow so the lid
    // reads separately from the facade. A ridge highlight runs down the lit
    // slope and staggered shingle rows step down the dark slope so the roof
    // reads as tiled, not a flat triangle. Thatch trades the tiles for a warm
    // straw fringe and a tufted ridge, keeping the hut small and golden.
    let roof_base_y = cy - wall_h;
    parts.push(Part::vquad(
        cx,
        roof_base_y - 1.0,
        wall_w / 2.0 + 4.0,
        5.0,
        shade(wall, 0.35),
        alpha,
        false,
    ));
    parts.push(Part::vquad(
        cx,
        roof_base_y - roof_h * 0.45,
        wall_w / 2.0 + 5.0,
        roof_h * 0.45,
        roof_col,
        alpha,
        true,
    ));
    parts.push(Part::diamond(
        cx,
        roof_base_y - roof_h,
        wall_w / 2.0 + 6.0,
        roof_h * 0.72,
        0.0,
        roof_col,
        alpha,
        true,
    ));
    parts.push(Part::vquad(
        cx,
        roof_base_y - roof_h * 0.95,
        1.0,
        roof_h * 0.5,
        shade(roof_col, 1.25),
        alpha * 0.8,
        false,
    ));
    let shingle = shade(roof_col, 0.72);
    if thatch {
        // Straw stalks hanging from the eave + a tousled ridge tuft.
        for i in -3..=3 {
            parts.push(Part::vquad(
                cx + i as f32 * (wall_w / 8.0),
                roof_base_y + 1.0,
                0.9,
                5.0,
                shade(roof_col, 1.2),
                alpha * 0.85,
                false,
            ));
        }
        parts.push(Part::diamond(
            cx,
            roof_base_y - roof_h,
            3.0,
            4.0,
            0.0,
            shade(roof_col, 1.3),
            alpha,
            false,
        ));
    } else {
        // Two staggered rows of short dashes stepping down the slope.
        for r in 0..2 {
            let ry = roof_base_y - roof_h * (0.28 + r as f32 * 0.26);
            let half = (wall_w / 2.0 + 5.0) * (0.58 + r as f32 * 0.22);
            let off = if r % 2 == 0 { 0.0 } else { 3.0 };
            let mut x = -half + off;
            while x < half {
                parts.push(Part::vquad(cx + x, ry, 2.6, 1.4, shingle, alpha * 0.7, false));
                x += 8.5;
            }
        }
    }
    // Chimney with a cap stone and drifting smoke, phased from the shared
    // animation clock so the village breathes together.
    let chx = cx + wall_w * 0.22;
    let chy = roof_base_y - roof_h * 0.7;
    let chimney_col = [0.5, 0.3, 0.22];
    parts.push(Part::vquad(chx, chy - roof_h * 0.5, 3.0, roof_h * 0.5, chimney_col, alpha, true));
    parts.push(Part::vquad(chx, chy - roof_h * 0.5 - 2.5, 4.0, 2.5, shade(chimney_col, 0.7), alpha, false));
    for i in 0..3 {
        let t = (anim_time * 0.6 + i as f32 * 0.5).fract();
        let sy = chy - 6.0 - t * 18.0;
        let sc = 2.0 + t * 3.5;
        parts.push(Part::diamond(
            chx + (t * 5.0 - 2.5),
            sy,
            sc,
            sc,
            0.0,
            [0.82, 0.82, 0.85],
            alpha * (1.0 - t) * 0.5,
            false,
        ));
    }
    parts
}

/// Red gambrel-roofed barn with big panelled double doors, a framed hayloft
/// window, timber posts and a two-row shingled roof with a ridge cap.
fn barn(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    _anim_time: f32,
) -> Vec<Part> {
    let wall_w = 116.0;
    let wall_h = 82.0;
    let wall = color;
    let dark = shade(wall, 0.62);
    let trim = [0.92, 0.88, 0.82];
    let roof_col = [0.38, 0.16, 0.14];
    let mut parts = Vec::new();

    parts.push(Part::vquad(cx, cy - 5.0, wall_w / 2.0 + 2.0, 5.0, dark, alpha, true));
    parts.push(Part::vquad(cx, cy - wall_h, wall_w / 2.0, wall_h, wall, alpha, true));
    // White trim boards + vertical timber posts so the red wall isn't flat.
    parts.push(Part::vquad(cx - wall_w / 2.0, cy - wall_h, 2.0, wall_h, trim, alpha, false));
    parts.push(Part::vquad(cx + wall_w / 2.0, cy - wall_h, 2.0, wall_h, trim, alpha, false));
    for px in [-wall_w / 4.0, 0.0, wall_w / 4.0] {
        parts.push(Part::vquad(cx + px, cy - wall_h, 1.8, wall_h, shade(wall, 0.7), alpha * 0.7, false));
    }

    // Big panelled double doors: jambs, rails, a center split and a lintel.
    let dw = 25.0;
    parts.push(Part::vquad(cx, cy - 36.0, dw / 2.0, 36.0, shade(wall, 0.5), alpha, true));
    parts.push(Part::vquad(cx, cy - 34.0, dw / 2.0 - 2.0, 34.0, [0.40, 0.16, 0.14], alpha * 0.9, false));
    parts.push(Part::vquad(cx, cy - 36.0, 0.8, 36.0, [0.25, 0.10, 0.08], alpha, false));
    for side in [-1.0, 1.0] {
        parts.push(Part::vquad(cx + side * (dw / 2.0 + 1.5), cy - 35.0, 1.8, 36.0, trim, alpha * 0.9, false));
    }
    for yy in [cy - 30.0, cy - 14.0] {
        parts.push(Part::vquad(cx, yy, dw / 2.0 - 1.0, 1.6, shade(wall, 0.35), alpha * 0.8, false));
    }
    parts.push(Part::vquad(cx, cy - 39.0, dw / 2.0 + 3.5, 2.6, trim, alpha, false));
    // Hayloft window with a frame and a warm lamplight wash down the wall.
    parts.push(Part::vquad(cx, cy - wall_h + 8.0, 5.5, 11.0, [0.22, 0.16, 0.10], alpha, false));
    parts.push(Part::vquad(cx, cy - wall_h + 9.5, 4.2, 8.5, [1.0, 0.86, 0.46], alpha, false));
    parts.push(Part::vquad(cx, cy - wall_h + 5.0, 7.0, 1.8, trim, alpha, false));
    parts.push(Part::vquad(cx, cy - wall_h + 19.5, 7.0, 1.8, trim, alpha, false));
    parts.push(Part::diamond(cx, cy - wall_h + 26.0, 8.0, 6.0, 0.0, [1.0, 0.72, 0.32], alpha * 0.16, false));

    // Gambrel roof: an eave slab plus a wide apex diamond in barn-red, with
    // two shingle rows stepping down both faces and a lit ridge cap.
    let roof_base_y = cy - wall_h;
    parts.push(Part::vquad(cx, roof_base_y - 17.0, wall_w / 2.0 + 5.5, 17.0, roof_col, alpha, true));
    parts.push(Part::diamond(cx, roof_base_y - 36.0, wall_w / 2.0 + 7.0, 31.0, 0.0, roof_col, alpha, true));
    parts.push(Part::vquad(cx, roof_base_y - 70.0, 1.8, 7.0, shade(roof_col, 1.3), alpha, false));
    let shingle = shade(roof_col, 0.7);
    for r in 0..2 {
        let ry = roof_base_y - (20.0 + r as f32 * 11.0);
        let half = (wall_w / 2.0 + 4.0) * (0.96 - r as f32 * 0.22);
        let mut x = -half + if r % 2 == 0 { 0.0 } else { 3.5 };
        while x < half {
            parts.push(Part::vquad(cx + x, ry, 2.6, 1.4, shingle, alpha * 0.7, false));
            x += 7.5;
        }
    }
    parts
}

/// Tall stone watchtower: a tapered, coursed shaft with recessed arrow slits,
/// a stout arched door, and a crenellated crown carrying a pulsing beacon.
/// Every part is centred on the tile (or mirrored about it) and the base sits
/// exactly on the ground line.
fn watchtower(
    cx: f32,
    cy: f32,
    color: [f32; 3],
    alpha: f32,
    anim_time: f32,
) -> Vec<Part> {
    let base_hw = 33.0;
    let top_hw = 23.0;
    let wall_h = 184.0;
    let wall = color;
    let dark = shade(wall, 0.55);
    let mortar = shade(wall, 0.72);
    let edge = shade(wall, 1.18);
    let mut parts = Vec::new();

    // Broad plinth: the tower steps out of the ground on squared footings.
    parts.push(Part::vquad(cx, cy - 7.0, base_hw + 3.0, 7.0, dark, alpha, true));
    parts.push(Part::vquad(cx, cy - 12.0, base_hw + 1.0, 5.0, shade(wall, 0.82), alpha, true));

    // Tapered shaft: six overlapping tiers, each slightly narrower than the
    // last. A lit left edge, a shaded right edge, a course band and a
    // staggered vertical joint per tier give the stonework depth at sprite
    // size without turning the tower into a flat grey column.
    let tiers = 6;
    let tier_h = (wall_h - 12.0) / tiers as f32;
    for i in 0..tiers {
        let t = i as f32 / (tiers - 1) as f32;
        let hw = base_hw + (top_hw - base_hw) * t;
        let top = cy - 12.0 - tier_h * (i as f32 + 1.0);
        let tone = 0.94 + if i % 2 == 0 { 0.07 } else { 0.0 } - t * 0.04;
        parts.push(Part::vquad(cx, top, hw, tier_h + 0.8, shade(wall, tone), alpha, true));
        parts.push(Part::vquad(cx - hw + 2.2, top, 1.5, tier_h, [1.0, 0.78, 0.42], alpha * 0.10, false));
        parts.push(Part::vquad(cx + hw - 1.6, top, 1.4, tier_h, shade(wall, 0.62), alpha * 0.75, false));
        parts.push(Part::vquad(cx, top + tier_h - 2.0, hw - 0.8, 1.6, mortar, alpha * 0.8, false));
        let jx = if i % 2 == 0 { -hw * 0.45 } else { hw * 0.15 };
        parts.push(Part::vquad(cx + jx, top + tier_h * 0.45, hw * 0.22, 1.2, mortar, alpha * 0.55, false));
    }

    // Arrow slits up the shaft: a deep dark recess with a warm inner sliver,
    // flanked by stone jambs and capped by a lintel and sill.
    for f in 0..3 {
        let fy = cy - wall_h * (0.30 + f as f32 * 0.20);
        parts.push(Part::vquad(cx, fy - 6.5, 2.3, 13.0, [0.10, 0.09, 0.08], alpha, false));
        parts.push(Part::vquad(cx - 0.8, fy - 5.0, 0.6, 10.0, [0.62, 0.40, 0.18], alpha * 0.65, false));
        for side in [-1.0, 1.0] {
            parts.push(Part::vquad(cx + side * 3.0, fy - 5.5, 0.8, 11.0, shade(wall, 0.8), alpha, false));
        }
        parts.push(Part::vquad(cx, fy - 9.0, 5.0, 2.4, edge, alpha, false));
        parts.push(Part::vquad(cx, fy + 6.0, 4.6, 2.0, mortar, alpha, false));
    }

    // Arched base entrance: recessed doorway, inner door, jambs and lintel,
    // a warm seam at the threshold and a soft pool of hearth light outside.
    let door_top = cy - 27.0;
    parts.push(Part::vquad(cx, door_top, 10.5, 27.0, dark, alpha, true));
    parts.push(Part::vquad(cx, door_top + 2.0, 7.5, 25.0, [0.34, 0.23, 0.15], alpha, false));
    parts.push(Part::diamond(cx, door_top, 10.5, 5.0, 0.0, dark, alpha, false));
    parts.push(Part::vquad(cx, door_top - 6.5, 12.5, 2.6, edge, alpha, false));
    for side in [-1.0, 1.0] {
        parts.push(Part::vquad(cx + side * 10.0, door_top + 1.0, 1.8, 26.0, mortar, alpha, false));
    }
    parts.push(Part::vquad(cx, cy - 3.0, 2.0, 3.0, [0.85, 0.60, 0.25], alpha * 0.85, false));
    parts.push(Part::diamond(cx, cy + 1.0, 14.0, 4.5, 0.0, [1.0, 0.70, 0.30], alpha * 0.16, false));

    // Battlement crown: a projecting cornice, a low parapet and five merlons
    // with bright cap stones. The gaps between them read as crenels.
    let top = cy - wall_h;
    parts.push(Part::vquad(cx, top - 3.0, top_hw + 4.0, 3.0, dark, alpha, true));
    parts.push(Part::vquad(cx, top - 10.0, top_hw + 4.0, 7.0, edge, alpha, true));
    parts.push(Part::vquad(cx, top - 18.0, top_hw + 1.0, 8.0, shade(wall, 0.92), alpha, true));
    for m in -2..=2 {
        let mx = cx + m as f32 * 12.0;
        parts.push(Part::vquad(mx, top - 30.0, 4.2, 12.0, edge, alpha, true));
        parts.push(Part::vquad(mx, top - 31.5, 4.8, 1.6, shade(wall, 1.22), alpha, false));
    }

    // Beacon brazier above the crown: a short post, an iron bowl and a warm
    // flame whose size and glow breathe on a slow deterministic cycle.
    let pulse = 0.65 + 0.35 * (anim_time * 2.2).sin();
    parts.push(Part::vquad(cx, top - 34.0, 1.3, 4.0, dark, alpha, false));
    parts.push(Part::vquad(cx, top - 37.0, 6.0, 3.0, [0.20, 0.16, 0.13], alpha, true));
    parts.push(Part::diamond(cx, top - 44.0, 8.5, 9.5, 0.0, [1.0, 0.65, 0.25], alpha * 0.16 * pulse, false));
    parts.push(Part::diamond(cx, top - 44.0, 4.2 + pulse * 1.2, 6.0 + pulse * 1.5, 0.0, [1.0, 0.72, 0.28], alpha, false));
    parts.push(Part::diamond(cx, top - 44.0, 2.4, 3.4, 0.0, [1.0, 0.95, 0.72], alpha * (0.75 + 0.25 * pulse), false));
    parts
}

#[cfg(test)]
mod house_tests {
    use super::*;

    /// Keep every building inside the agreed part budget and leave the
    /// symmetric variants roughly centred on their tile.
    #[test]
    fn variants_stay_compact_and_centred() {
        for kind in 0u8..=5u8 {
            let parts = build(kind, 0.0, 0.0, [0.72, 0.74, 0.80], 1.0, (0.0, 0.0), 0.7);
            assert!(parts.len() < 120, "kind {kind}: {} parts", parts.len());
            if kind == 3 {
                continue; // the inn's hanging sign is deliberately off-centre
            }
            let minx = parts.iter().map(|p| p.cx - p.hw).fold(f32::INFINITY, f32::min);
            let maxx = parts.iter().map(|p| p.cx + p.hw).fold(f32::NEG_INFINITY, f32::max);
            let c = (minx + maxx) / 2.0;
            assert!(c.abs() < 6.0, "kind {kind} off-centre by {c:.1}px");
        }
    }
}

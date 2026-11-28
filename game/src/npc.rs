use serde::{Deserialize, Serialize};

use crate::items::ItemKind;

/// How close two townsfolk may stand before they politely step apart.
const PERSONAL_SPACE: f32 = 0.8;
/// Distance a Greet/Trade NPC keeps from the player — close enough to talk,
/// far enough that their sprites don't sit on top of the player's.
const TALK_DISTANCE: f32 = 1.2;
/// Speed of the gentle separation nudge (world units / second). The actual
/// step is additionally capped so a long frame can never jump a wall.
const SEPARATION_SPEED: f32 = 2.2;
const MAX_SEPARATION_STEP: f32 = 0.2;

/// Non-hostile townsfolk that populate villages. They wander, chat when you
/// approach, and give the world a lived-in feel. Guards can hint at danger;
/// merchants can (later) trade. Enemies never target them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NpcKind {
    Villager,
    Guard,
    Merchant,
    Golem,
}

/// What a townsperson is doing right now. Drives movement, facing and the
/// little walk-bob used by the renderer, so behaviour reads in the world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NpcState {
    #[default]
    Idle,
    Wander,
    /// Turned toward the player, waiting for a conversation.
    Greet,
    /// Guard/golem circuit around their home point.
    Patrol,
    /// Guard/golem moving toward a nearby hostile.
    Alert,
    /// Civilian retreating from danger.
    Flee,
    /// Merchant standing at their stall.
    Trade,
    /// At home after dark; only guards and golems stay on watch.
    Sleep,
}

impl NpcState {
    pub fn label(self) -> &'static str {
        match self {
            NpcState::Idle => "idle",
            NpcState::Wander => "wander",
            NpcState::Greet => "greet",
            NpcState::Patrol => "patrol",
            NpcState::Alert => "alert",
            NpcState::Flee => "flee",
            NpcState::Trade => "trade",
            NpcState::Sleep => "sleep",
        }
    }
}

/// World facts an NPC needs for a single AI tick. The renderer fills this
/// from the live game; tests and headless sims can use `Default`.
#[derive(Debug, Clone, Copy)]
pub struct NpcContext {
    pub player: (f32, f32),
    /// Nearest hostile creature, if one is close enough to matter.
    pub danger: Option<(f32, f32)>,
    pub night: bool,
    /// Distance at which the NPC notices and greets the player.
    pub talk_range: f32,
}

impl Default for NpcContext {
    fn default() -> Self {
        Self {
            player: (f32::NAN, f32::NAN),
            danger: None,
            night: false,
            talk_range: 3.4,
        }
    }
}

impl NpcKind {
    pub fn label(self) -> &'static str {
        match self {
            NpcKind::Villager => "Villager",
            NpcKind::Guard => "Guard",
            NpcKind::Merchant => "Merchant",
            NpcKind::Golem => "Golem",
        }
    }

    /// Body tint for the humanoid sprite.
    pub fn color(self) -> [f32; 3] {
        match self {
            NpcKind::Villager => [0.80, 0.66, 0.48],
            NpcKind::Guard => [0.55, 0.58, 0.66],
            NpcKind::Merchant => [0.80, 0.62, 0.78],
            NpcKind::Golem => [0.60, 0.62, 0.66],
        }
    }

    fn is_watch(self) -> bool {
        matches!(self, NpcKind::Guard | NpcKind::Golem)
    }

    fn leash(self) -> f32 {
        match self {
            NpcKind::Guard => 11.0,
            NpcKind::Golem => 8.0,
            _ => 5.0,
        }
    }

    fn speed(self) -> f32 {
        match self {
            NpcKind::Guard => 2.2,
            NpcKind::Golem => 1.5,
            NpcKind::Merchant => 1.0,
            NpcKind::Villager => 1.35,
        }
    }

    /// A little flavor line shown when you talk to them.
    pub fn line(self, seed: u32) -> &'static str {
        let lines: &[&[&str]] = &[
            &[
                "The nights grow colder. Keep a fire lit.",
                "Mind the wolves in the woods.",
                "I heard the old ruins still hold a fragment.",
                "Trade? Not today, friend.",
            ],
            &[
                "Stay within the walls after dark.",
                "The Crown's shards are cursed — and priceless.",
                "I've slain things you wouldn't believe.",
                "Report trouble to the watch.",
            ],
            &[
                "Fine wares for a fair price, traveler.",
                "Gems fetch the best coin.",
                "An anvil and a dream — that's all it takes.",
                "Restock comes with the next caravan.",
            ],
        ];
        let pool = match self {
            NpcKind::Villager => lines[0],
            NpcKind::Guard => lines[1],
            NpcKind::Merchant => lines[2],
            NpcKind::Golem => &["I guard this place with stone and silence."],
        };
        pool[(seed as usize) % pool.len()]
    }
}

/// A single townsperson.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Npc {
    pub kind: NpcKind,
    pub x: f32,
    pub y: f32,
    pub name: String,
    pub facing: (f32, f32),
    pub walk: f32,
    /// Wander target; when reached, a new one is picked after a pause.
    target: (f32, f32),
    retarget: f32,
    /// Home anchor so they don't drift too far from the village.
    pub home: (f32, f32),
    /// An optional fetch quest this townsperson has given the player:
    /// (need item, need count, reward xp, reward item, reward count). When the
    /// player fulfills it (via talk), the reward is granted and this clears.
    pub quest: Option<(ItemKind, u32, u32, ItemKind, u32)>,
    /// Current AI state (defaults keep old save files loadable).
    #[serde(default)]
    pub state: NpcState,
    #[serde(default)]
    state_timer: f32,
    #[serde(default)]
    patrol_step: u8,
}

impl Npc {
    pub fn new(kind: NpcKind, x: f32, y: f32, name: String, home: (f32, f32)) -> Self {
        Self {
            kind,
            x,
            y,
            name,
            facing: (0.0, 1.0),
            walk: 0.0,
            target: (x, y),
            retarget: 0.0,
            home,
            quest: None,
            state: NpcState::Idle,
            state_timer: 0.0,
            patrol_step: 0,
        }
    }

    /// Gentle wander around `home` with no external context (tests / legacy).
    /// No neighbours are supplied, so no separation nudge is applied.
    pub fn update(&mut self, dt: f32, is_blocked: impl FnMut(f32, f32) -> bool) {
        self.update_with_context(dt, is_blocked, NpcContext::default(), &[]);
    }

    /// Full behaviour tick. `is_blocked` reports whether a tile is solid
    /// (water/wall) so NPCs stay on paths. `others` holds the positions of the
    /// *other* townsfolk this tick (never this NPC's own position); they are
    /// used for a small deterministic separation nudge so crowds don't pile up.
    /// The state machine is deterministic: night sends civilians home, guards
    /// patrol/chase, civilians flee danger, and everyone greets the player
    /// when close.
    pub fn update_with_context(
        &mut self,
        dt: f32,
        mut is_blocked: impl FnMut(f32, f32) -> bool,
        ctx: NpcContext,
        others: &[(f32, f32)],
    ) {
        self.retarget -= dt;
        self.state_timer -= dt;

        let home_d = (self.x - self.home.0).hypot(self.y - self.home.1);
        let danger_d = ctx
            .danger
            .map(|(dx, dy)| (dx - self.x).hypot(dy - self.y))
            .unwrap_or(f32::INFINITY);
        let player_d = if ctx.player.0.is_nan() {
            f32::INFINITY
        } else {
            (ctx.player.0 - self.x).hypot(ctx.player.1 - self.y)
        };

        // --- choose state ---------------------------------------------------
        let next = if ctx.night && !self.kind.is_watch() {
            NpcState::Sleep
        } else if self.kind.is_watch() && danger_d < 8.0 && home_d < self.kind.leash() {
            NpcState::Alert
        } else if danger_d < 4.5 && !self.kind.is_watch() {
            NpcState::Flee
        } else if player_d < ctx.talk_range {
            if self.kind == NpcKind::Merchant {
                NpcState::Trade
            } else {
                NpcState::Greet
            }
        } else if self.kind.is_watch() {
            NpcState::Patrol
        } else if self.retarget <= 0.0 {
            NpcState::Wander
        } else {
            self.state
        };
        if next != self.state {
            self.state = next;
            self.state_timer = 0.6;
        }
        // While chatting, the NPC keeps looking at the player and only moves
        // to preserve personal space (theirs and the player's).
        let interacting = matches!(self.state, NpcState::Greet | NpcState::Trade);

        // --- choose destination / facing ------------------------------------
        match self.state {
            NpcState::Sleep => {
                self.target = self.home;
                if home_d < 0.4 {
                    self.walk *= 0.85;
                }
            }
            NpcState::Alert => {
                let (dx, dy) = ctx.danger.unwrap();
                self.target = (dx, dy);
            }
            NpcState::Flee => {
                let (dx, dy) = ctx.danger.unwrap();
                let ax = self.x - dx;
                let ay = self.y - dy;
                let l = ax.hypot(ay).max(1e-3);
                self.target = (self.x + ax / l * 4.0, self.y + ay / l * 4.0);
                if home_d > self.kind.leash() {
                    self.target = self.home;
                }
            }
            NpcState::Greet | NpcState::Trade => {
                self.facing = (ctx.player.0 - self.x, ctx.player.1 - self.y);
                let l = self.facing.0.hypot(self.facing.1).max(1e-3);
                self.facing = (self.facing.0 / l, self.facing.1 / l);
                self.walk = (self.walk + dt * 1.5) % 1000.0;
                // Stand at a comfortable distance instead of walking into the
                // player. If already far enough away, hold this tile.
                self.target = if player_d < TALK_DISTANCE {
                    let (nx, ny) = if player_d > 1e-3 {
                        (
                            (self.x - ctx.player.0) / player_d,
                            (self.y - ctx.player.1) / player_d,
                        )
                    } else {
                        // Player standing exactly on this tile: pick a stable
                        // direction rather than getting stuck inside them.
                        let a = Self::name_angle(&self.name);
                        (a.cos(), a.sin())
                    };
                    (
                        ctx.player.0 + nx * TALK_DISTANCE,
                        ctx.player.1 + ny * TALK_DISTANCE,
                    )
                } else {
                    (self.x, self.y)
                };
            }
            NpcState::Patrol => {
                if self.retarget <= 0.0 || (self.target.0 - self.x).hypot(self.target.1 - self.y) < 0.4 {
                    let a = self.patrol_step as f32 * std::f32::consts::FRAC_PI_2
                        + (self.home.0 * 0.7 + self.home.1 * 1.3);
                    let r = 3.0;
                    let tx = (self.home.0 + a.cos() * r).round();
                    let ty = (self.home.1 + a.sin() * r).round();
                    self.patrol_step = self.patrol_step.wrapping_add(1);
                    if !is_blocked(tx, ty) {
                        self.target = (tx, ty);
                    }
                    self.retarget = 4.0;
                }
            }
            NpcState::Wander | NpcState::Idle => {
                if self.retarget <= 0.0
                    || (self.target.0 - self.x).hypot(self.target.1 - self.y) < 0.15
                {
                    let ang = (self.x * 12.9 + self.y * 78.2).fract()
                        * std::f32::consts::TAU
                        + self.retarget;
                    let r = 1.5 + (self.x * 3.1).fract().abs() * 3.0;
                    let tx = (self.home.0 + ang.cos() * r).round();
                    let ty = (self.home.1 + ang.sin() * r).round();
                    if !is_blocked(tx, ty) {
                        self.target = (tx, ty);
                    }
                    self.retarget = 1.5 + self.y.fract().abs() * 2.0;
                }
            }
        }
        if home_d > self.kind.leash() && self.state != NpcState::Flee {
            self.target = self.home;
        }

        // --- move, with a simple slide along blocked tiles ------------------
        let dx = self.target.0 - self.x;
        let dy = self.target.1 - self.y;
        let d = dx.hypot(dy);
        if d > 0.05 {
            let nx = dx / d;
            let ny = dy / d;
            if !interacting {
                self.facing = (nx, ny);
            }
            let speed = self.kind.speed() * if self.state == NpcState::Alert { 1.15 } else { 1.0 };
            let step = speed * dt;
            let tx = self.x + nx * step;
            let ty = self.y + ny * step;
            if !is_blocked(tx, ty) {
                self.x = tx;
                self.y = ty;
            } else if !is_blocked(self.x + nx * step, self.y) {
                self.x += nx * step;
            } else if !is_blocked(self.x, self.y + ny * step) {
                self.y += ny * step;
            } else {
                self.retarget = 0.0; // pick a different target next tick
            }
            self.walk = (self.walk + dt * 5.0) % 1000.0;
        } else {
            self.walk *= 0.9;
        }

        // --- polite crowd separation ----------------------------------------
        self.separate(dt, others, &mut is_blocked);
    }

    /// Nudge this NPC away from neighbours closer than `PERSONAL_SPACE`.
    ///
    /// The direction is the normalised sum of the per-neighbour push vectors,
    /// so a symmetric pair steps apart evenly and a crowded cluster spreads
    /// out deterministically. The step is capped, never crosses a blocked tile
    /// (the same sliding logic as the main move) and never exceeds the home
    /// leash. Passing an empty slice (the legacy `update` API) is a no-op.
    fn separate(
        &mut self,
        dt: f32,
        others: &[(f32, f32)],
        is_blocked: &mut impl FnMut(f32, f32) -> bool,
    ) {
        let mut push_x = 0.0f32;
        let mut push_y = 0.0f32;
        for &(ox, oy) in others {
            let dx = self.x - ox;
            let dy = self.y - oy;
            let d2 = dx * dx + dy * dy;
            if d2 >= PERSONAL_SPACE * PERSONAL_SPACE {
                continue;
            }
            if d2 > 1e-8 {
                let d = d2.sqrt();
                // Weight closer neighbours more heavily, but keep the sum
                // finite even when two NPCs are almost exactly co-located.
                let weight = (PERSONAL_SPACE - d) / PERSONAL_SPACE;
                push_x += dx / d * weight;
                push_y += dy / d * weight;
            } else {
                // Exact overlap has no direction. Break the tie from the
                // NPC's name so two different townsfolk step along different
                // (deterministic) axes instead of standing still forever.
                let a = Self::name_angle(&self.name);
                push_x += a.cos();
                push_y += a.sin();
            }
        }
        let len = push_x.hypot(push_y);
        if len <= 1e-5 {
            return;
        }
        let nx = push_x / len;
        let ny = push_y / len;
        let step = (SEPARATION_SPEED * dt).min(MAX_SEPARATION_STEP);
        let mut tx = self.x + nx * step;
        let mut ty = self.y + ny * step;

        // Stay inside the home leash: if the nudge would cross it, scale the
        // candidate back onto the leash circle rather than teleporting home.
        let hdx = tx - self.home.0;
        let hdy = ty - self.home.1;
        let hd = hdx.hypot(hdy);
        let leash = self.kind.leash();
        if hd > leash {
            let k = leash / hd;
            tx = self.home.0 + hdx * k;
            ty = self.home.1 + hdy * k;
        }

        if !is_blocked(tx, ty) {
            self.x = tx;
            self.y = ty;
        } else if !is_blocked(tx, self.y) {
            self.x = tx;
        } else if !is_blocked(self.x, ty) {
            self.y = ty;
        }
        // If all three candidates are blocked the NPC simply holds position.
    }

    /// Stable pseudo-angle used only to resolve exactly co-located NPCs.
    fn name_angle(name: &str) -> f32 {
        let mut h = 2166136261u32;
        for b in name.bytes() {
            h = h.wrapping_mul(16777619) ^ b as u32;
        }
        (h as f32 / u32::MAX as f32) * std::f32::consts::TAU
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn npc(kind: NpcKind) -> Npc {
        Npc::new(kind, 0.0, 0.0, "Test".into(), (0.0, 0.0))
    }

    #[test]
    fn greets_player_and_stops() {
        let mut n = npc(NpcKind::Villager);
        // 2.4u is inside talk range (3.4) but outside personal space (1.2).
        let ctx = NpcContext { player: (2.4, 0.0), ..Default::default() };
        n.update_with_context(0.1, |_, _| false, ctx, &[]);
        assert_eq!(n.state, NpcState::Greet);
        assert_eq!(n.facing.0, 1.0);
        assert_eq!(n.x, 0.0);
    }

    #[test]
    fn greet_backs_off_to_comfortable_distance() {
        let mut n = npc(NpcKind::Villager);
        let player = (0.5, 0.0);
        let ctx = NpcContext { player, ..Default::default() };
        for _ in 0..10 {
            n.update_with_context(0.05, |_, _| false, ctx, &[]);
        }
        assert_eq!(n.state, NpcState::Greet);
        let d = (n.x - player.0).hypot(n.y - player.1);
        assert!(d >= 1.1, "greeting NPC crowded the player: d={}", d);
        assert!(d <= 1.3, "greeting NPC walked too far away: d={}", d);
    }

    #[test]
    fn greet_recovers_from_exact_player_overlap() {
        let mut n = Npc::new(NpcKind::Villager, 2.0, 2.0, "zz".into(), (2.0, 2.0));
        let ctx = NpcContext { player: (2.0, 2.0), ..Default::default() };
        for _ in 0..30 {
            n.update_with_context(0.05, |_, _| false, ctx, &[]);
        }
        let d = (n.x - 2.0).hypot(n.y - 2.0);
        assert!(d >= 1.1, "NPC never stepped out of the player: d={}", d);
    }

    #[test]
    fn civilians_flee_danger() {
        let mut n = npc(NpcKind::Villager);
        let ctx = NpcContext { danger: Some((2.0, 0.0)), ..Default::default() };
        for _ in 0..10 { n.update_with_context(0.1, |_, _| false, ctx, &[]); }
        assert_eq!(n.state, NpcState::Flee);
        assert!(n.x < 0.0, "should move away from danger, x={}", n.x);
    }

    #[test]
    fn guards_chase_danger_but_stay_leashed() {
        let mut n = npc(NpcKind::Guard);
        let ctx = NpcContext { danger: Some((4.0, 0.0)), ..Default::default() };
        for _ in 0..10 { n.update_with_context(0.1, |_, _| false, ctx, &[]); }
        assert_eq!(n.state, NpcState::Alert);
        assert!(n.x > 0.0);
        let far = NpcContext { danger: Some((40.0, 0.0)), ..Default::default() };
        n.update_with_context(0.1, |_, _| false, far, &[]);
        assert_ne!(n.state, NpcState::Alert);
    }

    #[test]
    fn guards_still_patrol_with_neighbours() {
        let mut g = Npc::new(NpcKind::Guard, 0.0, 0.0, "G".into(), (0.0, 0.0));
        // Neighbour behind the guard, so separation doesn't block its route.
        let others = [(-0.4, 0.0)];
        let ctx = NpcContext::default();
        let start = (g.x, g.y);
        for _ in 0..20 {
            g.update_with_context(0.05, |_, _| false, ctx, &others);
        }
        assert_eq!(g.state, NpcState::Patrol);
        assert!(
            (g.x - start.0).hypot(g.y - start.1) > 0.1,
            "guard should keep patrolling while separating"
        );
    }

    #[test]
    fn civilians_sleep_at_night_but_guards_watch() {
        let mut v = npc(NpcKind::Villager);
        let mut g = npc(NpcKind::Guard);
        let ctx = NpcContext { night: true, ..Default::default() };
        v.update_with_context(0.1, |_, _| false, ctx, &[]);
        g.update_with_context(0.1, |_, _| false, ctx, &[]);
        assert_eq!(v.state, NpcState::Sleep);
        assert_eq!(g.state, NpcState::Patrol);
    }

    #[test]
    fn blocked_tile_does_not_teleport() {
        let mut n = npc(NpcKind::Villager);
        n.target = (3.0, 0.0);
        n.retarget = 5.0;
        n.update_with_context(0.5, |x, _| x > 0.5, NpcContext::default(), &[]);
        assert!(n.x <= 0.5, "blocked NPC moved to {}", n.x);
    }

    /// Two NPCs greeting the player at their own tile: the greeting state has
    /// no wander movement, so any motion must come from separation alone.
    fn greet_in_place(n: &mut Npc, dt: f32, others: &[(f32, f32)]) {
        let ctx = NpcContext { player: (n.x, n.y), ..Default::default() };
        n.update_with_context(dt, |_, _| false, ctx, others);
    }

    #[test]
    fn separation_pushes_neighbours_apart() {
        let mut a = Npc::new(NpcKind::Villager, 0.0, 0.0, "a".into(), (0.0, 0.0));
        let mut b = Npc::new(NpcKind::Villager, 0.35, 0.0, "b".into(), (0.35, 0.0));
        for _ in 0..20 {
            let ap = (a.x, a.y);
            let bp = (b.x, b.y);
            // Both snapshots are taken before either NPC moves this tick.
            greet_in_place(&mut a, 0.05, &[bp]);
            greet_in_place(&mut b, 0.05, &[ap]);
        }
        let gap = (b.x - a.x).hypot(b.y - a.y);
        assert!(gap > 0.8, "neighbours still clumped: gap={}", gap);
    }

    #[test]
    fn exact_overlap_separates_deterministically() {
        // "zz" and "second" have far-apart name angles, so the tie-break
        // pushes them along clearly different axes.
        let mut a = Npc::new(NpcKind::Villager, 1.0, 1.0, "zz".into(), (1.0, 1.0));
        let mut b = Npc::new(NpcKind::Villager, 1.0, 1.0, "second".into(), (1.0, 1.0));
        for _ in 0..20 {
            let ap = (a.x, a.y);
            let bp = (b.x, b.y);
            greet_in_place(&mut a, 0.05, &[bp]);
            greet_in_place(&mut b, 0.05, &[ap]);
        }
        let gap = (b.x - a.x).hypot(b.y - a.y);
        assert!(gap > 0.5, "co-located NPCs failed to separate: gap={}", gap);
    }

    #[test]
    fn separation_does_not_cross_blocked_tiles() {
        let mut n = Npc::new(NpcKind::Villager, 0.0, 0.0, "n".into(), (0.0, 0.0));
        // Neighbour to the left pushes toward the wall at x > 0.05.
        let others = [(-0.3, 0.0)];
        let ctx = NpcContext { player: (0.0, 0.0), ..Default::default() };
        n.update_with_context(0.05, |x, _| x > 0.05, ctx, &others);
        assert!(n.x <= 0.05, "separation pushed through a wall: x={}", n.x);
    }

    #[test]
    fn separation_respects_home_leash() {
        let mut n = Npc::new(NpcKind::Villager, 4.9, 0.0, "n".into(), (0.0, 0.0));
        // Neighbour just inside pushes outward past the 5u leash.
        greet_in_place(&mut n, 0.05, &[(4.5, 0.0)]);
        let home_d = n.x.hypot(n.y);
        assert!(home_d <= 5.0 + 1e-4, "separation broke the home leash: {}", home_d);
    }

    #[test]
    fn legacy_update_has_no_separation() {
        let mut n = npc(NpcKind::Villager);
        n.update(0.1, |_, _| false);
        // No neighbours were passed, so the old API still behaves as before.
        assert!(!n.x.is_nan() && !n.y.is_nan());
    }
}

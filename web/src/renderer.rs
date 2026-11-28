use game::anim::{
    AnimState, clip_for as anim_clip_for, npc_family_names, resolve_baked_frame,
};
use game::building::{BUILDABLE, CHEST_RANGE, Structure, StructureKind, try_build};
use game::iso::iso_to_world;
use game::combat::{
    ARROW_DAMAGE, Arrow, TURRET_SHOT_DAMAGE,
    arrow_hits, swing_hits, turret_target,
};
use game::fishing::Fishing;
use game::food::FoodSupply;
use game::reputation::Reputation;
use game::daynight::{DAY_LENGTH, START_TIME, NIGHTFALL, clock, daylight as daylight_at, shattered_night, temperature};
use game::enemy::{AGGRO_RANGE, AiState, Enemy, EnemyRegistry, EnemyKind, Telegraph, WINDUP, spawner_on, telegraph_progress};
use game::items::{Inventory, ItemKind};
use game::npc::{Npc, NpcKind, NpcState};
use game::player::{self, Player};
use game::poi::{poi_structures, ruins_at, ruins_walls, town_name, town_site, village_sites, village_name};
use game::weapons::{MAX_ENCHANT, WeaponKind, enchant_cost, enchant_percent};
use game::quest::{QuestLog, scaled_reward};
use game::weather::WeatherFireState;
use game::elements::humanoid;
use game::render::{self, tile_height_at, Camera, Sprite, SpriteStyle, VERTEX_STRIDE_BYTES};
use game::iso::{HALF_H, HALF_W};
use game::resources::{NodeRegistry, ResourceKind, resource_on, HARVEST_RANGE};
use game::sim::PlayerInput;
use game::sim::{ClientMsg, RoomSpot};
use game::world::{ChunkCache, TileKind, WorldGen, tile_at, CHUNK_SIZE};
use crate::network::NetClient;
use crate::model::{self, Model};
use crate::model::skin::SkinnedAsset;
use crate::pipeline3d::{self, Instance, Scene3D, SceneParams};
use crate::terrain3d;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};
use wasm_bindgen::Clamped;
use wasm_bindgen::JsCast;

/// Convert an HSV color (h in degrees, s/v in 0..1) to an RGB triplet.
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [r + m, g + m, b + m]
}

/// Crafting recipes unlocked at an Anvil. Each is (label, cost pairs). The
/// effect is applied by index in `craft`.
const CRAFT_RECIPES: &[(&str, &[(ItemKind, u32)])] = &[
    ("Honed Tools", &[(ItemKind::Wood, 5), (ItemKind::Stone, 3), (ItemKind::Gem, 1)]),
    ("Iron Plate", &[(ItemKind::Stone, 4), (ItemKind::Gem, 2)]),
    ("Healing Salve x3", &[(ItemKind::Herb, 3), (ItemKind::Food, 2)]),
    ("Cook Meal (Food x2)", &[(ItemKind::Herb, 2)]),
    ("Fortified Walls x3", &[(ItemKind::Stone, 6), (ItemKind::Wood, 4)]),
    ("Lantern Post", &[(ItemKind::Wood, 3), (ItemKind::Gem, 1)]),
    ("Battle Banner", &[(ItemKind::Wood, 4), (ItemKind::Herb, 2), (ItemKind::Gem, 1)]),
    ("Stone Axe", &[(ItemKind::Wood, 4), (ItemKind::Stone, 3)]),
    ("Stone Pickaxe", &[(ItemKind::Wood, 4), (ItemKind::Stone, 3)]),
    ("Iron Axe", &[(ItemKind::Wood, 2), (ItemKind::Stone, 2), (ItemKind::Iron, 4)]),
    ("Iron Pickaxe", &[(ItemKind::Wood, 2), (ItemKind::Stone, 2), (ItemKind::Iron, 4)]),
    ("Challenge Horn", &[(ItemKind::Iron, 2), (ItemKind::Food, 4), (ItemKind::Gem, 1)]),
];

/// Console-only log for the GPU pipeline (does not touch the #log HUD element).
fn glog(msg: &str) {
    web_sys::console::log_1(&wasm_bindgen::JsValue::from_str(msg));
}

/// Fire a named SFX in the page's WebAudio engine (playSfx is a global defined
/// in index.html). No-op when audio is unavailable. Used to surface gameplay
/// outcomes (chops, pickups, footsteps, enemy deaths) that happen in Rust.
fn play_sfx(name: &str) {
    if let Some(win) = web_sys::window() {
        if let Ok(f) = js_sys::Reflect::get(&win, &wasm_bindgen::JsValue::from_str("playSfx"))
            .and_then(|v| v.dyn_into::<js_sys::Function>())
        {
            let _ = f.call1(
                &wasm_bindgen::JsValue::NULL,
                &wasm_bindgen::JsValue::from_str(name),
            );
        }
    }
}

/// Show a transient on-screen toast (the `toast` global in index.html). Used for
/// pickup / equip feedback. No-op if the page didn't define one.
fn toast(msg: &str) {
    if let Some(win) = web_sys::window() {
        if let Ok(f) = js_sys::Reflect::get(&win, &wasm_bindgen::JsValue::from_str("toast"))
            .and_then(|v| v.dyn_into::<js_sys::Function>())
        {
            let _ = f.call1(&wasm_bindgen::JsValue::NULL, &wasm_bindgen::JsValue::from_str(msg));
        }
    }
}

/// Campfire point light slots (each = position/intensity vec4 + color vec4).
const MAX_LIGHTS: usize = 8;
const LIGHT_FLOATS: usize = MAX_LIGHTS * 8;
/// Seconds the "the city is being built" loading overlay shows after using the
/// village portal, before the player arrives in town.
const TOWN_LOAD_TIME: f32 = 2.6;
/// Seconds the in-world town build-in animation takes on first arrival.
const TOWN_BUILD_TIME: f32 = 2.8;

/// Deterministic 0..1 stagger for the town build-in: each tile reveals at a
/// different moment so the city appears to rise into place.
fn portal_reveal_at(tx: i32, ty: i32) -> f32 {
    let h = ((tx as u32).wrapping_mul(73856093) ^ (ty as u32).wrapping_mul(19349663)) % 100;
    (h as f32) / 100.0
}

fn kind_name(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Tree => "Tree",
        ResourceKind::Bush => "Bush",
        ResourceKind::Rock => "Rock",
        ResourceKind::Mushroom => "Mushroom",
        ResourceKind::Crystal => "Crystal",
        ResourceKind::Flower => "Flower",
        ResourceKind::GrassTuft => "Grass",
        ResourceKind::Fern => "Fern",
        ResourceKind::Ore => "Ore",
        ResourceKind::Treasure => "Treasure",
    }
}

fn struct_name(kind: StructureKind) -> &'static str {
    match kind {
        StructureKind::Campfire => "F",
        StructureKind::Dungeon => "D",
        StructureKind::Wall => "W",
        StructureKind::Chest => "C",
        StructureKind::Altar => "A",
        StructureKind::Fence => "f",
        StructureKind::Torch => "T",
        StructureKind::Anvil => "a",
        StructureKind::Bed => "B",
        StructureKind::Well => "O",
        StructureKind::Sign => "s",
        StructureKind::Barrel => "b",
        StructureKind::Totem => "t",
        StructureKind::RockPile => "r",
        StructureKind::Statue => "S",
        StructureKind::Lantern => "L",
        StructureKind::Brazier => "Z",
        StructureKind::Crate => "c",
        StructureKind::Pillar => "P",
        StructureKind::BonePile => "x",
        StructureKind::Cactus => "k",
        StructureKind::Vines => "v",
        StructureKind::Lilypad => "l",
        StructureKind::Reed => "d",
        StructureKind::Rubble => "u",
        StructureKind::RuinTower => "U",
        StructureKind::Spike => "+",
        StructureKind::FarmPlot => "*",
        StructureKind::Turret => "Y",
        StructureKind::HealingTotem => "H",
        StructureKind::Trap => "Tr",
        StructureKind::House => "Hh",
        StructureKind::Cabin => "Cb",
        StructureKind::Hut => "Hu",
        StructureKind::Inn => "Inn",
        StructureKind::Barn => "Barn",
        StructureKind::Watchtower => "Twr",
        StructureKind::Car => "Car",
        StructureKind::Train => "Train",
        StructureKind::Rail => "Rail",
        StructureKind::Portal => "Portal",
        StructureKind::Banner => "Bn",
        StructureKind::EnchantingTable => "Eq",
    }
}

fn enemy_name(kind: EnemyKind) -> &'static str {
    match kind {
        EnemyKind::Slime => "Slime",
        EnemyKind::Boss => "Warden",
        EnemyKind::Skeleton => "Skeleton",
        EnemyKind::Goblin => "Goblin",
        EnemyKind::Bat => "Bat",
        EnemyKind::Spider => "Spider",
        EnemyKind::Imp => "Imp",
        EnemyKind::Ogre => "Ogre",
        EnemyKind::Wraith => "Wraith",
        EnemyKind::Stoneslinger => "Stoneslinger",
        EnemyKind::Colossus => "Colossus",
        EnemyKind::ScorpionQueen => "Scorpion Queen",
        EnemyKind::FrostGolem => "Frost Golem",
        EnemyKind::ToadKing => "Toad King",
        EnemyKind::OceanLeviathan => "Ocean Leviathan",
        EnemyKind::Brute => "Brute",
        EnemyKind::Stormcaller => "Stormcaller",
        EnemyKind::Wolf => "Wolf",
        EnemyKind::Archer => "Archer",
        EnemyKind::Raider => "Raider",
    }
}

/// Color grade applied to the whole scene by time of day: a cool blue at night
/// warming to neutral at noon, with a golden bump at dawn/dusk (where daylight
/// sits in the mid-range). Returned as an RGB multiplier.
fn sky_tint(t: f32) -> [f32; 3] {
    let d = daylight_at(t).clamp(0.25, 1.0);
    let day = (d - 0.25) / 0.75; // 0 = night .. 1 = noon
    let cool = [0.82, 0.88, 1.06];
    let neutral = [1.0, 1.0, 1.0];
    let warm = [1.10, 0.95, 0.78];
    let mut base = [0.0f32; 3];
    for i in 0..3 {
        base[i] = cool[i] + (neutral[i] - cool[i]) * day;
    }
    let w = (4.0 * day * (1.0 - day)).clamp(0.0, 1.0); // peaks at dawn/dusk
    let mut tint = [0.0f32; 3];
    for i in 0..3 {
        tint[i] = base[i] + (warm[i] - base[i]) * w * 0.6;
    }
    tint
}

const SHADER: &str = r#"
struct Uniforms {
    viewport: vec2<f32>,
    daylight: f32,
    _pad: f32,
    tint: vec3<f32>,
    _pad2: f32,
    lights: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec2<f32>, @location(1) color: vec4<f32>) -> VsOut {
    var out: VsOut;
    let ndc = vec2<f32>(
        pos.x * 2.0 / u.viewport.x - 1.0,
        1.0 - pos.y * 2.0 / u.viewport.y,
    );
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var col = in.color;
    // global day/night: blend toward a dim blue night palette. The night floor
    // is kept clearly above the background clear color so the world stays
    // visible (and assets readable) even at deep night.
    let night = vec4<f32>(0.22, 0.25, 0.38, 1.0);
    let d = clamp(u.daylight, 0.25, 1.0);
    col = mix(night, col, d);
    // color grade: a cool tint at night warming to neutral at noon, with a
    // golden bump at dawn/dusk (where daylight is mid-range). Applied to the
    // base scene; point lights are added on top, untinted.
    col = vec4<f32>(col.rgb * u.tint, col.a);
    // campfire point lights: warm additive glow with soft falloff
    let sp = (in.pos.xy * 0.5 + 0.5) * u.viewport;
    for (var i = 0u; i < 8u; i++) {
        let lp = u.lights[i * 2u];
        if (lp.w <= 0.0) { continue; }
        let d = distance(sp, lp.xy);
        let fall = lp.z * exp(-d * d / (lp.w * lp.w));
        col += vec4<f32>(u.lights[i * 2u + 1u].rgb * fall, 0.0);
    }
    // Screen-space vignette + horizon fog, done on the GPU so the readback
    // fallback path (which previously ran a 500k-pixel CPU loop per frame)
    // stays cheap. u.tint already holds the sky tint for the time of day.
    let p = in.pos.xy;
    let cx = u.viewport.x * 0.5;
    let cy = u.viewport.y * 0.5;
    let nx = (p.x - cx) / cx;
    let ny = (p.y - cy) / cy;
    let dd = sqrt(nx * nx + ny * ny);
    var v = 1.0;
    if (dd > 0.6) {
        let t = clamp((dd - 0.6) / 0.55, 0.0, 1.0);
        let s = t * t * (3.0 - 2.0 * t);
        v = 1.0 - s * 0.45;
    }
    let y_norm = p.y / u.viewport.y;
    let fog_t = clamp((0.55 - y_norm) / 0.55, 0.0, 1.0) * 0.26;
    let fog = clamp(u.tint * 0.8 + 0.2, vec3<f32>(0.0), vec3<f32>(1.0));
    col = vec4<f32>(col.rgb * v, col.a);
    col = vec4<f32>(mix(col.rgb, fog, fog_t), col.a);
    return vec4<f32>(col.rgb, col.a);
}
"#;

const VERTEX_STRIDE: u64 = VERTEX_STRIDE_BYTES as u64;

static READBACK: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static READBACK_INFLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
// Bumped whenever the readback buffer is (re)allocated (resize). A pending map
// callback captures the generation it was started with; on completion it only
// clears INFLIGHT if the generation still matches, so a stale callback from a
// discarded buffer can't clear the flag for the new buffer (which would let us
// copy into a still-mapped buffer -> "used in submit while pending map").
static READBACK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

// Internal render/readback resolution cap. (0, 0) means "native" (no cap).
// Changed at runtime from the settings menu via set_render_cap(); read by
// resize(). Smaller = faster readback/blit in software (SwiftShader).
static RENDER_CAP: std::sync::Mutex<(u32, u32)> = std::sync::Mutex::new((640, 400));

pub fn set_render_cap(w: u32, h: u32) {
    *RENDER_CAP.lock().unwrap() = (w, h);
}

/// When true (default) the renderer auto-steps the internal resolution down on
/// slow backends (fps-driven). When false, the resolution stays pinned to the
/// user's chosen cap. Exposed so the settings menu can toggle it.
static ADAPTIVE_RES: std::sync::Mutex<bool> = std::sync::Mutex::new(true);

pub fn set_adaptive_res(v: bool) {
    *ADAPTIVE_RES.lock().unwrap() = v;
}

pub fn get_render_cap() -> (u32, u32) {
    *RENDER_CAP.lock().unwrap()
}

/// Internal render/readback resolution ladder (descending). Index 0 is the
/// highest quality; higher indices trade sharpness for fps. The adaptive
/// controller (see `update`) steps down when the measured fps is low so the
/// game stays smooth even on backends with a slow GPU->CPU readback path.
const RES_LEVELS: [(u32, u32); 6] = [
    (960, 540),
    (800, 450),
    (640, 400),
    (560, 315),
    (480, 270),
    (384, 216),
];

/// Copy an Rgba8Unorm (row-padded) readback into a visible 2D `<canvas id="blit">`.
/// Used as the display path when the WebGPU canvas can't be composited to the
/// screen (e.g. SwiftShader-Vulkan in headed Chrome: the surface renders fine
/// but the headed compositor never shows it). A 2D canvas always composites.
struct BlitCache {
    ctx: CanvasRenderingContext2d,
    buf: Vec<u8>,
    w: u32,
    h: u32,
}

thread_local! {
    static BLIT_CACHE: std::cell::RefCell<Option<BlitCache>> = const { std::cell::RefCell::new(None) };
}

fn blit_to_2d_canvas(
    data: &[u8],
    width: u32,
    height: u32,
    bytes_per_row: u32,
    tod: f32,
    aclock: f32,
    weather: u8,
    hp01: f32,
    hurt01: f32,
) {
    let window = match web_sys::window() {
        Some(w) => w,
        None => return,
    };
    let doc = match window.document() {
        Some(d) => d,
        None => return,
    };
    BLIT_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        let stale = match cache.as_ref() {
            Some(x) => x.w != width || x.h != height,
            None => true,
        };
        if stale {
            let canvas = match doc
                .get_element_by_id("blit")
                .and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok())
            {
                Some(c) => c,
                None => {
                    glog("[gfx] blit: #blit canvas not found");
                    *cache = None;
                    return;
                }
            };
            canvas.set_width(width);
            canvas.set_height(height);
            let ctx = match canvas
                .get_context("2d")
                .ok()
                .flatten()
                .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
            {
                Some(c) => c,
                None => {
                    glog("[gfx] blit: 2d context unavailable");
                    *cache = None;
                    return;
                }
            };
            *cache = Some(BlitCache {
                ctx,
                buf: Vec::with_capacity(width as usize * height as usize * 4),
                w: width,
                h: height,
            });
        }
        let cache = match cache.as_mut() {
            Some(x) => x,
            None => return,
        };
        let w = width as usize;
        let h = height as usize;
        let bpr = bytes_per_row as usize;
        cache.buf.clear();
        for y in 0..h {
            let src = y * bpr;
            let take = (w * 4).min(data.len().saturating_sub(src));
            cache.buf.extend_from_slice(&data[src..src + take]);
            if take < w * 4 {
                let pad = w * 4 - take;
                cache.buf.resize(cache.buf.len() + pad, 0);
            }
        }
        // Force opaque alpha so the page background can't show through as holes.
        // (Vignette + horizon fog now run in the fragment shader on the GPU; the
        // readback path used to recompute them here in a 500k-pixel CPU loop
        // every frame, which was the fps bottleneck on slower machines.)
        for a in cache.buf.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
        let clamped = Clamped(cache.buf.as_slice());
        match ImageData::new_with_u8_clamped_array_and_sh(clamped, width, height) {
            Ok(img) => {
                let _ = cache.ctx.put_image_data(&img, 0.0, 0.0);
            }
            Err(e) => {
                glog(&format!("[gfx] blit: ImageData error {e:?}"));
            }
        }
        draw_atmosphere(&cache.ctx, width, height, tod, aclock, weather, hp01, hurt01);
    });
}

/// Atmosphere / weather / night-vignette overlay, drawn in 2D over the base
/// frame. Shared by both the readback path and the fast GPU->GPU blit path.
fn draw_atmosphere(
    ctx: &CanvasRenderingContext2d,
    width: u32,
    height: u32,
    tod: f32,
    aclock: f32,
    weather: u8,
    hp01: f32,
    hurt01: f32,
) {
    let w = width as f64;
    let h = height as f64;
    // drifting motes: warm fireflies at night, pale pollen by day
    let day = daylight_at(tod).clamp(0.25_f32, 1.0_f32) as f64;
    let night = 1.0 - day;
    for i in 0..22u32 {
        let fi = i as f64;
        let r1 = (fi * 12.9898).sin().fract().abs();
        let r2 = (fi * 78.233).sin().fract().abs();
        let r3 = (fi * 37.719).sin().fract().abs();
        let speed = 4.0 + r3 * 10.0;
        let x = (((r1 * w + aclock as f64 * speed * (0.3 + r2)) % w) + w) % w;
        let y = (((r2 * h + aclock as f64 * speed * 0.45) % h) + h) % h;
        let blink = 0.5 + 0.5 * (aclock as f64 * 2.0 + fi).sin();
        let (_, color) = if night > 0.35 {
            let a = (0.25 + 0.55 * blink) * night;
            (a, format!("rgba(255,228,120,{a:.3})"))
        } else {
            let a = 0.10 * day * (0.5 + 0.5 * blink);
            (a, format!("rgba(245,245,210,{a:.3})"))
        };
        let radius = 1.0 + r3 * 1.5;
        ctx.set_fill_style_str(&color);
        let _ = ctx.begin_path();
        let _ = ctx.arc(x, y, radius, 0.0, std::f64::consts::TAU);
        let _ = ctx.fill();
    }
    // weather: snow (2), rain (1), storm (3), or heat wave (4)
    if weather != 0 {
        let snow = weather == 2;
        let storm = weather == 3;
        let heat = weather == 4;
        if storm {
            // Storm: heavy, near-vertical rain driven on the wind + a dark veil.
            ctx.set_stroke_style_str("rgba(150,175,205,0.5)");
            ctx.set_line_width(1.5);
            let cols = 150u32;
            let fall = (aclock as f64 * 520.0) % h;
            for i in 0..cols {
                let fi = i as f64;
                let x = (((fi * 53.7 + aclock as f64 * 200.0) % w) + w) % w;
                let y = (((fi * 29.3 + fall) % h) + h) % h;
                ctx.begin_path();
                ctx.move_to(x, y);
                ctx.line_to(x - 7.0, y + 22.0);
                ctx.stroke();
            }
            ctx.set_fill_style_str("rgba(70,85,110,0.22)");
            ctx.fill_rect(0.0, 0.0, w, h);
        } else if heat {
            // Heat wave: a warm, shimmering veil that tints the world amber.
            ctx.set_fill_style_str("rgba(255,170,70,0.12)");
            ctx.fill_rect(0.0, 0.0, w, h);
            ctx.set_fill_style_str("rgba(255,210,120,0.06)");
            for i in 0..40u32 {
                let fi = i as f64;
                let x = (((fi * 91.3 + aclock as f64 * 18.0) % w) + w) % w;
                let y = (((fi * 47.1 - aclock as f64 * 12.0) % h) + h) % h;
                ctx.begin_path();
                let _ = ctx.arc(x, y, 2.0 + (fi * 3.0).fract() * 2.0, 0.0, std::f64::consts::TAU);
                ctx.fill();
            }
        } else if snow {
            ctx.set_fill_style_str("rgba(255,255,255,0.85)");
            let cols = 110u32;
            let fall = (aclock as f64 * 90.0) % h;
            for i in 0..cols {
                let fi = i as f64;
                let x = (((fi * 37.3 + aclock as f64 * 30.0) % w) + w) % w;
                let y = (((fi * 19.7 + fall) % h) + h) % h;
                let r = 1.0 + (fi * 7.0).fract() * 1.6;
                ctx.begin_path();
                let _ = ctx.arc(x, y, r, 0.0, std::f64::consts::PI * 2.0);
                ctx.fill();
            }
            ctx.set_fill_style_str("rgba(200,215,235,0.08)");
            ctx.fill_rect(0.0, 0.0, w, h);
        } else {
            ctx.set_stroke_style_str("rgba(170,200,230,0.35)");
            ctx.set_line_width(1.0);
            let cols = 90u32;
            let fall = (aclock as f64 * 380.0) % h;
            for i in 0..cols {
                let fi = i as f64;
                let x = (((fi * 53.7 + aclock as f64 * 120.0) % w) + w) % w;
                let y = (((fi * 29.3 + fall) % h) + h) % h;
                ctx.begin_path();
                ctx.move_to(x, y);
                ctx.line_to(x - 4.0, y + 14.0);
                ctx.stroke();
            }
            ctx.set_fill_style_str("rgba(120,140,170,0.10)");
            ctx.fill_rect(0.0, 0.0, w, h);
        }
    }
    // Night vignette: darken the edges when the sun is down, so campfires
    // and lanterns read as the only light sources.
    let night = ((tod - 0.5).abs() * 2.0).min(1.0);
    if night > 0.05 {
        if let Ok(grad) = ctx.create_radial_gradient(
            w / 2.0,
            h / 2.0,
            (w.min(h)) * 0.25,
            w / 2.0,
            h / 2.0,
            (w.max(h)) * 0.75,
        ) {
            let _ = grad.add_color_stop(0.0, "rgba(0,0,10,0)");
            let _ = grad.add_color_stop(1.0, &format!("rgba(0,0,12,{})", 0.55 * night));
            ctx.set_fill_style_canvas_gradient(&grad);
            ctx.fill_rect(0.0, 0.0, w, h);
        }
    }
    // Low-HP warning: a pulsing red vignette when health is critical (<40%).
    let low = ((0.4 - hp01) / 0.4).clamp(0.0, 1.0);
    if low > 0.001 {
        let pulse = 0.55 + 0.45 * (aclock * 4.0).sin();
        let a = 0.5 * low * pulse;
        if let Ok(grad) = ctx.create_radial_gradient(
            w / 2.0, h / 2.0,
            (w.min(h)) * 0.18,
            w / 2.0, h / 2.0,
            (w.max(h)) * 0.78,
        ) {
            let _ = grad.add_color_stop(0.0, "rgba(150,0,0,0)");
            let _ = grad.add_color_stop(1.0, &format!("rgba(150,0,0,{})", a));
            ctx.set_fill_style_canvas_gradient(&grad);
            ctx.fill_rect(0.0, 0.0, w, h);
        }
    }
    // Instant red flash on taking a hit (decays quickly via hurt01).
    if hurt01 > 0.001 {
        ctx.set_fill_style_str(&format!(
            "rgba(190,10,10,{})",
            0.32 * hurt01
        ));
        ctx.fill_rect(0.0, 0.0, w, h);
    }
}

/// Fast display path: copy the WebGPU surface (#game) onto the 2D #blit canvas
/// with a GPU->GPU `drawImage` instead of a GPU->CPU readback + `putImageData`.
/// The surface's backing is still drawable even when the browser won't composite
/// the WebGPU canvas itself, so this avoids the slow CPU stall entirely.
fn blit_via_draw(width: u32, height: u32, tod: f32, aclock: f32, weather: u8, hp01: f32, hurt01: f32) {
    let window = match web_sys::window() {
        Some(w) => w,
        None => return,
    };
    let doc = match window.document() {
        Some(d) => d,
        None => return,
    };
    let game = match doc
        .get_element_by_id("game")
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    {
        Some(c) => c,
        None => return,
    };
    let blit = match doc
        .get_element_by_id("blit")
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    {
        Some(c) => c,
        None => return,
    };
    if blit.width() != width || blit.height() != height {
        blit.set_width(width);
        blit.set_height(height);
    }
    let ctx = match blit
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
    {
        Some(c) => c,
        None => return,
    };
    let _ = ctx.draw_image_with_html_canvas_element(&game, 0.0, 0.0);
    draw_atmosphere(&ctx, width, height, tod, aclock, weather, hp01, hurt01);
}

struct VertexBuffer {
    buffer: wgpu::Buffer,
    capacity: u32,
}

/// Short-lived visual particle (death puff, hit spark). Rendered as a fading
/// Generic quad; it lives entirely on the render side (no game state).
struct Particle {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    life: f32,
    max_life: f32,
    size: f32,
    color: [f32; 3],
}

impl VertexBuffer {
    fn new(device: &wgpu::Device, capacity: u32) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tile_vertices"),
            size: capacity as u64 * VERTEX_STRIDE,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { buffer, capacity }
    }

    fn upload(&self, queue: &wgpu::Queue, data: &[f32]) {
        assert!((data.len() as u32) <= self.capacity * 6, "vertex buffer overflow");
        queue.write_buffer(&self.buffer, 0, bytemuck_cast(data));
    }
}

fn bytemuck_cast(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 4) }
}

/// Toggle which canvas the page shows. "gpu" = present via the WebGPU canvas
/// (#game) directly; "blit" = show the read-back 2D copy (#blit). Used to hide
/// the now-blank #blit once we know the WebGPU surface composites fine.
fn set_backend(mode: &str) {
    let _ = js_sys::eval(&format!("window.setBackend && window.setBackend('{mode}')"));
}

/// EXPERIMENT switch: when true, on a successful surface present we display the
/// WebGPU surface directly (gpu mode) and SKIP the per-frame `drawImage` readback
/// to #blit that is the measured ~50-70ms fps wall. Set via the `?gpu` URL param.
// Direct presentation is the default. The old default ran `drawImage` from the
// WebGPU canvas into #blit on *every* frame even after a successful surface
// present (the #blit canvas was hidden). Dawn's CopyTextureForBrowser caches
// the imported allocation, so resizing the canvas backing store (adaptive
// resolution / window resize) made it import a new, larger texture into the
// stale, smaller allocation -> "Requested allocation size is smaller than the
// image requires". Only the genuine broken-surface path (backend_mode 2) needs
// a copy, and it uses the readback buffer instead.
static FORCE_GPU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn set_force_gpu(v: bool) {
    FORCE_GPU.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// Set when Dawn reports a bad external-texture import for the WebGPU canvas.
/// On affected drivers the compositor can import a stale allocation
/// ("Requested allocation size ... is smaller than the image requires") into
/// the swapchain. When seen, switch to the readback/#blit path, which never
/// imports an external texture and therefore stays correct.
static GPU_IMPORT_BROKEN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// A ground loot drop the player walks over to collect. Spawned when enemies
/// or resource nodes are destroyed; auto-collected on proximity.
#[derive(Clone, Copy)]
pub struct LootDrop {
    pub kind: game::items::ItemKind,
    pub x: f32,
    pub y: f32,
    /// Stack size carried by this drop.
    pub count: u32,
    /// Remaining lifetime in seconds; despawned at 0 so the world stays clean.
    pub ttl: f32,
    /// Animation phase for the bob/sparkle.
    pub phase: f32,
}

/// A weapon lying on the ground, collected by walking over it. Found in chests or
/// dropped by enemies.
#[derive(Clone, Copy)]
pub struct WeaponDrop {
    pub kind: game::weapons::WeaponKind,
    pub x: f32,
    pub y: f32,
    pub ttl: f32,
    pub phase: f32,
}

/// A building interior the player has stepped into. The room is drawn centered on
/// the player's world position (`bx,by`), so leaving restores the exact spot.
/// `px,py` are the player's local position within the room (tiles from center).
struct Interior {
    kind: StructureKind,
    floor: u8,
    max_floors: u8,
    rw: f32,
    rh: f32,
    px: f32,
    py: f32,
    bx: f32,
    by: f32,
    /// World tile of the entered building (keys the shared co-op room).
    htx: i32,
    hty: i32,
    /// Spike hazard tiles (room-relative, integer) that damage the player.
    hazards: Vec<(i32, i32)>,
    /// True once the dungeon's vault loot has been claimed (one-time reward).
    loot_taken: bool,
    /// Live dungeon foes in room coordinates (empty for safe houses).
    foes: Vec<Enemy>,
    /// Foes parked per floor while the player walks another floor. Without
    /// this every stair hop restocked full-XP patrols (infinite farm) and
    /// reset wounded foes to full health.
    stash: std::collections::HashMap<u8, Vec<Enemy>>,
}

/// A line of lore tied to each recovered Crown Fragment (Chapter 3 beats).
fn fragment_lore(bit: u8) -> &'static str {
    match bit {
        0 => "The Forest Warden's fragment hums with the grove's last breath.",
        1 => "The Scorpion Queen's fragment burns with desert sun.",
        2 => "The Frost Golem's fragment aches with tundra cold.",
        3 => "The Toad King's fragment drips with swamp venom.",
        4 => "The Ocean Leviathan's fragment tastes of distant tides.",
        _ => "A shard of the shattered Star Crown.",
    }
}

/// Which Crown Fragment guardian rules a given biome tile (None for neutral
/// ground). Used to spawn the right boss when the player explores a biome.
fn boss_for_biome(t: TileKind) -> Option<EnemyKind> {
    Some(match t {
        TileKind::Forest => EnemyKind::Boss,
        TileKind::Desert => EnemyKind::ScorpionQueen,
        TileKind::Snow | TileKind::Tundra => EnemyKind::FrostGolem,
        TileKind::Swamp => EnemyKind::ToadKing,
        TileKind::Water | TileKind::ShallowWater | TileKind::DeepWater => EnemyKind::OceanLeviathan,
        _ => return None,
    })
}

/// The next Crown Fragment still unrecovered, so the elite spawner can drive the
/// player toward collecting all five (cycling if they avoid a specific biome).
fn next_fragment_boss(fragments: u8) -> Option<EnemyKind> {
    for (bit, k) in [
        (0u8, EnemyKind::Boss),
        (1, EnemyKind::ScorpionQueen),
        (2, EnemyKind::FrostGolem),
        (3, EnemyKind::ToadKing),
        (4, EnemyKind::OceanLeviathan),
    ] {
        if fragments & (1 << bit) == 0 {
            return Some(k);
        }
    }
    None
}

pub struct App {
    canvas: HtmlCanvasElement,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    offscreen: wgpu::Texture,
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    vertex_buffer: VertexBuffer,
    viewport: [f32; 2],
    /// Camera zoom (1.0 = default, <1 zoom out, >1 zoom in). +/- and pinch.
    zoom: f32,
    camera: Camera,
    /// Smoothed player velocity (tiles/sec) used for camera look-ahead.
    last_px: f32,
    last_py: f32,
    cam_lead: (f32, f32),
    keys: [bool; 4],
    world: WorldGen,
    world_seed: u32,
    cur_biome: TileKind,
    chunks: ChunkCache,
    /// Cached visible-tile list, recomputed only when the camera or viewport
    /// changes (avoids recomputing + re-sorting ~2400 tiles 3×/frame).
    visible_cache: (i32, i32, i32, i32, Vec<(i32, i32)>),
    player: Player,
    inventory: Inventory,
    /// Raw/cooked food and spoil timer (see `game::food`).
    food: FoodSupply,
    /// Shoreline cast state (see `game::fishing`).
    fishing: Fishing,
    /// Per-village standing (see `game::reputation`).
    reputation: Reputation,
    /// True while resting beside a bed this frame (drives heal + HUD hint).
    resting: bool,
    nodes: NodeRegistry,
    structures: Vec<Structure>,
    enemies: EnemyRegistry,
    arrows: Vec<Arrow>,
    /// Ground loot dropped by enemies (and harvest), collected on proximity.
    loot: Vec<LootDrop>,
    /// Weapons lying on the ground (from enemy drops or chests).
    weapon_loot: Vec<WeaponDrop>,
    quest: QuestLog,
    ruins: (i32, i32),
    /// Village hamlets: (center_x, center_y, name). Generated at world init so the
    /// same seed always yields the same settlements. Houses there act as shelters.
    villages: Vec<(i32, i32, String)>,
    /// Village centers the player has already entered (so the welcome toast fires once).
    visited_villages: std::collections::HashSet<(i32, i32)>,
    /// The single city per world (walled, with a railway + old vehicles).
    towns: Vec<(i32, i32, String)>,
    visited_towns: std::collections::HashSet<(i32, i32)>,
    /// Village portal position (world coords). Stepping through it travels to the
    /// town. None until `reset_world` places it in the first village.
    portal: Option<(f32, f32)>,
    /// Loading-overlay timer (seconds) while the town is "being built" in the
    /// background after using the portal. > 0 means the transition is playing.
    town_transition: f32,
    /// In-world reveal progress (0..1) for the town's buildings the first time the
    /// player arrives. Ramps 0→1 so structures pop into place.
    town_build_t: f32,
    /// Town layout (tx, ty, kind) captured when first generated and persisted so
    /// re-visiting never re-rolls a different city.
    town_structures: Vec<(i32, i32, StructureKind)>,
    /// True once the player has visited the town (so its creation animation only
    /// plays on the very first arrival).
    town_visited: bool,
    /// Villagers, guards and merchants wandering the hamlets. Cosmetic/local.
    npcs: Vec<Npc>,
    /// Active building interior (None = outside). Entering a house paints a
    /// room centered on the player's world position; multi-floor buildings add a
    /// stair tile that climbs to the next floor.
    interior: Option<Interior>,
    opened_chests: std::collections::HashSet<(i32, i32)>,
    /// Structure tiles whose one-time interior pantry/vault reward was
    /// already claimed (pantry loot is per-building, not per-visit).
    looted_interiors: std::collections::HashSet<(i32, i32)>,
    /// Player-worked tiles (E digs stone to earth, Y packs stone blockwork).
    /// Single-player only: co-op stays server-authoritative (see `etile`).
    edits: game::world::TileEdits,
    /// House tiles the player has claimed (bed + light nearby) that already
    /// attracted a merchant settler — one merchant per house, up to a cap.
    housed: std::collections::HashSet<(i32, i32)>,
    /// Applied shared-room event seqs per (building, floor): full snapshots
    /// re-send recent events, so each `seq` pays out exactly once. Entries
    /// drop when leaving/entering (see `clear_room_seen`).
    seen_room_events: std::collections::HashSet<((i32, i32, u8), u32)>,
    slimes_killed: u32,
    boss_killed: u32,
    colossus_killed: u32,
    /// Bitmask (bits 0..5) of the five Crown Fragments recovered from the biome
    /// bosses. 0b11111 = all five collected; gates the reforge finale.
    fragments: u8,
    boss_spawned: bool,
    altar_placed: bool,
    altar_tile: Option<(i32, i32)>,
    near_altar: bool,
    /// Debounce so the "altar is cold" hint only toasts once per altar visit.
    altar_hinted: bool,
    ending_pending: bool,
    /// 0 = Reign, 1 = Shatter, None = campaign not finished.
    ending: Option<u8>,
    /// Victory lap timer: after a reforge the ending overlay shows while the
    /// healed world keeps running; when this hits zero the NG+ world begins.
    /// (Resetting synchronously inside reforge() used to wipe the victory
    /// state in the same call, making stage 9 unobservable forever.)
    victory_timer: f32,
    ng_plus: u32,
    spawn_point: (f32, f32),
    time_of_day: f32,
    anim_clock: f32,
    /// Screen-shake amplitude (world units). Minimal: only nudged when a boss
    /// lands a hit, and decays quickly each frame.
    shake: f32,
    /// Previous frame's player.hurt_timer, for detecting the rising edge of a hit.
    prev_hurt: f32,
    respawn_timer: f32,
    debug_swing_hits: u32,
    debug_attacks: u32,
    debug_shots: u32,
    /// Remaining cooldown on the attack action (driven by the equipped weapon's
    /// cadence), so heavier weapons swing slower.
    swing_cd: f32,
    /// Brief hit-stop timer (seconds): while > 0 the simulation dt is scaled down
    /// to a near-freeze so hits read with impact. Cosmetic only.
    hitstop: f32,
    vertices: Vec<f32>,
    quad_count: u32,
    frames: u64,
    readback_buffer: Option<wgpu::Buffer>,
    capture_requested: bool,
    using_blit: bool,
    /// Index into RES_LEVELS (higher index = smaller internal resolution).
    /// Driven by the fps-based adaptive controller so slow backends (e.g.
    /// default Linux Chrome without Vulkan, where WebGPU can't present a
    /// canvas and falls back to a slow GPU->CPU readback) still run smoothly.
    res_level: usize,
    /// Highest RES_LEVELS index allowed by the user's render-cap setting.
    max_res_level: usize,
    fps_est: f32,
    res_timer: f32,
    /// Throttle for footstep SFX (seconds until next step is allowed).
    step_timer: f32,
    backend_mode: u8,
    /// Authoritative frames-per-second, measured from actual sim steps.
    fps: f32,
    fps_acc: u32,
    fps_time: f32,
    /// Player's current movement speed in tiles/second (0 while idle).
    speed: f32,
    /// World position the HUD compass should point at (nearest unrecovered
    /// fragment's guardian, or the altar once all five are in hand). None hides
    /// the compass. Recomputed periodically, not every frame.
    objective: Option<(f32, f32)>,
    obj_timer: f32,
    /// True while the persistent readback buffer is mapped/in-flight; lets us
    /// skip a frame's readback instead of allocating a fresh buffer.
    readback_busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Diagnostic: count of keydown events received and the last key code.
    key_evt: u32,
    key_dbg: String,
    /// Transient visual particles (death puffs, hit sparks).
    particles: Vec<Particle>,
    /// Cursor position in internal canvas pixels (for build ghost placement).
    mouse_screen: Option<(f32, f32)>,
    /// Active build mode: the structure the player is placing (ghost preview).
    build_mode: Option<StructureKind>,
    /// Cached ghost preview: (kind, tx, ty, valid) for the hovered tile.
    build_ghost: Option<(StructureKind, i32, i32, bool)>,
    /// Build rotation 0..3 (90° steps), cycled with R.
    build_rot: u8,
    /// Crafting bonuses unlocked at an Anvil.
    craft_harvest: u32,
    craft_armor: f32,
    /// Healing salves crafted at an Anvil (consumed with the R key).
    salves: u32,
    /// Last Enchanting Table result, shown under the HUD prompt. Session-only
    /// feedback, so it is deliberately absent from saves.
    enchant_feedback: String,
    /// Enemy kinds the player has seen (for the Bestiary / Codex panel).
    discovered: std::collections::HashSet<EnemyKind>,
    /// Weather state: 0 = clear, 1 = rain, 2 = snow. Drives the visual effect.
    weather: u8,
    /// Seconds until the weather may change again.
    weather_timer: f32,
    /// Rain exposure per campfire + lightning cooldown (session state).
    weather_fires: WeatherFireState,
    /// Seconds until the next roaming elite (mini-boss) spawns into the world.
    elite_timer: f32,
    /// Seconds until the next night-raider band sweeps the player's base.
    raider_timer: f32,
    /// Days survived in this world (midnight crossings). Drives the
    /// Shattered Night schedule with the world seed.
    day_count: u32,
    /// Tonight's shattered-night announcement / bonus pack, reset each dawn.
    shatter_announced: bool,
    shatter_pack: bool,
    /// Farm plots: seconds remaining until each planted plot is ready to
    /// harvest again (keyed by tile). Plots not present are grown (0).
    farm_cd: std::collections::HashMap<(i32, i32), f32>,
    /// Turret emplacements: seconds until each may fire again (keyed by tile).
    turret_cd: std::collections::HashMap<(i32, i32), f32>,
    /// Harvest shake: seconds remaining of the wobble animation per resource
    /// tile (set on every chop, decays fast). Purely cosmetic, client-side.
    node_shake: std::collections::HashMap<(i32, i32), f32>,
    /// True once the player has crafted Iron Plate (used by the quest log).
    crafted_iron: bool,
    /// Red damage-flash intensity (0..1), decays each frame; set to 1 on hit.
    hurt_flash: f32,
    /// Virtual-joystick vector for touch/mobile movement (None = no analog
    /// input; Some((x,y)) is an un-normalized drag offset that yields a
    /// direction). Takes priority over the WASD keys while active.
    analog: Option<(f32, f32)>,
    /// Multiplayer client (None in single-player).
    net: Option<NetClient>,
    /// Our server-assigned player id (set once the server Welcomes us).
    net_id: Option<u32>,
    /// Co-op room code we joined (shown in the HUD so it can be shared).
    room_code: Option<String>,
    /// Remote co-op players, rebuilt each frame from the server snapshot.
    /// Stored as (server_id, Player) so we can tint each ally a distinct color.
    remote_players: Vec<(u32, Player)>,
    /// One-shot action intents latched by input handlers, consumed each
    /// frame when building the network PlayerInput.
    net_atk: bool,
    net_dodge: bool,
    net_harvest: bool,
    net_eat: bool,
    net_shoot: bool,
    net_build: Option<(StructureKind, i32, i32)>,
    /// Heavy-attack charge: anim-clock time of the current J/K press, if the
    /// button is still held. Releasing after 0.35s looses a charged finisher.
    charge_start: Option<f32>,
    // --- 3D vertical slice (additive; gameplay untouched) ------------------
    /// True when the game canvas presents the instanced 3D scene. The legacy
    /// 2.5D quad path stays one toggle away (`set_render3d(false)` / `?2d`).
    render3d: bool,
    /// Reusable 3D pipeline on the game device (None until GLBs are loaded).
    scene3d: Option<Scene3D>,
    /// Tile center the current terrain heightfield was built around.
    terrain_center: Option<(i32, i32)>,
    /// Human-readable status / stats from the last 3D scene update.
    scene3d_status: String,
    /// Ground height under the player, used to keep the 3D camera at eye level.
    player_height3d: f32,
    /// Parsed skinned player asset from `assets/models/skinned/player_skinned.glb`.
    /// `None` keeps the original baked-pose / rigid model path.
    skinned_player: Option<SkinnedAsset>,
    /// Model-list slot of the skinned player (appended after generated models).
    skinned_model_index: Option<usize>,
    /// Currently selected clip name (reset to 0 when the state changes).
    skinned_clip: String,
    /// Clip-local playback time in seconds.
    skinned_time: f32,
    /// `anim_clock` value at the previous frame, for computing clip dt.
    skinned_last_clock: f32,
}

thread_local! {
    /// Best-effort fetched bytes of the optional skinned player GLB. Kept
    /// outside `App` so `fetch_3d_models()` can populate it without holding a
    /// `RefMut` across an await (see `fetch_3d_models`).
    static SKINNED_PLAYER_BYTES: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

// --- 3D vertical slice: model table ---------------------------------------
// Indices 0/1 are generated geometry (terrain heightfield + camera-facing unit
// quad for HUD-ish sprites/effects). Every other entry is a GLB fetched from
// `/assets/models/` at boot. The 3D pass covers the whole frame, not just a
// decorative subset: every sprite style maps to a GLB or to a billboard.
const IDX_TERRAIN: usize = 0;
const IDX_BILLBOARD: usize = 1;
const IDX_GROUND: usize = 2;

/// Every GLB in `assets/models/`, generated at build time by
/// `scripts/gen_model_list.py`. Newly authored assets are loaded automatically.
use crate::generated_models::GLB_MODELS;
use crate::generated_extra_poses::{NPC_POSE_CLIPS, PROP_POSE_CLIPS};
/// How many tiles around the player the 3D terrain mesh covers. Raised from
/// 14 to 26 so the world reads as an open landscape instead of a small stage;
/// the heightfield is a single generated mesh, so this costs vertices, not
/// draw calls.
const TERRAIN_RADIUS: i32 = 26;

/// Number of models in `Scene3D`: generated pair + one per GLB above.
const fn model_count() -> usize {
    3 + GLB_MODELS.len()
}

fn model_index(name: &str) -> usize {
    match name {
        "terrain" => IDX_TERRAIN,
        "billboard" => IDX_BILLBOARD,
        "ground" => IDX_GROUND,
        other => 3 + GLB_MODELS.iter().position(|n| *n == other).unwrap_or(0),
    }
}

/// Map a gameplay sprite style to a drawable model. Unknown/decorative styles
/// fall back to the billboard quad so nothing silently disappears in 3D mode.
fn scene_model_for(style: SpriteStyle) -> &'static str {
    match style {
        SpriteStyle::Generic | SpriteStyle::Floor => "ground",
        SpriteStyle::HpBack | SpriteStyle::HpFill | SpriteStyle::Arrow => "billboard",
        SpriteStyle::Tree => "tree",
        SpriteStyle::Rock => "rock",
        SpriteStyle::RockPile => "rock_pile",
        SpriteStyle::Rubble => "rubble",
        SpriteStyle::Bush => "bush",
        SpriteStyle::GrassTuft => "grass_tuft",
        SpriteStyle::Fern => "fern",
        SpriteStyle::Flower => "flower",
        SpriteStyle::Mushroom => "mushroom",
        SpriteStyle::Cactus => "cactus",
        SpriteStyle::Crystal => "crystal",
        SpriteStyle::Ore => "ore",
        SpriteStyle::Campfire => "campfire",
        SpriteStyle::Torch => "torch",
        SpriteStyle::Brazier => "brazier",
        SpriteStyle::Altar => "altar",
        SpriteStyle::Chest | SpriteStyle::Treasure => "chest",
        SpriteStyle::Banner => "banner",
        SpriteStyle::Fence => "fence",
        SpriteStyle::Anvil => "anvil",
        SpriteStyle::Bed => "bed",
        SpriteStyle::Well => "well",
        SpriteStyle::Spike => "spike",
        SpriteStyle::FarmPlot => "farm_plot",
        SpriteStyle::Turret => "turret",
        SpriteStyle::HealingTotem => "healing_totem",
        SpriteStyle::Sign => "sign",
        SpriteStyle::Barrel => "barrel",
        SpriteStyle::Totem => "totem",
        SpriteStyle::Statue => "statue",
        SpriteStyle::Lantern => "lantern",
        SpriteStyle::Crate => "crate_box",
        SpriteStyle::Pillar => "pillar",
        SpriteStyle::BonePile => "bone_pile",
        SpriteStyle::Lilypad => "lilypad",
        SpriteStyle::Reed => "reed",
        SpriteStyle::RuinTower => "ruin_tower",
        SpriteStyle::Portal => "portal",
        SpriteStyle::EnchantingTable => "enchanting_table",
        SpriteStyle::Dungeon => "dungeon",
        SpriteStyle::Wall => "wall",
        SpriteStyle::House => "house",
        SpriteStyle::Cabin => "cabin",
        SpriteStyle::Hut => "hut",
        SpriteStyle::Inn => "inn",
        SpriteStyle::Barn => "barn",
        SpriteStyle::Watchtower => "watchtower",
        SpriteStyle::Vines => "vines",
        SpriteStyle::Humanoid => "player",
        SpriteStyle::Slime => "slime",
        SpriteStyle::Goblin => "goblin",
        SpriteStyle::Skeleton => "skeleton",
        SpriteStyle::Ogre => "ogre",
        SpriteStyle::Stoneslinger | SpriteStyle::Raider => "raider",
        SpriteStyle::Guard => "guard",
        SpriteStyle::Golem => "golem",
        SpriteStyle::Bat => "bat",
        SpriteStyle::Spider => "spider",
        SpriteStyle::Imp => "imp",
        SpriteStyle::Wraith => "wraith",
        SpriteStyle::Colossus => "colossus",
        SpriteStyle::ScorpionQueen => "scorpion_queen",
        SpriteStyle::ToadKing => "toad_king",
        SpriteStyle::Brute => "brute",
        SpriteStyle::Stormcaller => "stormcaller",
        SpriteStyle::OceanLeviathan => "ocean_leviathan",
        SpriteStyle::Wolf => "wolf",
        SpriteStyle::Archer => "archer",
        SpriteStyle::Car => "car",
        SpriteStyle::Train => "train",
        SpriteStyle::Rail => "rail",
    }
}

/// Deterministic per-tile visual variants. Newly authored props are spread
/// across matching gameplay styles so the expanded library actually shows up
/// in the world instead of sitting unused in assets/models/.
fn scene_model_variant(style: SpriteStyle, x: f32, y: f32) -> &'static str {
    let seed = ((x.floor() as i32).wrapping_mul(73856093)
        ^ (y.floor() as i32).wrapping_mul(19349663)).unsigned_abs() as usize;
    let pick = |opts: &[&'static str]| opts[seed % opts.len()];
    match style {
        SpriteStyle::Tree => pick(&["tree", "pine", "dead_tree", "mangrove"]),
        SpriteStyle::Bush => pick(&["bush", "berry_bush", "mushroom_cluster"]),
        SpriteStyle::Rock => pick(&["rock", "dune_rock", "rock_pile"]),
        SpriteStyle::Crystal => pick(&["crystal", "ice_crystal"]),
        SpriteStyle::Cactus => pick(&["cactus", "dead_tree"]),
        _ => scene_model_for(style),
    }
}

/// One sampled frame of body motion from an authored clip, in world units.
/// `lean`/`roll` come from the hip (or torso pivot) travelling further than the
/// root — a torso that pushes ahead of its feet is leaning into the step/strike.
#[derive(Debug, Clone, Copy, Default)]
struct AnimMotion {
    side: f32,
    bob: f32,
    forward: f32,
    /// Half the authored cycle's total travel. Characters already move in
    /// world space from AI, so enemy strides are centred on this instead of
    /// adding the whole ramp on top of the sprite position.
    center_side: f32,
    center_forward: f32,
    lean: f32,
    roll: f32,
}

/// Sample an authored clip at time `t` (30 fps authored rate). Every clip in
/// `ANIM_CLIPS` stores `[root_x, root_y, root_z, hip_x, hip_y, hip_z]` in metres
/// with the first frame subtracted, so applying it never teleports a body.
fn anim_motion(name: &str, t: f32) -> AnimMotion {
    use crate::generated_animations::ANIM_CLIPS;
    let Some(clip) = ANIM_CLIPS.iter().find(|c| c.name == name) else {
        return AnimMotion::default();
    };
    if clip.frames.is_empty() {
        return AnimMotion::default();
    }
    let pos = t * 30.0;
    let idx = (pos as usize) % clip.frames.len();
    let a = clip.frames[idx];
    let b = clip.frames[(idx + 1) % clip.frames.len()];
    let f = pos.fract();
    let lerp = |x: f32, y: f32| x + (y - x) * f;
    let root_x = lerp(a[0], b[0]);
    let root_y = lerp(a[1], b[1]);
    let hip_x = lerp(a[3], b[3]);
    let hip_y = lerp(a[4], b[4]);
    let hip_z = lerp(a[5], b[5]);
    // Wave-rig torso pivots mostly carry rotation, not translation, so their
    // hip/root offsets are often zero. Derive lean from the *rate* of authored
    // root travel as well: a body accelerating into a stride or a lunge tips
    // forward, which is the visible cue at gameplay zoom.
    let n = clip.frames.len();
    let prev = clip.frames[(idx + n - 1) % n];
    let next = clip.frames[(idx + 2) % n];
    let forward_vel = -(next[1] - prev[1]) * 15.0; // metres/second, glTF -Y
    let side_vel = (next[0] - prev[0]) * 15.0;
    let last = clip.frames[n - 1]; // first frame was subtracted by the generator
    // glTF/Blender: +Z up, -Y forward. Convert to enginespace right/up/forward.
    AnimMotion {
        side: root_x,
        bob: hip_z,
        forward: -root_y,
        center_side: last[0] * 0.5,
        center_forward: -last[1] * 0.5,
        lean: (-(hip_y - root_y) * 1.2 + forward_vel * 0.25).clamp(-0.35, 0.35),
        roll: ((hip_x - root_x) * 1.2 + side_vel * 0.18).clamp(-0.25, 0.25),
    }
}

/// Legacy player-facing accessor: (right, up, forward). The player placement
/// below keeps using this exact mapping so the authored player path is stable.
fn anim_offset(name: &str, t: f32) -> (f32, f32, f32) {
    let m = anim_motion(name, t);
    (m.side, m.bob, m.forward)
}

/// Per-instance body motion derived from the authored clip chosen for a
/// character's AI state. Offsets are amplified from the source rig's small
/// centimetre-scale motion so they read at gameplay zoom.
#[derive(Debug, Clone, Copy, Default)]
struct CharacterAnim {
    /// Travel along the facing (root motion).
    stride: f32,
    /// Travel across the facing (hip sway).
    lateral: f32,
    /// Vertical bob above the tile height.
    bob: f32,
    /// Forward/back pitch in radians.
    lean: f32,
    /// Side roll in radians.
    roll: f32,
    /// Squash/stretch pulse.
    scale: f32,
}

fn character_anim(
    style: SpriteStyle,
    state: AnimState,
    walk: f32,
    attack: f32,
    t: f32,
    seed: f32,
) -> CharacterAnim {
    let Some(clip) = anim_clip_for(style, state) else {
        return CharacterAnim { scale: 1.0, ..Default::default() };
    };
    let m = anim_motion(clip, t + seed);
    let moving = matches!(state, AnimState::Walk | AnimState::Run);
    let stride_gain = match state {
        AnimState::Walk => 1.0,
        AnimState::Run => 1.3,
        AnimState::Attack => 0.8,
        AnimState::Hurt => 0.5,
        AnimState::Death => 0.3,
        AnimState::Idle => 0.2,
    };
    let bob_gain = match state {
        AnimState::Walk => 5.0,
        AnimState::Run => 6.0,
        AnimState::Attack => 4.0,
        AnimState::Hurt => 3.0,
        AnimState::Death => 2.0,
        AnimState::Idle => 4.0,
    };
    let phase = t * 11.0 + seed;
    let intensity = walk.clamp(0.0, 1.0);
    let mut out = CharacterAnim {
        // Centre the authored travel: the sprite's own position already
        // advances with AI movement, so only the cyclic shuffle is added here.
        stride: (m.forward - m.center_forward) * stride_gain,
        lateral: (m.side - m.center_side) * stride_gain,
        bob: m.bob * bob_gain + if moving { phase.sin() * 0.05 * intensity } else { 0.0 },
        lean: m.lean,
        roll: m.roll,
        scale: 1.0 + if moving { 0.025 * (phase + 1.57).sin() * intensity } else { 0.0 },
    };
    match state {
        // The sim telegraphs strikes with `attack`; lean into it on top of the
        // clip's own torso travel.
        AnimState::Attack => out.lean += 0.22 * attack.clamp(0.0, 1.0),
        AnimState::Hurt => out.lean -= 0.18,
        AnimState::Death => {
            out.lean += 0.42;
            out.bob -= 0.08;
            out.scale = 0.94;
        }
        AnimState::Idle => out.roll += 0.02 * (t * 1.7 + seed).sin(),
        _ => {}
    }
    out
}

/// Pick the clip that matches the live player state (unchanged player path).
fn player_anim_clip(walk: f32, swing: f32, dodge: f32, hurt: f32) -> &'static str {
    if hurt > 0.01 { "hit_light" }
    else if dodge > 0.01 { "dodge_roll" }
    else if swing > 0.05 { "attack_1" }
    else if walk > 0.15 { "walk" }
    else { "idle" }
}

/// Pick a baked Blender pose frame for the current clip/time. Returns "player"
/// (the rigid fallback model) when no pose frames have been baked yet.
fn player_pose_model(clip: &str, t: f32) -> &'static str {
    use crate::generated_poses::POSE_CLIPS;
    let Some(entry) = POSE_CLIPS.iter().find(|c| c.name == clip) else {
        return "player";
    };
    if entry.frames.is_empty() {
        return "player";
    }
    let idx = ((t * 30.0) as usize) % entry.frames.len();
    entry.frames[idx]
}

// --- Baked NPC / prop pose frames -----------------------------------------
// These helpers are plain Rust (no wasm-bindgen / JS calls). They resolve a
// generated manifest row to a GLB stem, and only accept stems that are in the
// generated model list, so an absent or stale manifest degrades cleanly to
// the original static GLB.

/// Model-list index of a baked frame, or `None` when that GLB was not part of
/// the last `gen_model_list.py` run (manifest arrived after the build).
fn baked_model_index(name: &str) -> Option<usize> {
    GLB_MODELS.iter().position(|n| *n == name).map(|i| 3 + i)
}

/// Resolve an NPC family + semantic clip at time `t` to a baked GLB stem.
fn npc_pose_model(family: &str, clip: &str, t: f32) -> Option<&'static str> {
    let frame = resolve_baked_frame(NPC_POSE_CLIPS, family, clip, t)?;
    baked_model_index(frame).map(|_| frame)
}

/// Try the semantic state (`idle`, `walk`, ...) first, then the authored clip
/// name (`goblin_idle`, ...) across family aliases: manifests may be keyed by
/// gameplay kind, sprite style or body family.
fn npc_pose_model_for_style(
    style: SpriteStyle,
    state: AnimState,
    t: f32,
) -> Option<&'static str> {
    let authored = anim_clip_for(style, state).unwrap_or("");
    for family in npc_family_names(style) {
        for clip in [state.as_str(), authored] {
            if clip.is_empty() {
                continue;
            }
            if let Some(frame) = npc_pose_model(family, clip, t) {
                return Some(frame);
            }
        }
    }
    None
}

/// Resolve an animated prop by manifest name/time to a baked GLB stem.
fn prop_pose_model(name: &str, t: f32) -> Option<&'static str> {
    let frame = resolve_baked_frame(PROP_POSE_CLIPS, name, "", t)?;
    baked_model_index(frame).map(|_| frame)
}

/// Alternate manifest names for props whose model stem differs from the short
/// name an animator would use (`crate_box` vs `crate`, etc.).
fn prop_alt_names(style: SpriteStyle) -> &'static [&'static str] {
    match style {
        SpriteStyle::Crate => &["crate"],
        SpriteStyle::RockPile => &["rock"],
        SpriteStyle::BonePile => &["bones"],
        SpriteStyle::RuinTower => &["ruins"],
        SpriteStyle::FarmPlot => &["farm"],
        SpriteStyle::HealingTotem => &["totem"],
        SpriteStyle::Treasure => &["chest"],
        SpriteStyle::Lilypad => &["lily"],
        _ => &[],
    }
}

fn prop_pose_model_for_style(
    style: SpriteStyle,
    model: &'static str,
    t: f32,
) -> Option<&'static str> {
    if let Some(frame) = prop_pose_model(model, t) {
        return Some(frame);
    }
    for alt in prop_alt_names(style) {
        if let Some(frame) = prop_pose_model(alt, t) {
            return Some(frame);
        }
    }
    None
}

/// Style families that represent walking characters (bob/stride in 3D).
fn is_character_style(style: SpriteStyle) -> bool {
    matches!(
        style,
        SpriteStyle::Humanoid
            | SpriteStyle::Goblin
            | SpriteStyle::Skeleton
            | SpriteStyle::Ogre
            | SpriteStyle::Stoneslinger
            | SpriteStyle::Guard
            | SpriteStyle::Golem
            | SpriteStyle::Slime
            | SpriteStyle::Bat
            | SpriteStyle::Spider
            | SpriteStyle::Imp
            | SpriteStyle::Wraith
            | SpriteStyle::Colossus
            | SpriteStyle::ScorpionQueen
            | SpriteStyle::ToadKing
            | SpriteStyle::Brute
            | SpriteStyle::Stormcaller
            | SpriteStyle::OceanLeviathan
            | SpriteStyle::Wolf
            | SpriteStyle::Archer
            | SpriteStyle::Raider
    )
}

/// Gameplay-scale lift for characters. A ~1.55u human reads at 50-70px in the
/// default isometric view at this scale, while still being clearly shorter than
/// a 3u house. Bosses that are already house-sized get a much smaller lift so
/// they don't tower over roofs or clip into props.
const CHARACTER_SCALE: f32 = 1.28;
const OVERSIZED_CHARACTER_SCALE: f32 = 1.08;

fn character_scale(style: SpriteStyle) -> f32 {
    match style {
        SpriteStyle::Colossus
        | SpriteStyle::Stormcaller
        | SpriteStyle::ScorpionQueen
        | SpriteStyle::ToadKing
        | SpriteStyle::OceanLeviathan => OVERSIZED_CHARACTER_SCALE,
        _ => CHARACTER_SCALE,
    }
}

/// Characters get a deeper version of their gameplay colour (so hit flashes and
/// co-op ally colours still read); props keep their authored material colours.
fn scene_tint(style: SpriteStyle, color: [f32; 3], alpha: f32) -> [f32; 4] {
    let character = matches!(
        style,
        SpriteStyle::Humanoid
            | SpriteStyle::Slime
            | SpriteStyle::Goblin
            | SpriteStyle::Skeleton
            | SpriteStyle::Ogre
            | SpriteStyle::Stoneslinger
            | SpriteStyle::Guard
            | SpriteStyle::Golem
            | SpriteStyle::Bat
            | SpriteStyle::Spider
            | SpriteStyle::Imp
            | SpriteStyle::Wraith
            | SpriteStyle::Colossus
            | SpriteStyle::ScorpionQueen
            | SpriteStyle::ToadKing
            | SpriteStyle::Brute
            | SpriteStyle::Stormcaller
            | SpriteStyle::OceanLeviathan
            | SpriteStyle::Wolf
            | SpriteStyle::Archer
            | SpriteStyle::Raider
    );
    if character {
        // Deepen instead of washing toward white: keep a small shadow floor,
        // then boost saturation. Orange tunics and blue/lavender townsfolk
        // separate from green/sand terrain, while a white hit flash stays
        // white and distinct ally hues stay distinct.
        let lum = 0.299 * color[0] + 0.587 * color[1] + 0.114 * color[2];
        let mut tint = [0.0f32; 3];
        for i in 0..3 {
            let saturated = (color[i] + (color[i] - lum) * 0.22).clamp(0.0, 1.0);
            tint[i] = 0.16 + 0.84 * saturated;
        }
        [tint[0], tint[1], tint[2], alpha]
    } else {
        [1.0, 1.0, 1.0, alpha]
    }
}

/// Terrain-hugging quad instance for puddles, rings, loot and other flat
/// sprites. Rotated 45° so its edges follow the isometric world axes.
fn scene_ground(x: f32, y: f32, z: f32, half_w: f32, half_d: f32, tint: [f32; 4]) -> Instance {
    let yaw = 45.0_f32.to_radians();
    let mut transform = model::math4::multiply(
        &model::math4::translation(x, y, z),
        &model::math4::rotation_y(yaw),
    );
    transform = model::math4::multiply(
        &transform,
        &model::math4::scaling(half_w.max(0.01), 1.0, half_d.max(0.01)),
    );
    Instance { transform, tint, joint_offset: 0 }
}

/// Dark footprint under a character, drawn with the existing ground-quad model
/// so it costs no extra draw call. Sits just above the tile to avoid z-fighting
/// with the terrain while staying under the character's feet.
fn scene_character_shadow(x: f32, y: f32, z: f32, scale: f32) -> Instance {
    scene_ground(
        x,
        y + 0.025,
        z,
        0.32 * scale,
        0.24 * scale,
        [0.02, 0.018, 0.025, 0.40],
    )
}

/// Camera-facing billboard instance: translation * yaw(45°) * non-uniform scale.
fn scene_billboard(
    x: f32,
    y: f32,
    z: f32,
    half_w: f32,
    half_h: f32,
    bias: f32,
    tint: [f32; 4],
) -> Instance {
    let yaw = 45.0_f32.to_radians();
    let mut transform = model::math4::multiply(
        &model::math4::translation(x + bias * 0.707, y, z + bias * 0.707),
        &model::math4::rotation_y(yaw),
    );
    transform = model::math4::multiply(
        &transform,
        &model::math4::scaling(half_w.max(0.01), half_h.max(0.01), 1.0),
    );
    Instance { transform, tint, joint_offset: 0 }
}

impl App {
    pub fn quad_count(&self) -> u32 {
        self.quad_count
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn player_x(&self) -> f32 {
        self.player.x
    }

    pub fn player_y(&self) -> f32 {
        self.player.y
    }

    // --- 3D vertical slice --------------------------------------------------
    /// True when the game canvas presents the instanced glTF scene.
    pub fn render3d_enabled(&self) -> bool {
        self.render3d && self.scene3d.is_some()
    }

    /// Status line of the 3D scene (or why it is unavailable).
    pub fn scene3d_status(&self) -> String {
        self.scene3d_status.clone()
    }

    /// Toggle the 3D scene against the original 2.5D quad renderer. The flag
    /// is inert until `init_3d_scene()` has finished loading the GLBs.
    pub fn set_render3d(&mut self, on: bool) {
        self.render3d = on && self.scene3d.is_some();
        glog(&format!(
            "[gfx] render mode: {}",
            if self.render3d { "3d" } else { "2.5d" }
        ));
    }

    /// Fetch all GLB bytes WITHOUT borrowing the App. This must not hold a
    /// `RefMut` across awaits: on GitHub Pages 223 requests take seconds, and
    /// the game must stay playable in 2.5D while they load.
    pub async fn fetch_3d_models() -> Result<Vec<Vec<u8>>, String> {
        use futures::future::try_join_all;
        let mut bytes = Vec::with_capacity(GLB_MODELS.len());
        // Batch parallel requests: 223 sequential round-trips take tens of
        // seconds on GitHub Pages. 16 at a time keeps servers happy and makes
        // the 3D scene appear in a couple of seconds.
        for chunk in GLB_MODELS.chunks(16) {
            let pending = chunk.iter().map(|name| {
                // Relative URL: Pages project sites live under /wasm-game/.
                let url = format!("assets/models/{name}.glb");
                async move { pipeline3d::fetch_glb(&url).await }
            });
            bytes.extend(try_join_all(pending).await?);
        }
        // The skinned player lives in a sub-directory and is NOT in
        // GLB_MODELS. A missing asset is normal: keep the baked-pose fallback.
        let skinned = pipeline3d::fetch_glb("assets/models/skinned/player_skinned.glb")
            .await
            .ok();
        SKINNED_PLAYER_BYTES.with(|slot| *slot.borrow_mut() = skinned);
        Ok(bytes)
    }

    /// Upload already-fetched models and switch the game canvas to the 3D pass.
    /// Called from a spawned task after the App has been registered.
    pub fn finish_3d_scene(&mut self, bytes: Vec<Vec<u8>>) -> Result<String, String> {
        let mut models: Vec<Model> = Vec::with_capacity(model_count());
        for (name, blob) in GLB_MODELS.iter().zip(bytes.iter()) {
            let model = model::load_glb(blob, &self.device, &self.queue)
                .map_err(|e| format!("load {name}: {e}"))?;
            models.push(model);
        }
        let center = (self.player.x.floor() as i32, self.player.y.floor() as i32);
        let terrain = terrain3d::build_terrain(
            &self.world,
            &mut self.chunks,
            &self.edits,
            center,
            TERRAIN_RADIUS,
        );
        models.insert(
            IDX_GROUND,
            model::upload_geometry(model::unit_ground_quad(), &self.device, &self.queue),
        );
        models.insert(
            IDX_BILLBOARD,
            model::upload_geometry(model::unit_quad(), &self.device, &self.queue),
        );
        models.insert(
            IDX_TERRAIN,
            model::upload_geometry(terrain, &self.device, &self.queue),
        );
        // Optional skinned player: parsed separately (not part of GLB_MODELS)
        // and appended as its own model slot. Any failure leaves the original
        // player model / baked pose path in place.
        let skinned_blob = SKINNED_PLAYER_BYTES.with(|slot| slot.borrow_mut().take());
        self.skinned_player = None;
        self.skinned_model_index = None;
        self.skinned_clip.clear();
        self.skinned_time = 0.0;
        self.skinned_last_clock = self.anim_clock;
        if let Some(blob) = skinned_blob {
            match model::parse_glb_with_skin(&blob) {
                Ok((geometry, parsed_skin)) => match SkinnedAsset::from_parsed(parsed_skin.clone()) {
                    Some(asset) => {
                        glog(&format!(
                            "[gfx] skinned player: {} joints, clips {:?}",
                            asset.joint_count,
                            asset.clip_names()
                        ));
                        let model = model::upload_skinned_geometry(
                            geometry,
                            parsed_skin,
                            &self.device,
                            &self.queue,
                        );
                        models.push(model);
                        self.skinned_model_index = Some(models.len() - 1);
                        self.skinned_player = Some(asset);
                    }
                    None => glog("[gfx] skinned player GLB had no JOINTS_0/WEIGHTS_0; using baked poses"),
                },
                Err(e) => glog(&format!("[gfx] skinned player load failed: {e}; using baked poses")),
            }
        }
        let mut scene = Scene3D::new(
            &self.device,
            self.config.format,
            self.config.width,
            self.config.height,
        );
        scene.set_models(models);
        self.scene3d = Some(scene);
        self.terrain_center = Some(center);
        self.render3d = true;
        self.update_3d_scene(&[]);
        glog(&format!("[gfx] 3D vertical slice active: {}", self.scene3d_status));
        Ok(self.scene3d_status.clone())
    }

    /// Refresh the 3D scene from the same sim state that fed `build_tile_mesh`:
    /// player position/facing plus tree/rock/house/... props from world chunks.
    fn update_3d_scene(&mut self, sprites: &[Sprite]) {
        let Some(scene) = self.scene3d.as_mut() else {
            return;
        };
        let center = (self.player.x.floor() as i32, self.player.y.floor() as i32);
        // Rebuild with a little slack: re-uploading ~30x30 tiles on every
        // single tile crossing is wasted work, and the patch already extends
        // well past the visible area.
        let needs_terrain = match self.terrain_center {
            Some((cx, cy)) => (center.0 - cx).abs().max((center.1 - cy).abs()) > 3,
            None => true,
        };
        if needs_terrain {
            let terrain = terrain3d::build_terrain(
                &self.world,
                &mut self.chunks,
                &self.edits,
                center,
                TERRAIN_RADIUS,
            );
            let model = model::upload_geometry(terrain, &self.device, &self.queue);
            scene.replace_model(IDX_TERRAIN, model);
            self.terrain_center = Some(center);
        }

        let player_h = tile_height_at(&self.world, &mut self.chunks, center.0, center.1) as f32
            * terrain3d::HEIGHT_SCALE;
        self.player_height3d = player_h;

        // Screen pixels per world unit, matching Scene3D's half_height/zoom.
        let px_per_unit = (self.viewport[1] * self.zoom / 12.0).max(1.0);
        // One extra slot when the skinned player model was appended at boot.
        let placement_count = model_count() + usize::from(self.skinned_player.is_some());
        let mut placements: Vec<Vec<Instance>> = (0..placement_count).map(|_| Vec::new()).collect();
        // The terrain mesh is baked in world coordinates: one identity instance.
        placements[IDX_TERRAIN].push(Instance {
            transform: model::math4::identity(),
            tint: [1.0, 1.0, 1.0, 1.0],
            joint_offset: 0,
        });
        // Player GLB: Y-up, base on the ground, facing from the simulation.
        // Authored clip motion is sampled here so the model walks/strikes
        // instead of being a rigid statue in the 3D pass.
        let yaw = self.player.facing.1.atan2(self.player.facing.0);
        let walk_amount = (self.speed / 8.0).clamp(0.0, 1.0);
        let clip = player_anim_clip(
            walk_amount,
            self.player.swing_t,
            self.player.dodge_timer,
            self.player.hurt_timer,
        );
        let pose = player_pose_model(clip, self.anim_clock);
        // A real skinned GLB supersedes per-frame baked poses. Its joints
        // already contain limb motion, so the procedural whole-body offsets
        // are suppressed on that path only.
        let skinned = self.skinned_player.is_some();
        let baked = !skinned && pose != "player";
        let (side, bob, forward) = anim_offset(clip, self.anim_clock);
        let hop = if baked || skinned { 0.0 } else { (self.anim_clock * 12.0).sin() * 0.07 * walk_amount };
        let bob = if skinned {
            0.0
        } else if baked {
            bob
        } else {
            bob * 6.0 + hop
        };
        // Keep the player at the same boosted scale as human NPCs; the skinned
        // and baked paths carry their own limb motion, so only the rigid
        // fallback gets the extra squash/stretch pulse.
        let scale = CHARACTER_SCALE
            * if baked || skinned {
                1.0
            } else {
                1.0 + 0.035 * walk_amount * (self.anim_clock * 12.0 + 1.57).sin()
            };
        let fx = self.player.facing.0;
        let fy = self.player.facing.1;
        if skinned {
            // Advance a clip-local clock from the frame clock. Switching
            // gameplay state restarts the new clip at t = 0; otherwise wrap
            // through the sampler so loops and one-shots stay continuous.
            let dt = (self.anim_clock - self.skinned_last_clock).clamp(0.0, 0.25);
            self.skinned_last_clock = self.anim_clock;
            if self.skinned_clip != clip {
                self.skinned_clip = clip.to_owned();
                self.skinned_time = 0.0;
            } else {
                self.skinned_time += dt;
            }
            let matrices = self
                .skinned_player
                .as_ref()
                .unwrap()
                .sample_named(clip, self.skinned_time, true);
            scene.set_joints(&self.device, &self.queue, &matrices);
            let mut inst = pipeline3d::instance_at(
                self.player.x,
                player_h + bob.max(-0.12),
                self.player.y,
                yaw,
                scale,
                [1.0, 1.0, 1.0, 1.0],
            );
            inst.joint_offset = 0; // one character currently occupies the buffer
            placements[self.skinned_model_index.unwrap()].push(inst);
        } else {
            placements[model_index(pose)].push(pipeline3d::instance_at(
                self.player.x + side * 1.5 * fx - forward * 2.0 * fy,
                player_h + bob.max(-0.12),
                self.player.y + side * 1.5 * fy + forward * 2.0 * fx,
                yaw,
                scale,
                [1.0, 1.0, 1.0, 1.0],
            ));
        }
        // Contact shadow in the shared ground batch (no new draw call).
        placements[IDX_GROUND].push(scene_character_shadow(
            self.player.x,
            player_h,
            self.player.y,
            CHARACTER_SCALE,
        ));

        // Every sprite from the sim is represented: GLBs for entities/props,
        // camera-facing quads for HP bars, arrows, loot and other overlays.
        for sp in sprites {
            let static_model = scene_model_variant(sp.style, sp.x, sp.y);
            let mut idx = model_index(static_model);
            let h = tile_height_at(
                &self.world,
                &mut self.chunks,
                sp.x.floor() as i32,
                sp.y.floor() as i32,
            ) as f32 * terrain3d::HEIGHT_SCALE;
            if idx == IDX_GROUND {
                // Flat ground sprites (puddles, rings, loot) lie on the tile
                // instead of standing up like a card.
                let hw = sp.half_w / px_per_unit;
                let hd = 2.0 * sp.half_h / px_per_unit;
                let y = h + sp.lift / (px_per_unit * 0.866);
                placements[idx].push(scene_ground(
                    sp.x,
                    y,
                    sp.y,
                    hw,
                    hd,
                    scene_tint(sp.style, sp.color, sp.alpha),
                ));
            } else if idx == IDX_BILLBOARD {
                let hw = sp.half_w / px_per_unit;
                let hh = sp.half_h / px_per_unit;
                let y = h + sp.lift / (px_per_unit * 0.866);
                let tint = match sp.style {
                    SpriteStyle::HpBack => [0.0, 0.0, 0.0, 0.85],
                    SpriteStyle::HpFill => [sp.color[0], sp.color[1], sp.color[2], 1.0],
                    _ => scene_tint(sp.style, sp.color, sp.alpha),
                };
                // Nudge the fill toward the camera so it is not z-fighting the
                // backing plate at the same world position.
                let bias = if sp.style == SpriteStyle::HpFill { 0.04 } else { 0.0 };
                placements[idx].push(scene_billboard(sp.x, y, sp.y, hw, hh, bias, tint));
            } else {
                let yaw = sp.facing.1.atan2(sp.facing.0);
                let character = is_character_style(sp.style);
                let char_scale = character_scale(sp.style);
                let mut scale = if character {
                    char_scale
                } else {
                    match sp.style {
                        SpriteStyle::Bush | SpriteStyle::Flower | SpriteStyle::GrassTuft
                        | SpriteStyle::Fern | SpriteStyle::Mushroom => 0.9,
                        _ => 1.0,
                    }
                };
                // Position-derived seed keeps neighbouring entities out of
                // lockstep without any per-entity runtime storage. It only
                // offsets the animation phase, never the placement itself.
                let seed = sp.x * 2.0 + sp.y * 3.0;
                let t = self.anim_clock + seed;
                // Baked frames replace the static GLB for animated characters
                // and props. The GLB already carries authored limb motion, so
                // the procedural bob/stride/lean is skipped for those frames.
                // When a manifest is absent (or its GLBs are not in the
                // generated model list) the original path runs unchanged.
                let baked = if is_character_style(sp.style) {
                    match npc_pose_model_for_style(sp.style, sp.anim, t) {
                        Some(frame) => {
                            idx = model_index(frame);
                            true
                        }
                        None => false,
                    }
                } else {
                    match prop_pose_model_for_style(sp.style, static_model, t) {
                        Some(frame) => {
                            idx = model_index(frame);
                            true
                        }
                        None => false,
                    }
                };
                let mut y = h;
                let mut lean = 0.0;
                let mut roll = 0.0;
                let mut dx = 0.0;
                let mut dz = 0.0;
                if !baked && is_character_style(sp.style) {
                    let anim = character_anim(
                        sp.style,
                        sp.anim,
                        sp.walk,
                        sp.attack,
                        self.anim_clock,
                        seed,
                    );
                    y += anim.bob.max(-0.15);
                    let fx = sp.facing.0;
                    let fy = sp.facing.1;
                    dx = anim.stride * fx - anim.lateral * fy;
                    dz = anim.stride * fy + anim.lateral * fx;
                    lean = anim.lean;
                    roll = anim.roll;
                    scale *= anim.scale;
                }
                placements[idx].push(pipeline3d::instance_leaning(
                    sp.x + dx,
                    y,
                    sp.y + dz,
                    yaw,
                    lean,
                    roll,
                    scale,
                    scene_tint(sp.style, sp.color, sp.alpha),
                ));
                if character {
                    // Shadow stays under the feet (not the bob/stride offset)
                    // and uses the same ground batch as loot/rings/telegraphs.
                    placements[IDX_GROUND].push(scene_character_shadow(
                        sp.x, h, sp.y, char_scale,
                    ));
                }
            }
        }

        // Transient hit sparks / death puffs: fading billboards in the same
        // 3D pass instead of vanishing with the 2.5D overlay.
        for p in &self.particles {
            let h = tile_height_at(
                &self.world,
                &mut self.chunks,
                p.x.floor() as i32,
                p.y.floor() as i32,
            ) as f32 * terrain3d::HEIGHT_SCALE;
            let alpha = (p.life / p.max_life).clamp(0.0, 1.0);
            let half = (p.size / px_per_unit).max(0.02);
            placements[IDX_BILLBOARD].push(scene_billboard(
                p.x,
                h + 0.25,
                p.y,
                half,
                half,
                0.0,
                [p.color[0], p.color[1], p.color[2], alpha],
            ));
        }

        // Weather motes, deterministic per index and animated by the same
        // cosmetic clock the 2D path uses. They follow the camera target.
        if self.weather > 0 {
            let (tint, count, size) = match self.weather {
                1 => ([0.55, 0.72, 0.95, 0.45], 100, 0.09), // rain
                2 => ([0.92, 0.96, 1.00, 0.65], 70, 0.06),  // snow
                3 => ([0.45, 0.55, 0.85, 0.50], 120, 0.10), // storm
                _ => ([0.80, 0.90, 0.60, 0.40], 50, 0.07),  // other
            };
            for i in 0..count {
                let fx = ((i * 37 % 97) as f32 / 97.0 - 0.5) * 18.0;
                let fz = ((i * 53 % 89) as f32 / 89.0 - 0.5) * 18.0;
                let speed = 3.0 + (i % 7) as f32 * 0.4;
                let fall = (self.anim_clock * speed + i as f32 * 0.37).rem_euclid(9.0);
                let (hw, hh) = if self.weather == 1 || self.weather == 3 {
                    (size * 0.25, size * 2.0)
                } else {
                    (size, size)
                };
                placements[IDX_BILLBOARD].push(scene_billboard(
                    self.player.x + fx,
                    (player_h + 7.0 - fall).max(player_h + 0.15),
                    self.player.y + fz,
                    hw,
                    hh,
                    0.0,
                    tint,
                ));
            }
        }

        let billboards = placements[IDX_BILLBOARD].len();
        let entities: usize = placements
            .iter()
            .enumerate()
            .filter(|(i, _)| *i >= 3)
            .map(|(_, v)| v.len())
            .sum();
        scene.set_instances(&self.device, &self.queue, placements);
        let skin_info = match self.skinned_player.as_ref() {
            Some(asset) => format!(
                ", skin={} {:.2}/{:.2}s",
                self.skinned_clip,
                self.skinned_time,
                asset.clip_duration(&self.skinned_clip).unwrap_or(0.0)
            ),
            None => String::new(),
        };
        self.scene3d_status = format!(
            "3d: {}; entities={} overlays={}{}",
            scene.stats(),
            entities,
            billboards,
            skin_info
        );
    }

    /// Record one frame on the real game render target: instanced glTF scene
    /// when enabled, otherwise the original flat 2.5D quad pass.
    fn record_frame(&self, view: &wgpu::TextureView, encoder: &mut wgpu::CommandEncoder) {
        if self.render3d_enabled() {
            let daylight = daylight_at(self.time_of_day).clamp(0.0, 1.0);
            let params = SceneParams {
                target: [self.player.x, self.player_height3d + 0.8, self.player.y],
                zoom: self.zoom,
                daylight,
                night: 1.0 - daylight,
                half_height: 6.0,
            };
            let scene = self.scene3d.as_ref().unwrap();
            scene.prepare(&self.queue, &params);
            scene.record(
                encoder,
                view,
                wgpu::Color {
                    r: 0.05,
                    g: 0.07,
                    b: 0.11,
                    a: 1.0,
                },
            );
        } else {
            self.record_pass(view, encoder);
        }
    }

    /// JSON payload for the Inventory & Crafting / Build panel:
    /// resource counts, every buildable recipe (with cost + affordability),
    /// and the current build-mode selection.
    /// Lightweight per-frame accessor for co-op name-tag screen positions
    /// (id + projected x/y). Cheaper than `ui_data` so the HUD can poll it every
    /// frame to float labels over remote players' heads.
    pub fn coop_tags(&self) -> String {
        serde_json::json!(
            self.remote_players
                .iter()
                .filter(|(_, rp)| rp.alive)
                .map(|(id, rp)| {
                    let (sx, sy) =
                        game::iso::world_to_iso(rp.x - self.camera.x, rp.y - self.camera.y);
                    serde_json::json!([*id, sx, sy - 26.0])
                })
                .collect::<Vec<_>>()
        )
        .to_string()
    }

    /// Cheap per-frame portal-transition status for the HUD loading overlay
    /// (driven every frame so the "city is being built" bar is smooth).
    pub fn town_status(&self) -> String {
        serde_json::json!({
            "transition": self.town_transition > 0.0,
            "build": self.town_build_t < 1.0,
            "name": self.towns.first().map(|t| t.2.clone()).unwrap_or_default(),
            "progress": if self.town_transition > 0.0 {
                1.0 - self.town_transition / TOWN_LOAD_TIME
            } else {
                1.0
            },
        })
        .to_string()
    }

    /// Headless "visual engine" frame dump: every sprite in screen space plus the
    /// player, so a non-multimodal agent can render the scene as ASCII and assert
    /// on layout/animation. Coordinates `sx, sy` are iso-screen pixels relative to
    /// the viewport center (same mapping the lights use), in world units of px.
    pub fn frame_dump(&mut self) -> String {
        let cam = self.camera;
        let mut sprites = Vec::new();
        for s in self.sprites() {
            let (sx, sy) = game::iso::world_to_iso(s.x - cam.x, s.y - cam.y);
            sprites.push(serde_json::json!({
                "label": game::render::style_label(s.style),
                "style": format!("{:?}", s.style),
                "x": s.x,
                "y": s.y,
                "sx": sx,
                "sy": sy,
                "hw": s.half_w,
                "hh": s.half_h,
                "r": s.color[0],
                "g": s.color[1],
                "b": s.color[2],
                "walk": s.walk,
                "attack": s.attack,
                "flash": s.flash,
            }));
        }
        let (psx, psy) = game::iso::world_to_iso(self.player.x - cam.x, self.player.y - cam.y);
        // Include the player as a sprite (with its real drawn size) so the
        // headless visualizer can compare the character to the buildings.
        let parts = humanoid::build(
            self.player.x,
            self.player.y,
            [0.82, 0.66, 0.5],
            1.0,
            self.player.facing,
            0.0,
            0.0,
            self.player.swing_t,
        );
        let (mut minx, mut maxx, mut miny, mut maxy) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for p in &parts {
            minx = minx.min(p.cx - p.hw);
            maxx = maxx.max(p.cx + p.hw);
            miny = miny.min(p.cy - p.hh + p.lift);
            maxy = maxy.max(p.cy + p.hh + p.lift);
        }
        sprites.insert(
            0,
            serde_json::json!({
                "label": "P",
                "style": "Humanoid",
                "x": self.player.x,
                "y": self.player.y,
                "sx": psx,
                "sy": psy,
                "hw": (maxx - minx) / 2.0,
                "hh": (maxy - miny) / 2.0,
                "r": 0.82, "g": 0.66, "b": 0.5,
                "walk": 0.0,
                "attack": self.player.swing_t,
                "flash": 0.0,
            }),
        );
        let craft_hint = if self.near_anvil() {
            let (label, cost) = CRAFT_RECIPES[0];
            let ready = cost.iter().all(|(it, n)| self.inventory.count(*it) >= *n);
            format!("Anvil ready: craft {label} ({})", if ready { "materials OK" } else { "need materials" })
        } else if self.near_enchanting_table() {
            format!("Enchanting Table ready: spend gems to enchant weapon")
        } else {
            "No anvil nearby — build one (N) to craft".to_string()
        };
        let gold = self.inventory.count(ItemKind::Gold);
        // Campaign-finale test surface: bitmask count, altar presence and
        // proximity, ending code (-1 = unfinished).
        let near_altar = match self.altar_tile {
            Some((ax, ay)) => {
                (self.player.x - (ax as f32 + 0.5)).abs().max((self.player.y - (ay as f32 + 0.5)).abs())
                    <= game::building::CHEST_RANGE
            }
            None => false,
        };
        // Debug bounding box of the live vertex buffer (mesh sanity probe).
        let (mut mminx, mut mmaxx, mut mminy, mut mmaxy) =
            (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
        let mut mfinite = true;
        for c in self.vertices.chunks(6) {
            if c.len() < 2 {
                continue;
            }
            if !c[0].is_finite() || !c[1].is_finite() {
                mfinite = false;
                break;
            }
            mminx = mminx.min(c[0]);
            mmaxx = mmaxx.max(c[0]);
            mminy = mminy.min(c[1]);
            mmaxy = mmaxy.max(c[1]);
        }
        let dump = serde_json::json!({
            "cam": { "x": cam.x, "y": cam.y },
            "interior": self.interior.is_some(),
            "clock": self.anim_clock,
            "quads": self.quad_count,
            "inpos": self.interior.as_ref().map(|i| (i.px, i.py, i.floor as u8)),
            "mesh_finite": mfinite,
            "mesh_min": [mminx, mminy],
            "mesh_max": [mmaxx, mmaxy],
            "quest_text": self.quest.quest_text(self.fragments),
            "craft_hint": craft_hint,
            "quest_stage": self.quest.stage,
            "gold": gold,
            "frag": self.fragments.count_ones(),
            "altar": self.altar_placed as u8,
            "nearaltar": near_altar as u8,
            "ending": self.ending.map(|e| e as i32).unwrap_or(-1),
            "player": {
                "x": self.player.x,
                "y": self.player.y,
                "sx": psx,
                "sy": psy,
                "attack": self.player.swing_t,
            },
            "sprites": sprites,
        });
        dump.to_string()
    }

    pub fn ui_data(&self) -> String {
        let recipes: Vec<_> = BUILDABLE
            .iter()
            .map(|(kind, key, label)| {
                let cost: Vec<_> = kind
                    .cost()
                    .iter()
                    .map(|(item, n)| serde_json::json!([item.name(), n]))
                    .collect();
                let afford = kind
                    .cost()
                    .iter()
                    .all(|(item, n)| self.inventory.count(*item) >= *n);
                serde_json::json!({
                    "key": key,
                    "label": label,
                    "cost": cost,
                    "afford": afford,
                    "blocks": kind.blocks_movement(),
                    "light": kind.emits_light(),
                })
            })
            .collect();
        let selected = self
            .build_mode
            .and_then(|k| BUILDABLE.iter().find(|(bk, _, _)| *bk == k).map(|(_, _, l)| *l))
            .unwrap_or("");
        let has_anvil = self.has_anvil();
        let crafts: Vec<_> = CRAFT_RECIPES
            .iter()
            .enumerate()
            .map(|(i, (label, cost))| {
                let cost_json: Vec<_> = cost
                    .iter()
                    .map(|(item, n)| serde_json::json!([item.name(), n]))
                    .collect();
                let afford = cost.iter().all(|(item, n)| self.inventory.count(*item) >= *n);
                serde_json::json!({
                    "idx": i,
                    "label": label,
                    "cost": cost_json,
                    "afford": afford,
                })
            })
            .collect();
        serde_json::json!({
            "inv": {
                "wood": self.inventory.count(ItemKind::Wood),
                "stone": self.inventory.count(ItemKind::Stone),
                "food": self.inventory.count(ItemKind::Food),
                "herb": self.inventory.count(ItemKind::Herb),
                "gem": self.inventory.count(ItemKind::Gem),
                "iron": self.inventory.count(ItemKind::Iron),
                "ironplate": self.inventory.count(ItemKind::IronPlate),
                "gold": self.inventory.count(ItemKind::Gold),
                // Authoritative fragment count is the kill bitmask, not the
                // inventory souvenirs (a dropped Fragment can expire
                // uncollected, which must never hide the finale prompt).
                "fragment": self.fragments.count_ones(),
            },
            "recipes": recipes,
            "buildMode": self.build_mode.is_some(),
            "selected": selected,
            "hasAnvil": has_anvil,
            "nearAnvil": self.near_anvil(),
            "salves": self.salves,
            // Food/fishing/reputation panel hints (v1 additive; old HUDs ignore
            // unknown keys). Cooked food restores more and never spoils.
            "foodHint": self.food.hint(&self.inventory),
            "fishHint": self.fishing.hint(),
            "rep": self
                .reputation
                .nearest_village(self.player.x, self.player.y, &self.villages)
                .map_or_else(
                    || serde_json::json!({ "name": "wilderness", "standing": 0, "tier": "Neutral" }),
                    |v| serde_json::json!({
                        "name": self.villages.iter().find(|(x, y, _)| (*x, *y) == v)
                            .map_or_else(|| format!("{} {}", v.0, v.1), |(_, _, n)| n.clone()),
                        "standing": self.reputation.standing(v),
                        "tier": self.reputation.tier(v).label(),
                        "buyFactor": self.reputation.buy_factor(v),
                        "sellFactor": self.reputation.sell_factor(v),
                    }),
                ),
            "crafts": crafts,
            // Portal transition: tells the HUD to show the "city is being built"
            // loading overlay and (once arrived) that the build-in animation is
            // still playing.
            "townTransition": self.town_transition > 0.0,
            "townBuild": self.town_build_t < 1.0,
            "townName": self.towns.first().map(|t| t.2.clone()).unwrap_or_default(),
            "townProgress": if self.town_transition > 0.0 {
                1.0 - self.town_transition / TOWN_LOAD_TIME
            } else {
                1.0
            },
        })
        .to_string()
    }

    /// Top-down minimap centered on the player: a grid of packed RGB terrain
    /// colors plus markers for enemies and player-built structures.
    pub fn minimap_data(&mut self) -> String {
        const N: i32 = 33;
        const R: i32 = N / 2;
        let ptx = self.player.x.floor() as i32;
        let pty = self.player.y.floor() as i32;
        let mut cells: Vec<u32> = Vec::with_capacity((N * N) as usize);
        for dy in -R..=R {
            for dx in -R..=R {
                let kind = self.etile(ptx + dx, pty + dy);
                let c = kind.color();
                let r = (c[0] * 255.0) as u32;
                let g = (c[1] * 255.0) as u32;
                let b = (c[2] * 255.0) as u32;
                cells.push((r << 16) | (g << 8) | b);
            }
        }
        let enemies: Vec<serde_json::Value> = self
            .enemies
            .enemies()
            .map(|e| serde_json::json!([e.x, e.y, e.kind.name(), e.kind.is_boss()]))
            .collect();
        let structs: Vec<(i32, i32, &str)> = self
            .structures
            .iter()
            .map(|s| (s.tx, s.ty, struct_name(s.kind)))
            .collect();
        // Biome legend: name + packed RGB, so the HUD can draw a key.
        let legend: Vec<serde_json::Value> = [
            TileKind::DeepWater,
            TileKind::Water,
            TileKind::ShallowWater,
            TileKind::Sand,
            TileKind::Grass,
            TileKind::Forest,
            TileKind::Swamp,
            TileKind::Snow,
            TileKind::Stone,
            TileKind::Tundra,
            TileKind::Desert,
            TileKind::Jungle,
            TileKind::Volcanic,
            TileKind::Dug,
            TileKind::Built,
        ]
        .iter()
        .map(|k| {
            let c = k.color();
            let rgb = ((c[0] * 255.0) as u32) << 16 | ((c[1] * 255.0) as u32) << 8 | ((c[2] * 255.0) as u32);
            serde_json::json!({ "name": format!("{:?}", k), "color": rgb })
        })
        .collect();
        let village_markers: Vec<(i32, i32, String)> = self
            .villages
            .iter()
            .map(|(x, y, n)| (*x, *y, n.clone()))
            .collect();
        let town_markers: Vec<(i32, i32, String)> = self
            .towns
            .iter()
            .map(|(x, y, n)| (*x, *y, n.clone()))
            .collect();
        // Buried caches are only revealed on the minimap while a treasure map is
        // in the player's pack.
        let has_map = self.inventory.count(ItemKind::Map) > 0;
        let treasure: Vec<(i32, i32)> = if has_map {
            let mut v = Vec::new();
            for dy in -R..=R {
                for dx in -R..=R {
                    let tx = ptx + dx;
                    let ty = pty + dy;
                    let tile = tile_at(&self.world, &mut self.chunks, tx, ty);
                    if let Some(ResourceKind::Treasure) = resource_on(tx, ty, tile) {
                        if !self.nodes.is_depleted(tx, ty) {
                            v.push((tx, ty));
                        }
                    }
                }
            }
            v
        } else {
            Vec::new()
        };
        serde_json::json!({
            "n": N,
            "cells": cells,
            "player": [self.player.x, self.player.y],
            "facing": [self.player.facing.0, self.player.facing.1],
            "enemies": enemies,
            "structs": structs,
            "villages": village_markers,
            "towns": town_markers,
            "treasure": treasure,
            "legend": legend,
        })
        .to_string()
    }

    /// Bestiary / Codex: every enemy kind the player has discovered so far,
    /// with its stats and behaviour. Returns a JSON array of objects.
    /// Human-readable name of the biome under the player (e.g. "Forest").
    pub fn biome_name(&self) -> String {
        // Indoors the world tile under the room is meaningless (a dungeon by
        // the shore is not "Shallow Water") — name the building instead.
        if let Some(int) = self.interior.as_ref() {
            return match int.kind {
                StructureKind::House => "House",
                StructureKind::Cabin => "Cabin",
                StructureKind::Hut => "Hut",
                StructureKind::Inn => "Inn",
                StructureKind::Barn => "Barn",
                StructureKind::Watchtower => "Watchtower",
                _ => "Dungeon",
            }
            .to_string();
        }
        format!("{:?}", self.cur_biome)
    }

    pub fn codex(&self) -> String {
        let mut kinds: Vec<EnemyKind> = self.discovered.iter().copied().collect();
        kinds.sort_by_key(|k| k.name());
        let entries: Vec<_> = kinds
            .iter()
            .map(|k| {
                serde_json::json!({
                    "name": k.name(),
                    "boss": k.is_boss(),
                    "flying": k.flying(),
                    "ranged": k.ranged(),
                    "hp": k.max_hp(),
                    "dmg": k.damage(),
                    "behavior": k.behavior(),
                    "drops": k.drops().iter().map(|i| i.name()).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({
            "total": entries.len(),
            "discovered": entries,
        })
        .to_string()
    }

    /// Machine-readable game state for the JS HUD / test harness.
    pub fn stats_line(&mut self) -> String {
        // Hoisted: `near_water` needs `&mut self` (chunk cache) and would
        // clash with the field borrows inside the format! below.
        let near_water = self.near_water() as u8;
        let shore = self.near_shoreline() as u8;
        let near = match self.nearest_resource() {
            Some((tx, ty, kind)) => format!("{}@({tx},{ty})", kind_name(kind)),
            None => String::from("none"),
        };
        let mob = self.nearest_enemy();
        let pack = self
            .enemies
            .enemies()
            .map(|e| format!("({:.1},{:.1})", e.x, e.y))
            .collect::<Vec<_>>()
            .join(",");
        let structs = self
            .structures
            .iter()
            .map(|s| format!("{}{}@({},{})", struct_name(s.kind), s.kind.blocks_movement() as u8, s.tx, s.ty))
            .collect::<Vec<_>>()
            .join(";");
        let px = self.player.x;
        let py = self.player.y;
        let boss_alive = self
            .enemies
            .enemies()
            .any(|e| e.kind.is_boss()) as u8;
        let boss_hp = self
            .enemies
            .enemies()
            .filter(|e| e.kind.is_boss())
            .map(|e| {
                let d = (e.x - px).powi(2) + (e.y - py).powi(2);
                (d, e)
            })
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap())
            .map(|(_, e)| (e.hp / e.kind.max_hp() * 100.0) as u32)
            .unwrap_or(0);
        let ending_str = match self.ending {
            None => "none",
            Some(0) => "reign",
            Some(1) => "shatter",
            Some(2) => "twin",
            Some(_) => "unknown",
        };
        let near_str = {
            let px = self.player.x;
            let py = self.player.y;
            let mut best: Option<(f32, String)> = None;
            for (vx, vy, name) in self.villages.iter().chain(self.towns.iter()) {
                let d = ((px - (*vx as f32 + 0.5)).powi(2) + (py - (*vy as f32 + 0.5)).powi(2)).sqrt();
                if d < 8.0 && best.as_ref().map_or(true, |(bd, _)| d < *bd) {
                    best = Some((d, name.clone()));
                }
            }
            best.map(|(_, n)| n).unwrap_or_else(|| "wilderness".to_string())
        };
        // Reputation HUD: standing with the village nearest the player, or a
        // wilderness marker. Separated by '/' so it stays one whitespace-free
        // stats token for the JS `get()` regex.
        let rep_label = self
            .reputation
            .nearest_village(px, py, &self.villages)
            .map_or_else(
                || "wilderness".to_string(),
                |v| format!("{}/{}", self.reputation.tier(v).label(), self.reputation.standing(v)),
            );
        let online = self.remote_players.len();
        let coopids = self
            .remote_players
            .iter()
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "quads={} frames={} player=({:.1},{:.1}) hp={:.0} hunger={:.0} stamina={:.0} thirst={:.0} alive={} inv=(w{},s{},f{},h{},g{},gold{}) structures={} structs={} mobs={} mob={} pack={} swings={} atk={} shots={} quest=S{} ruins=({},{}) chest={} time={}             near={} boss={} colossus={} frag={} altar={} nearaltar={} nearAnvil={} nearEnch={} ending={} weather={} ng={} seed={} biome={} bosshp={} altartile={} fps={:.0} spd={:.2}              kev={} klast={} weapon={} enchant={} level={} maxhp={:.0} xp={} near2={} online={} coopids={} maps={} objdx={:.1} objdy={:.1} win={} endpend={} wown={} block={} nearWater={} shore={} campfire={} bed={} fish={} rest={} raw={} cooked={} rep={} mode={} build={} scene3d={}",

            self.quad_count(),
            self.frames(),
            self.player_x(),
            self.player_y(),
            self.player.hp,
            self.player.hunger,
            self.player.stamina,
            self.player.thirst,
            self.player.alive as u8,
            self.inventory.count(ItemKind::Wood),
            self.inventory.count(ItemKind::Stone),
            self.inventory.count(ItemKind::Food),
            self.inventory.count(ItemKind::Herb),
            self.inventory.count(ItemKind::Gem),
            self.inventory.count(ItemKind::Gold),
            self.structures.len(),
            structs,
            self.enemies.count(),
            mob,
            pack,
            self.debug_swing_hits,
            self.debug_attacks,
            self.debug_shots,
            self.quest.stage,
            self.ruins.0,
            self.ruins.1,
            self.opened_chests.contains(&self.ruins) as u8,
            clock(self.time_of_day),
            near,
            boss_alive,
            self.colossus_killed,
            self.fragments.count_ones(),
            self.altar_placed as u8,
            self.near_altar as u8,
            self.near_anvil() as u8,
            self.near_enchanting_table() as u8,
            ending_str,
            self.weather,
            self.ng_plus,
            self.world_seed,
            self.biome_name(),
            boss_hp,
            self.altar_tile
                .map(|(ax, ay)| format!("({ax},{ay})"))
                .unwrap_or_else(|| "none".to_string()),
            self.fps,
            self.speed,
             self.key_evt,
             self.key_dbg,
             self.player.weapon.name(),
             self.player.enchant,
             self.player.level,
             self.player.max_hp(),
             self.player.xp,
             near_str,
             online,
             coopids,
              self.inventory.count(ItemKind::Map),
              self.objective.map_or(0.0, |(ox, _)| ox - self.player.x),
              self.objective.map_or(0.0, |(_, oy)| oy - self.player.y),
               self.ending.is_some() as u8,
               self.ending_pending as u8,
               self.player.unlocked,
               self.player.blocking as u8,
               near_water,
               shore,
               self.near_campfire() as u8,
               self.near_bed() as u8,
               self.fishing.bite_open() as u8,
               self.resting as u8,
               self.food.raw(&self.inventory),
               self.food.cooked(),
               rep_label,
               if self.render3d_enabled() { "3d" } else { "2.5d" },
               self.build_mode.is_some() as u8,
               self.scene3d_status,
            )
    }

    /// Nearest alive enemy within aggro range, as "Kind@(tx,ty)" or "none".
    fn nearest_enemy(&self) -> String {
        let px = self.player.x;
        let py = self.player.y;
        let mut best: Option<(f32, i32, i32, &'static str)> = None;
        for e in self.enemies.enemies() {
            let d = (e.x - px).abs().max((e.y - py).abs());
            if d <= AGGRO_RANGE && best.map_or(true, |b| d < b.0) {
                best = Some((d, e.x.floor() as i32, e.y.floor() as i32, enemy_name(e.kind)));
            }
        }
        match best {
            Some((_, tx, ty, kind)) => format!("{kind}@({tx},{ty})"),
            None => String::from("none"),
        }
    }

    pub async fn new(canvas: HtmlCanvasElement) -> Result<Self, String> {
        glog("[gfx] Instance::new");
        // IMPORTANT: size the canvas BEFORE obtaining the WebGPU context.
        // Resizing a canvas (setting width/height) AFTER getContext('webgpu')
        // unconfigures it on real GPUs, which leaves the surface blank/black
        // even though draws are issued. SwiftShader tolerates the bad order;
        // hardware adapters do not.
        let (width, height) = resize_canvas(&canvas);
        glog(&format!("[gfx] canvas backing size = {width}x{height} (pre-context)"));
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(|e| format!("create_surface: {e}"))?;
        glog("[gfx] surface created (Canvas target)");

        let fallback_only = web_sys::window()
            .and_then(|w| w.get("__adapter"))
            .and_then(|v| v.as_string())
            .map(|s| s == "sw")
            .unwrap_or(false);
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: if fallback_only {
                    wgpu::PowerPreference::LowPower
                } else {
                    wgpu::PowerPreference::HighPerformance
                },
                force_fallback_adapter: fallback_only,
                compatible_surface: if fallback_only {
                    None
                } else {
                    Some(&surface)
                },
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| format!("request_adapter: {e}"))?;
        glog(&format!("[gfx] adapter obtained (fallback_only={fallback_only})"));

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("game_device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("request_device: {e}"))?;
        glog("[gfx] device + queue obtained");
        device.on_uncaptured_error(std::sync::Arc::new(|e| {
            let msg = format!("{e}");
            web_sys::console::error_1(&format!("[gfx] UNCAPTURED GPU ERROR: {msg}").into());
            if msg.contains("allocation size") || msg.contains("Invalid Texture") {
                GPU_IMPORT_BROKEN.store(true, std::sync::atomic::Ordering::Relaxed);
                web_sys::console::warn_1(
                    &"[gfx] swapchain import failed — switching to #blit readback path".into(),
                );
            }
        }));

        let format = surface.get_capabilities(&adapter).formats[0];
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);
        glog(&format!(
            "[gfx] surface configured: {width}x{height} format={format:?} alpha=Opaque present=Fifo"
        ));
        let offscreen = create_offscreen(&device, format, width, height);

        let (uniform_buffer, bind_group) = create_uniforms(&device);
        let pipeline = create_pipeline(&device, format);
        let vertex_buffer = VertexBuffer::new(&device, 128 * 1024);
        glog("[gfx] App::new complete — entering render loop");

        let world = WorldGen::new(1337);
        let mut chunks = ChunkCache::new(256);
        let (px, py) = player::find_spawn(&world, &mut chunks);
        let ruins = ruins_at(1337, |tx, ty| tile_at(&world, &mut chunks, tx, ty).walkable());
        let mut structures = Vec::new();
        structures.push(Structure { tx: ruins.0, ty: ruins.1, kind: StructureKind::Chest });
        for (wx, wy) in ruins_walls(ruins.0, ruins.1) {
            structures.push(Structure { tx: wx, ty: wy, kind: StructureKind::Wall });
        }

        let mut app = Self {
            canvas,
            surface,
            device,
            queue,
            config,
            offscreen,
            pipeline,
            uniform_buffer,
            bind_group,
            vertex_buffer,
            viewport: [width as f32, height as f32],
            zoom: 1.0,
            camera: Camera::new(0.0, 0.0),
            last_px: px,
            last_py: py,
            cam_lead: (0.0, 0.0),
            keys: [false; 4],
            world,
            world_seed: 1337,
            cur_biome: TileKind::Grass,
            chunks,
            visible_cache: (i32::MIN, i32::MIN, i32::MIN, i32::MIN, Vec::new()),
            player: Player::new(px, py),
            inventory: Inventory::new(),
            food: FoodSupply::new(),
            fishing: Fishing::new(),
            reputation: Reputation::new(),
            resting: false,
            nodes: NodeRegistry::new(),
            edits: game::world::TileEdits::default(),
            structures,
            enemies: EnemyRegistry::new(),
            arrows: Vec::new(),
            loot: Vec::new(),
            weapon_loot: Vec::new(),
            quest: QuestLog::new(),
            ruins,
            villages: Vec::new(),
            visited_villages: std::collections::HashSet::new(),
            towns: Vec::new(),
            visited_towns: std::collections::HashSet::new(),
            portal: None,
            town_transition: 0.0,
            town_build_t: 1.0,
            town_structures: Vec::new(),
            town_visited: false,
            npcs: Vec::new(),
            interior: None,
            opened_chests: std::collections::HashSet::new(),
            looted_interiors: std::collections::HashSet::new(),
            housed: std::collections::HashSet::new(),
            seen_room_events: std::collections::HashSet::new(),
            slimes_killed: 0,
            boss_killed: 0,
            colossus_killed: 0,
            boss_spawned: false,
            elite_timer: 60.0,
            raider_timer: 75.0,
            day_count: 0,
            shatter_announced: false,
            shatter_pack: false,
            altar_placed: false,
            altar_tile: None,
            near_altar: false,
            altar_hinted: false,
            ending_pending: false,
            ending: None,
            victory_timer: 0.0,
            ng_plus: 0,
            fragments: 0,
            spawn_point: (px, py),
            time_of_day: START_TIME,
            anim_clock: 0.0,
            shake: 0.0,
            prev_hurt: 0.0,
            respawn_timer: 0.0,
            debug_swing_hits: 0,
            debug_attacks: 0,
            debug_shots: 0,
            swing_cd: 0.0,
            hitstop: 0.0,
            vertices: Vec::with_capacity(64 * 1024 * 6),
            quad_count: 0,
            frames: 0,
            readback_buffer: None,
            capture_requested: false,
            using_blit: false,
            res_level: 0,
            max_res_level: 0,
            fps_est: 60.0,
            res_timer: 0.0,
            step_timer: 0.0,
            backend_mode: 0,
            fps: 0.0,
            fps_acc: 0,
            fps_time: 0.0,
            speed: 0.0,
            objective: None,
            obj_timer: 0.0,
            readback_busy: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            key_evt: 0,
            key_dbg: String::new(),
            particles: Vec::new(),
            mouse_screen: None,
            build_mode: None,
            build_ghost: None,
            build_rot: 0,
            craft_harvest: 0,
            craft_armor: 0.0,
            salves: 0,
            enchant_feedback: String::new(),
            discovered: std::collections::HashSet::new(),
            weather: 0,
            weather_timer: 25.0,
            weather_fires: WeatherFireState::new(),
            farm_cd: std::collections::HashMap::new(),
            turret_cd: std::collections::HashMap::new(),
            node_shake: std::collections::HashMap::new(),
            crafted_iron: false,
            hurt_flash: 0.0,
            analog: None,
            net: None,
            net_id: None,
            room_code: None,
            remote_players: Vec::new(),
            net_atk: false,
            net_dodge: false,
            net_harvest: false,
            net_eat: false,
            net_shoot: false,
            net_build: None,
            charge_start: None,
            render3d: false,
            scene3d: None,
            terrain_center: None,
            scene3d_status: String::from("3d: not loaded"),
            player_height3d: 0.0,
            skinned_player: None,
            skinned_model_index: None,
            skinned_clip: String::new(),
            skinned_time: 0.0,
            skinned_last_clock: 0.0,
        };

        // Multiplayer: `?mp=ws://host:port[&name=Alias][&token=abc]` joins a
        // co-op server. The server is authoritative; the client overlays the
        // synced world each frame on top of its local (predictive) sim.
        // Values are percent-decoded: mpStart builds the URL with
        // URLSearchParams (which encodes `://` etc.), and without decoding
        // the address resolves as a relative path and the handshake fails.
        let query: Vec<(String, String)> = web_sys::window()
            .and_then(|w| w.location().search().ok())
            .map(|q| {
                q.trim_start_matches('?')
                    .split('&')
                    .filter_map(|kv| {
                        let mut it = kv.splitn(2, '=');
                        let k = it.next()?;
                        let v = it.next().unwrap_or("");
                        let v = js_sys::decode_uri_component(v)
                            .ok()
                            .and_then(|s| s.as_string())
                            .unwrap_or_else(|| v.to_string());
                        Some((k.to_string(), v))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(url) = query
            .iter()
            .find(|(k, _)| k == "mp")
            .map(|(_, v)| v.clone())
        {
            let name = query
                .iter()
                .find(|(k, _)| k == "name")
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| "Wanderer".to_string());
            let token = query
                .iter()
                .find(|(k, _)| k == "token")
                .map(|(_, v)| v.clone());
            let room = query
                .iter()
                .find(|(k, _)| k == "room")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            if let Ok(client) = NetClient::connect(&url, &name, token, &room) {
                app.net = Some(client);
                app.room_code = if room.is_empty() { None } else { Some(room.clone()) };
                // Surface the room code in the HUD so it can be shared.
                if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                    if let Some(el) = doc.get_element_by_id("hud-room") {
                        let _ = el.set_text_content(Some(&format!("🛡 Room {}", room)));
                        let _ = el.set_attribute("style", "display:inline-block");
                    }
                }
                glog("[net] joined co-op server");
            }
        }

        Ok(app)
    }

    pub fn set_key(&mut self, code: &str, down: bool, repeat: bool) {
        self.key_evt += 1;
        self.key_dbg = code.to_string();
        let mv = match code {
            "KeyW" | "ArrowUp" => Some(0),
            "KeyS" | "ArrowDown" => Some(1),
            "KeyA" | "ArrowLeft" => Some(2),
            "KeyD" | "ArrowRight" => Some(3),
            _ => None,
        };
        if let Some(idx) = mv {
            self.keys[idx] = down;
            return;
        }
        // Shift (hold) raises the player's guard — handled every frame from the
        // key state, so both keydown and keyup must update it.
        if code == "ShiftLeft" || code == "ShiftRight" {
            self.player.blocking = down;
            return;
        }
        if down {
            match code {
                "KeyE" => self.harvest(),
                "KeyF" => self.build(StructureKind::Campfire),
                "KeyV" => self.build(StructureKind::Wall),
                // NOTE: KeyT is drink (see below) — an earlier duplicate arm
                // built Torches here and shadowed it. Torches live in the
                // Q build menu.
                "KeyG" => self.build(StructureKind::Fence),
                "KeyB" => self.build(StructureKind::Bed),
                "KeyN" => self.build(StructureKind::Anvil),
                "KeyH" => self.build(StructureKind::Well),
                "KeyX" => self.build(StructureKind::Spike),
                // U opens the Equipment panel (page shell). Farm plots use this
                // key only while the build menu is active, so the two never
                // fire on the same keypress.
                "KeyU" => {
                    if self.build_mode.is_some() {
                        self.build(StructureKind::FarmPlot);
                    }
                },
                "KeyZ" => self.try_sleep(),
                "KeyP" => {
                    self.player.cycle_weapon();
                    toast(&format!("Equipped {}", self.player.weapon.name()));
                }
                "KeyJ" | "KeyK" => {
                    // OS key-repeat while held must not machine-gun swings;
                    // the hold instead charges a heavy (released on keyup).
                    if repeat {
                        return;
                    }
                    self.charge_start = Some(self.anim_clock);
                    self.attack();
                }
                "KeyC" => {
                    self.net_eat = true;
                    // Cooked meals are eaten first; raw falls back to the old
                    // 34-hunger portion and keeps spoiling in the pack.
                    if self.food.eat(&mut self.player, &mut self.inventory) {
                        play_sfx("eat");
                    } else {
                        toast(&self.food.hint(&self.inventory));
                    }
                }
                "KeyT" => {
                    if self.near_water() {
                        if self.player.drink_water() {
                            play_sfx("drink");
                            toast("Drank water");
                        } else {
                            toast("Already hydrated");
                        }
                    } else {
                        toast("No water nearby — build a Well (H) or find a shore");
                    }
                }
                "KeyR" => {
                    if self.build_mode.is_some() {
                        self.build_rot = (self.build_rot + 1) % 4;
                        toast(&format!("Rotation {}°", self.build_rot as u32 * 90));
                        play_sfx("build");
                    } else if self.use_salve() {
                        play_sfx("salve");
                    }
                }
                "KeyM" => self.craft_weapon(),
                "KeyY" => self.place_block(),
                "KeyO" => self.talk_nearest_npc(),
                // 0 is the documented cook key; L is kept as a legacy alias
                // (the Codex moved to Tab in the first QA round). Both must
                // cook — qa_loop.mjs locks the L binding down.
                "KeyL" | "Digit0" => self.cook(),
                "Enter" => {
                    // OS key-repeat while held must not strobe enter/leave;
                    // a hold is one entry (or one exit), never a lottery.
                    if !repeat {
                        self.toggle_interior();
                    }
                }
                "Space" => {
                    self.dodge();
                    play_sfx("dodge");
                }
                // Build mode: Q toggles it, Esc exits, 1-7 pick a structure.
                "KeyQ" => {
                    self.build_mode =
                        if self.build_mode.is_some() { None } else { Some(StructureKind::Campfire) };
                }
                "Escape" => self.build_mode = None,
                "Digit1" => self.select_build(0),
                "Digit2" => self.select_build(1),
                // Digit 3 belongs to the page shell's 3D / 2.5D renderer
                // toggle. Never silently enter build mode on that keypress.
                // (Fence, the slot-2 buildable, is still selectable by click
                // in the build menu or by its own G hotkey.)
                "Digit4" => self.select_build(3),
                "Digit5" => self.select_build(4),
                "Digit6" => self.select_build(5),
                "Digit7" => self.select_build(6),
                "Digit8" => self.select_build(7),
                "Digit9" => self.select_build(8),
                "Equal" | "NumpadAdd" => {
                    self.zoom = (self.zoom + 0.12).clamp(0.7, 1.6);
                    toast(&format!("Zoom {:.0}%", self.zoom * 100.0));
                }
                "Minus" | "NumpadSubtract" => {
                    self.zoom = (self.zoom - 0.12).clamp(0.7, 1.6);
                    toast(&format!("Zoom {:.0}%", self.zoom * 100.0));
                }
                _ => {}
            }
        } else if code == "KeyJ" || code == "KeyK" {
            // Release after a hold looses the charged heavy finisher.
            if let Some(t0) = self.charge_start.take() {
                let held = self.anim_clock - t0;
                if held >= 0.35 {
                    self.heavy_attack((held - 0.35).min(1.0));
                }
            }
        }
    }

    pub fn zoom_step(&mut self, delta: f32) {
        self.zoom = (self.zoom + delta * 0.12).clamp(0.7, 1.6);
        toast(&format!("Zoom {:.0}%", self.zoom * 100.0));
    }

    /// Set the cursor position in internal canvas pixels (for build ghost).
    pub fn set_mouse(&mut self, x: f32, y: f32) {
        self.mouse_screen = Some((x, y));
    }

    /// Toggle build mode on/off (true = on).
    pub fn set_build_mode(&mut self, on: bool) {
        self.build_mode = if on { Some(StructureKind::Campfire) } else { None };
    }

    /// Virtual-joystick input for touch devices. `(x, y)` is the raw drag offset
    /// in pixels from the stick origin; `(0, 0)` clears analog control so the
    /// WASD keys take over again. The movement code normalizes this to a
    /// direction each tick.
    pub fn set_analog(&mut self, x: f32, y: f32) {
        if x == 0.0 && y == 0.0 {
            self.analog = None;
        } else {
            self.analog = Some((x, y));
        }
    }

    /// Select a buildable structure by its index in `BUILDABLE`.
    pub fn select_build(&mut self, idx: usize) {
        if idx < BUILDABLE.len() {
            self.build_mode = Some(BUILDABLE[idx].0);
        }
    }

    /// Place the currently-selected build structure at the cursor ghost tile.
    pub fn place_selected(&mut self) {
        if let Some(kind) = self.build_mode {
            self.build(kind);
            // Tilling soil reads softer than hammering walls.
            play_sfx(if kind == StructureKind::FarmPlot { "plant" } else { "build" });
        }
    }

    /// True if the player has built an Anvil (required to craft).
    pub fn has_anvil(&self) -> bool {
        self.structures.iter().any(|s| s.kind == StructureKind::Anvil)
    }

    /// True when the player is standing within ~1.5 tiles of an Anvil, so the
    /// crafting-station prompt can be shown.
    pub fn near_anvil(&self) -> bool {
        let (px, py) = (self.player.x, self.player.y);
        self.structures.iter().any(|s| {
            s.kind == StructureKind::Anvil
                && (s.tx as f32 + 0.5 - px).abs() <= 1.5
                && (s.ty as f32 + 0.5 - py).abs() <= 1.5
        })
    }

    /// True when the player is near an Enchanting Table (gem → enchant).
    pub fn near_enchanting_table(&self) -> bool {
        let (px, py) = (self.player.x, self.player.y);
        self.structures.iter().any(|s| {
            s.kind == StructureKind::EnchantingTable
                && (s.tx as f32 + 0.5 - px).abs() <= 1.5
                && (s.ty as f32 + 0.5 - py).abs() <= 1.5
        })
    }

    /// True when the player is standing within ~1.5 tiles of a lit Campfire,
    /// which lets them cook raw food into a hot meal (see `cook`).
    pub fn near_campfire(&self) -> bool {
        let (px, py) = (self.player.x, self.player.y);
        self.structures.iter().any(|s| {
            s.kind == StructureKind::Campfire
                && (s.tx as f32 + 0.5 - px).abs() <= 1.5
                && (s.ty as f32 + 0.5 - py).abs() <= 1.5
        })
    }

    /// Cook at a campfire: two raw portions become one cooked meal. The meal
    /// is stored separately (`FoodSupply::cooked`), never spoils, and restores
    /// much more hunger (+ a little HP/thirst) when eaten with C. Bound to 0.
    pub fn cook(&mut self) {
        if !self.near_campfire() {
            toast("Stand near a campfire to cook");
            return;
        }
        let hint = self.food.hint(&self.inventory);
        if self.food.cook(&mut self.inventory) {
            play_sfx("eat");
            toast(&format!(
                "Cooked a meal ({} raw → 1 cooked, {} hunger +{} HP). {}",
                game::food::COOK_INPUT,
                game::food::COOKED_HUNGER as u32,
                game::food::COOKED_HP as u32,
                hint
            ));
        } else {
            toast(&format!("Need {} raw food to cook. {}", game::food::COOK_INPUT, hint));
        }
    }

    /// Cast or reel at a wadable shoreline. Reeling during the bite window
    /// yields one raw Food; an early/late pull just loses the cast.
    pub fn fish(&mut self) {
        if !self.near_shoreline() {
            toast("Find a sandy shoreline (shallow water) to fish");
            return;
        }
        if self.fishing.bite_open() {
            if self.fishing.reel(&mut self.inventory) {
                play_sfx("pickup");
                toast("Caught a fish! +1 raw food (cook it before it spoils)");
            }
            return;
        }
        if self.fishing.active() {
            toast(self.fishing.hint());
            return;
        }
        self.fishing.cast();
        play_sfx("splash");
        toast("Cast! Press E again when the bobber dips");
    }

    /// Equip an owned weapon by slot index (0 = Fists … 5 = Bow, matching
    /// `Player::cycle_weapon` order). Used by the HUD weapon bar (tap/click to
    /// equip). Returns false for locked or out-of-range slots.
    pub fn equip_weapon_slot(&mut self, idx: usize) -> bool {
        let order = [
            WeaponKind::Fists,
            WeaponKind::Sword,
            WeaponKind::Axe,
            WeaponKind::Spear,
            WeaponKind::Hammer,
            WeaponKind::Bow,
            WeaponKind::Dagger,
            WeaponKind::Crossbow,
            WeaponKind::Mace,
            WeaponKind::Scythe,
        ];
        let Some(kind) = order.get(idx).copied() else {
            return false;
        };
        if !self.player.has_weapon(kind) || self.player.weapon == kind {
            return false;
        }
        self.player.weapon = kind;
        play_sfx("equip");
        toast(&format!(
            "Equipped {} (dmg {} · reach {})",
            kind.name(),
            kind.damage(),
            if kind.ranged() { "ranged".to_string() } else { format!("{:.1}", kind.reach()) }
        ));
        true
    }

    /// Craft the next uncrafted weapon at an anvil: spends its resource cost,
    /// unlocks it, and equips it immediately. Enchanting happens at an
    /// Enchanting Table (spend Gems, +15% dmg per level, cap 5).
    pub fn craft_weapon(&mut self) {
        // --- Enchanting Table path: spend Gems to enchant the equipped weapon ---
        if self.near_enchanting_table() {
            if self.player.weapon == game::weapons::WeaponKind::Fists {
                self.enchant_feedback = "Equip a weapon first to enchant it".into();
                toast(&self.enchant_feedback);
                return;
            }
            if self.player.enchant >= MAX_ENCHANT {
                self.enchant_feedback = "Weapon is already maximally enchanted (★★★★★)".into();
                toast(&self.enchant_feedback);
                return;
            }
            let cost = enchant_cost(self.player.enchant);
            if self.inventory.count(ItemKind::Gem) < cost {
                self.enchant_feedback = format!(
                    "Need {} gems to enchant (have {})",
                    cost,
                    self.inventory.count(ItemKind::Gem)
                );
                toast(&self.enchant_feedback);
                return;
            }
            self.inventory.remove(ItemKind::Gem, cost);
            self.player.enchant += 1;
            play_sfx("craft");
            self.enchant_feedback = format!(
                "Enchanted {}! {}★ (+{}% damage, -{} gems)",
                self.player.weapon.name(),
                self.player.enchant,
                enchant_percent(self.player.enchant),
                cost
            );
            toast(&self.enchant_feedback);
            return;
        }
        // --- Anvil path: forge weapons + Iron Plate ---
        if !self.near_anvil() {
            toast("Stand near an anvil (forge) or enchanting table (enchant)");
            return;
        }
        let order = [
            WeaponKind::Sword,
            WeaponKind::Axe,
            WeaponKind::Dagger,
            WeaponKind::Spear,
            WeaponKind::Hammer,
            WeaponKind::Bow,
            WeaponKind::Crossbow,
            WeaponKind::Scythe,
        ];
        let target = order.iter().find(|&&k| !self.player.has_weapon(k));
        let k = match target {
            Some(&k) => k,
            None => {
                // All weapons forged. Forging Iron Plate next.
                let (w, s, h) = (2u32, 5u32, 3u32);
                if self.inventory.count(ItemKind::Wood) < w
                    || self.inventory.count(ItemKind::Stone) < s
                    || self.inventory.count(ItemKind::Herb) < h
                {
                    toast(&format!(
                        "Need {} wood, {} stone, {} herb for Iron Plate",
                        w, s, h
                    ));
                    return;
                }
                self.inventory.remove(ItemKind::Wood, w);
                self.inventory.remove(ItemKind::Stone, s);
                self.inventory.remove(ItemKind::Herb, h);
                self.craft_armor = 0.25;
                self.crafted_iron = true;
                play_sfx("craft");
                toast("Forged Iron Plate! (-25% damage)");
                return;
            }
        };
        let (w, s, h) = k.craft_cost().unwrap();
        if self.inventory.count(ItemKind::Wood) < w
            || self.inventory.count(ItemKind::Stone) < s
            || self.inventory.count(ItemKind::Herb) < h
        {
            toast(&format!(
                "Need {} wood, {} stone, {} herb for {}",
                w, s, h, k.name()
            ));
            return;
        }
        self.inventory.remove(ItemKind::Wood, w);
        self.inventory.remove(ItemKind::Stone, s);
        self.inventory.remove(ItemKind::Herb, h);
        self.player.equip_weapon(k);
        play_sfx("craft");
        toast(&format!("Forged a {}!", k.name()));
    }

    /// Talk to the nearest townsperson within range: shows their name and a short
    /// line of dialogue (flavor + occasional hints).
    pub fn talk_nearest_npc(&mut self) {
        let mut best: Option<(f32, usize)> = None;
        for (i, n) in self.npcs.iter().enumerate() {
            let dx = n.x - self.player.x;
            let dy = n.y - self.player.y;
            let d2 = dx * dx + dy * dy;
            if d2 < 12.0 {
                if best.map_or(true, |(bd, _)| d2 < bd) {
                    best = Some((d2, i));
                }
            }
        }
        let idx = match best {
            Some((_, i)) => i,
            None => {
                toast("No one nearby to talk to");
                return;
            }
        };
        let seed = ((self.npcs[idx].x * 13.0 + self.npcs[idx].y * 7.0) as u32)
            ^ (idx as u32).wrapping_mul(2654435761);
        // An NPC's home tile is the deterministic village centre from `poi`,
        // so standing is keyed by village rather than by individual villager.
        let village = (
            self.npcs[idx].home.0.floor() as i32,
            self.npcs[idx].home.1.floor() as i32,
        );
        // Level + standing scale the payout; both are plain integers, so the
        // reward is identical for the same save on client and server.
        let standing = self.reputation.standing(village);
        if matches!(self.npcs[idx].kind, NpcKind::Guard | NpcKind::Golem) {
            toast(self.reputation.guard_line_of(village));
        }
        let npc = &mut self.npcs[idx];

        // Fulfill an active quest if the player carries the goods.
        if let Some((item, need, xp, ritem, rcount)) = npc.quest {
            let have = self.inventory.count(item);
            let scaled = scaled_reward(xp, rcount, self.player.level, standing);
            if have >= need {
                self.inventory.remove(item, need);
                self.inventory.add(ritem, scaled.count);
                let lvl_before = self.player.level;
                self.player.add_xp(scaled.xp);
                self.reputation.adjust(village, 5);
                let rep_tier = self.reputation.tier(village).label();
                let reward_name = ritem.name();
                let mut msg = format!(
                    "{}: Quest done! +{}xp, +{} {} · {} standing {}",
                    npc.name, scaled.xp, scaled.count, reward_name, rep_tier, village.0
                );
                if scaled.xp != xp || scaled.count != rcount {
                    msg.push_str(&format!(
                        " (Lv{} / {} rate: was {}xp +{}, now {}xp +{})",
                        self.player.level, rep_tier, xp, rcount, scaled.xp, scaled.count
                    ));
                }
                if self.player.level > lvl_before {
                    play_sfx("levelup");
                    msg.push_str(&format!(" — Level {}!", self.player.level));
                } else {
                    play_sfx("pickup");
                }
                toast(&msg);
                npc.quest = None;
                return;
            }
            toast(&format!(
                "{}: Bring {} {} (you have {}). Reward: {}xp + {} {}",
                npc.name,
                need,
                item.name(),
                have,
                xp,
                rcount,
                ritem.name()
            ));
            return;
        }

        // Merchant trade: offer buy/sell instead of fetch quests.
        if npc.kind == game::npc::NpcKind::Merchant {
            self.buy_from_merchant(village);
            return;
        }

        // Otherwise hand the player a fresh fetch quest (seeded so it's stable
        // for this NPC until fulfilled).
        let pool: &[(ItemKind, u32, u32, ItemKind, u32)] = &[
            (ItemKind::Wood, 5, 15, ItemKind::Food, 3),
            (ItemKind::Stone, 4, 12, ItemKind::Food, 2),
            (ItemKind::Food, 3, 20, ItemKind::Gem, 1),
            (ItemKind::Herb, 3, 18, ItemKind::Food, 2),
            (ItemKind::Gem, 1, 30, ItemKind::Food, 3),
            (ItemKind::Iron, 2, 25, ItemKind::Gem, 1),
            (ItemKind::Gold, 2, 28, ItemKind::Iron, 2),
        ];
        let q = pool[(seed as usize) % pool.len()];
        npc.quest = Some(q);
        let offer = scaled_reward(q.2, q.4, self.player.level, standing);
        toast(&format!(
            "{}: \"Bring me {} {}. I'll pay {}xp and {} {}.\"",
            npc.name,
            q.1,
            q.0.name(),
            offer.xp,
            offer.count,
            q.3.name()
        ));
        play_sfx("pickup");
    }

    /// Merchant trade: try to sell the player's most valuable sellable item for
    /// Gold. Each press sells one item. When nothing is left to sell, the
    /// merchant refuses.
    pub fn buy_from_merchant(&mut self, village: (i32, i32)) {
        // Sell order: most valuable first so the player earns Gold fastest.
        let sell_order = [
            ItemKind::IronPlate,
            ItemKind::Gem,
            ItemKind::Iron,
            ItemKind::Herb,
            ItemKind::Food,
            ItemKind::Wood,
            ItemKind::Stone,
        ];
        let standing = self.reputation.standing(village);
        for &item in &sell_order {
            let price = game::trade::sell_price_with_rep(item, standing);
            if price > 0 && self.inventory.count(item) > 0 {
                self.inventory.remove(item, 1);
                self.inventory.add(ItemKind::Gold, price);
                // Honest trade slowly improves the village's opinion.
                self.reputation.adjust(village, 1);
                play_sfx("pickup");
                toast(&format!(
                    "Sold {} for {} gold · {} standing {}",
                    item.name(),
                    price,
                    self.reputation.tier(village).label(),
                    self.reputation.standing(village)
                ));
                return;
            }
        }
        toast("Merchant: \"Nothing to buy — bring me resources!\"");
    }

    /// Debug/test hook: step into an interior of the given kind directly
    /// (0=House, 1=Cabin, 2=Hut, 3=Inn, 4=Barn, 5=Watchtower, 6=Dungeon)
    /// without walking to one. Plants a temporary neighboring structure so the
    /// exact `toggle_interior` code path runs, then removes it again.
    pub fn debug_enter_interior(&mut self, kind_idx: u8) {
        if self.interior.is_some() {
            self.interior = None;
            return;
        }
        let kind = match kind_idx {
            0 => StructureKind::House,
            1 => StructureKind::Cabin,
            2 => StructureKind::Hut,
            3 => StructureKind::Inn,
            4 => StructureKind::Barn,
            5 => StructureKind::Watchtower,
            _ => StructureKind::Dungeon,
        };
        let (tx, ty) = (self.player.x.floor() as i32, self.player.y.floor() as i32);
        self.structures.push(Structure { tx, ty, kind });
        self.toggle_interior();
        self.structures.pop();
    }

    /// Spike-trap layout lives in `game::dungeon` (shared with the co-op
    /// server's room simulation).
    fn dungeon_hazards(kind: StructureKind, floor: u8) -> Vec<(i32, i32)> {
        game::dungeon::dungeon_hazards(kind, floor)
    }

    /// Drop applied shared-room event ids for one (building, floor), so a
    /// fresh entry replays that room's recent events exactly once.
    fn clear_room_seen(&mut self, bx: i32, by: i32, floor: u8) {
        self.seen_room_events.retain(|(room, _)| *room != (bx, by, floor));
    }

    /// Send a room-space swing to the server (co-op interiors resolve hits
    /// authoritatively; the local swing is FX only — see `melee_indoors`).
    fn send_room_attack(&self, mult: f32) {
        let Some(client) = self.net.as_ref() else {
            return;
        };
        let Some(int) = self.interior.as_ref() else {
            return;
        };
        let (fx, fy) = self.player.facing;
        client.send_msg(&ClientMsg::RoomAttack {
            spot: RoomSpot {
                bx: int.htx,
                by: int.hty,
                floor: int.floor,
                x: int.px,
                y: int.py,
            },
            fx,
            fy,
            mult,
        });
    }

    /// Enter the building the player is standing next to, or leave the current
    /// interior. Bound to Enter.
    pub fn toggle_interior(&mut self) {
        if self.interior.is_some() {
            if let Some(int) = self.interior.as_ref() {
                let (htx, hty, floor) = (int.htx, int.hty, int.floor);
                self.clear_room_seen(htx, hty, floor);
                if let Some(client) = self.net.as_ref() {
                    client.send_msg(&ClientMsg::ExitInterior);
                }
            }
            self.interior = None;
            toast("Left the building");
            return;
        }
        let (px, py) = (self.player.x, self.player.y);
        let mut best: Option<(f32, StructureKind, i32, i32)> = None;
        for s in &self.structures {
            if matches!(
                s.kind,
                StructureKind::House
                    | StructureKind::Cabin
                    | StructureKind::Hut
                    | StructureKind::Inn
                    | StructureKind::Barn
                    | StructureKind::Watchtower
                    | StructureKind::Dungeon
            ) {
                let dx = s.tx as f32 + 0.5 - px;
                let dy = s.ty as f32 + 0.5 - py;
                let d2 = dx * dx + dy * dy;
                if d2 < 16.0 && best.map_or(true, |(bd, _, _, _)| d2 < bd) {
                    best = Some((d2, s.kind, s.tx, s.ty));
                }
            }
        }
        match best {
            Some((_, kind, tx, ty)) => {
                // Pantry/vault rewards are per-building: re-entering a looted
                // house grants nothing (and its vault chest stays taken).
                // Dungeons claim the vault at the back wall, not on entry, so
                // scouting one must NOT mark it looted (else the reward is
                // forfeited without ever touching the chest).
                let is_dungeon = kind == StructureKind::Dungeon;
                let first_visit = if is_dungeon {
                    !self.looted_interiors.contains(&(tx, ty))
                } else {
                    self.looted_interiors.insert((tx, ty))
                };
                let name = match kind {
                    StructureKind::House => "House",
                    StructureKind::Cabin => "Cabin",
                    StructureKind::Hut => "Hut",
                    StructureKind::Inn => "Inn",
                    StructureKind::Barn => "Barn",
                    StructureKind::Watchtower => "Watchtower",
                    _ => "Dungeon",
                };
                // Dungeons: trapped entry hall (floor 1) patrolled by bats;
                // the vault floor (2) is guarded. Hazards per floor; the
                // vault loot is claimed once at the floor-2 back wall.
                let hazards = Self::dungeon_hazards(kind, 1);
                // Per-building interior dimensions match exterior footprint
                // (single source in `game::building` — the co-op server
                // simulates the same rooms).
                let (rw, rh, max_floors) = game::building::interior_dims(kind);
                // Dungeon patrol spawns deterministically per dungeon tile.
                let foes: Vec<Enemy> = if is_dungeon {
                    game::dungeon::dungeon_foes(tx, ty, 1)
                        .into_iter()
                        .map(|(kind, x, y)| {
                            let mut e = Enemy::new(x, y, kind);
                            e.speed_mult =
                                Enemy::speed_scale_for_level(self.player.level);
                            self.discovered.insert(kind);
                            e
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                self.interior = Some(Interior {
                    kind,
                    floor: 1,
                    max_floors,
                    rw,
                    rh,
                    px: 0.0,
                    py: 0.0,
                    bx: self.player.x,
                    by: self.player.y,
                    htx: tx,
                    hty: ty,
                    hazards,
                    loot_taken: !first_visit,
                    foes,
                    stash: std::collections::HashMap::new(),
                });
                play_sfx("door");
                // Interior loot: non-dungeon houses have a one-time pantry reward.
                // In co-op the server pays it once per building (claim event).
                if first_visit && self.net.is_none() {
                    if let Some((loot_kind, loot_n)) = game::building::pantry_loot(kind) {
                        self.inventory.add(loot_kind, loot_n);
                        self.spawn_particles(self.player.x, self.player.y, loot_kind.color(), 8, 2.4, 0.6, 2.5);
                    }
                }
                toast(&format!(
                    "Entered the {}{}{}",
                    name,
                    if max_floors > 1 { " — 2 floors (use the stairs)" } else { "" },
                    if is_dungeon { " — beware the traps!" } else { "" }
                ));
                // Shared room: tell the server (foes + loot come back over
                // the snapshot); drop any stale event ids for this building.
                self.clear_room_seen(tx, ty, 1);
                if let Some(client) = self.net.as_ref() {
                    client.send_msg(&ClientMsg::EnterInterior { tx, ty });
                }
            }
            None => toast("Stand next to a house or dungeon to enter"),
        }
    }

    /// Per-frame logic while inside a building: walk the player around the room,
    /// exit via the door on the ground floor (right edge) and use the stairs
    /// (left edge) to change floors.
    fn update_interior(&mut self, dt: f32) {
        let int = match self.interior.as_mut() {
            Some(i) => i,
            None => return,
        };
        let mut mx = 0.0f32;
        let mut my = 0.0f32;
        if self.keys[0] {
            my -= 1.0;
        }
        if self.keys[1] {
            my += 1.0;
        }
        if self.keys[2] {
            mx -= 1.0;
        }
        if self.keys[3] {
            mx += 1.0;
        }
        let len = (mx * mx + my * my).sqrt();
        if len > 0.0 {
            mx /= len;
            my /= len;
            // Attacks, slash arcs and held-weapon art aim with the facing.
            self.player.facing = (mx, my);
        }
        let sp = player::PLAYER_SPEED * 0.5 * dt;
        let mx2 = (int.rw - 0.5).max(0.5);
        let my2 = (int.rh - 0.5).max(0.5);
        int.px = (int.px + mx * sp).clamp(-mx2, mx2);
        int.py = (int.py + my * sp).clamp(-my2, my2);
        // Door on the right edge -> step out (ground floor only; upstairs,
        // take the stairs down first). Generous vertical tolerance: combat
        // knockback shoves you around the room.
        if (int.px - mx2).abs() < 0.35 && int.py.abs() < 0.8 {
            if int.floor > 1 {
                toast("Take the stairs down first");
            } else {
                self.interior = None;
                toast("Left the building");
                return;
            }
        }
        // Stairs on the left edge -> change floors in either direction.
        if (int.px + mx2).abs() < 0.35 && int.py.abs() < 0.8 {
            let going_up = int.floor < int.max_floors;
            let going_down = !going_up && int.floor > 1;
            if going_up || going_down {
                let from = int.floor;
                if going_up {
                    int.floor += 1;
                } else {
                    int.floor -= 1;
                }
                let fl = int.floor;
                int.px = 0.0;
                int.py = 0.0;
                // Dungeon floors persist per floor: park the departed floor's
                // foes and restore the new floor's (fresh patrol only on
                // first visit). Restocking every hop was an infinite XP farm
                // and healed wounded foes for free.
                if int.kind == StructureKind::Dungeon {
                    let parked = std::mem::take(&mut int.foes);
                    int.stash.insert(from, parked);
                    if let Some(restored) = int.stash.remove(&fl) {
                        int.foes = restored;
                    } else {
                        let (dtx, dty) = (int.bx.floor() as i32, int.by.floor() as i32);
                        let lvl = self.player.level;
                        int.foes = game::dungeon::dungeon_foes(dtx, dty, fl)
                            .into_iter()
                            .map(|(kind, x, y)| {
                                let mut e = Enemy::new(x, y, kind);
                                e.speed_mult = Enemy::speed_scale_for_level(lvl);
                                self.discovered.insert(kind);
                                e
                            })
                            .collect();
                    }
                    int.hazards = Self::dungeon_hazards(int.kind, fl);
                }
                play_sfx("door");
                if going_up {
                    toast(&format!("Climbed to floor {}", int.floor));
                } else {
                    toast(&format!("Went down to floor {}", int.floor));
                }
            }
        }
        // Dungeon hazards: standing on a spike tile deals contact damage.
        // Offline only: in co-op the server stings occupants (client HP is
        // adopted from snapshots, so local damage would be wiped anyway).
        if self.net.is_none() && !int.hazards.is_empty() {
            let tx = int.px.round() as i32;
            let ty = int.py.round() as i32;
            if int.hazards.iter().any(|&(hx, hy)| hx == tx && hy == ty) {
                // Throttled: hurt_timer is refreshed every frame while standing
                // on spikes, so only sting on the vulnerable edge.
                let sting = self.player.hurt_timer <= 0.0;
                self.player.hp = (self.player.hp - 12.0 * dt).max(0.0);
                self.player.hurt_timer = 0.3;
                if sting {
                    play_sfx("spike");
                }
                if self.player.hp <= 0.0 {
                    self.player.alive = false;
                }
            }
        }
        // Vault: reaching the back (north) wall of the vault floor cracks
        // it for the one-time dungeon-grade reward. The chest is drawn at
        // the north wall (bx, by-1.5); the old west-wall trigger shared the
        // stairs zone, so claiming meant threading a 0.15-tile sliver
        // without going back downstairs. Offline only: in co-op the server
        // detects the zone and pays through a claim event.
        if self.net.is_none()
            && int.kind == StructureKind::Dungeon
            && int.floor == 2
            && !int.loot_taken
            && (int.py + my2).abs() < 0.5
            && int.px.abs() < 1.5
        {
            int.loot_taken = true;
            let (dtx, dty) = (int.bx.floor() as i32, int.by.floor() as i32);
            self.looted_interiors.insert((dtx, dty));
            let (kind, n, xp) = game::dungeon::vault_loot(dtx, dty);
            self.inventory.add(kind, n);
            let gained = self.player.add_xp(xp);
            play_sfx("pickup");
            toast(&format!(
                "You cracked the vault! +{} {} and +{xp}xp",
                n,
                kind.name()
            ));
            if gained > 0 {
                play_sfx("levelup");
                toast(&format!("Level up! You are now level {}", self.player.level));
            }
        }
        // Dungeon foes: same chase/windup AI as surface fights, driven in
        // room coordinates. Room walls block pathing; knockback and charges
        // never leave the room. Offline only: in co-op the server simulates
        // the shared roster (foes arrive over the snapshot) and contact
        // damage comes back through HP adoption.
        if self.net.is_none() {
            let ng_plus = self.ng_plus;
            let (rw, rh) = (int.rw, int.rh);
            // Every foe whose windup connects this frame lands (a 4-foe vault
            // guard keeping only the last hit would visibly under-damage).
            let mut contacts: Vec<(f32, f32, f32)> = Vec::new();
            for f in int.foes.iter_mut() {
                f.speed_mult = Enemy::speed_scale_for_level(self.player.level);
                if let Some(dmg) = f.update((int.px, int.py), dt, |tx, ty| {
                    tx.abs() > rw as i32 + 1 || ty.abs() > rh as i32 + 1
                }) {
                    contacts.push((f.x, f.y, dmg));
                }
                f.x = f.x.clamp(-rw + 0.3, rw - 0.3);
                f.y = f.y.clamp(-rh + 0.3, rh - 0.3);
            }
            let mut any_hit = false;
            for (ex, ey, raw) in contacts {
                // No day/night indoors: crafted armor and NG+ still apply, and
                // blocking still parries (inside take_damage).
                let dmg = raw * (1.0 - self.craft_armor) * (1.0 + 0.25 * ng_plus as f32);
                // Player knockback in room coordinates (clamped to the room).
                let dx = int.px - ex;
                let dy = int.py - ey;
                let len = (dx * dx + dy * dy).sqrt().max(0.01);
                int.px = (int.px + dx / len * 0.3).clamp(-mx2, mx2);
                int.py = (int.py + dy / len * 0.3).clamp(-my2, my2);
                self.player.take_damage(dmg);
                if dmg > 0.5 {
                    self.hitstop = 0.06;
                }
                any_hit = true;
                if !self.player.alive {
                    break;
                }
            }
            if any_hit {
                play_sfx("hurt");
                self.hurt_flash = 1.0;
                if !self.player.alive {
                    play_sfx("death");
                }
            }
        } // end offline-only room simulation
        // Indoor upkeep the gated world tick would otherwise do: i-frames
        // decay, stamina regen, swing cooldown + arm pose, hitstop and
        // hurt-flash decay (a frozen cooldown would allow exactly one swing;
        // a frozen hitstop would hang the room). Hunger/thirst stay paused.
        self.player.hurt_timer = (self.player.hurt_timer - dt).max(0.0);
        self.player.stamina = (self.player.stamina + dt * 12.0).min(player::MAX_STAMINA);
        self.swing_cd = (self.swing_cd - dt).max(0.0);
        let cd = self.player.weapon.cooldown().max(0.05);
        self.player.swing_t = if self.swing_cd > 0.0 {
            1.0 - self.swing_cd / cd
        } else {
            0.0
        };
        self.hitstop = (self.hitstop - dt).max(0.0);
        self.hurt_flash = (self.hurt_flash * 0.86).max(0.0);
        // Dying indoors wakes you outside the entrance (same instant
        // respawn as the surface, repositioned to the dungeon door).
        if !self.player.alive {
            let (bx, by) = (int.bx, int.by);
            self.player.respawn();
            self.player.x = bx;
            self.player.y = by;
            self.interior = None;
            toast("You stagger out of the dungeon...");
            return;
        }
    }

    /// Build the sprite list for a building interior: a flat floor diamond, wall
    /// segments around the edges (with a gap for the door and the stairs), plus
    /// furniture and the player. Terrain is suppressed by passing an empty tile
    /// list to `build_tile_mesh` while inside.
    fn interior_sprites(&self, int: &Interior) -> Vec<Sprite> {
        let bx = int.bx;
        let by = int.by;
        let mut v = Vec::new();
        // Per-building floor + wall colours (each interior's material story),
        // plus the hearth-glow tint the room's lamps wash onto the floor.
        // Stone rooms glow cold blue-grey, timber rooms warm amber — the
        // interior light always rhymes with the exterior windows at night.
        let (mut floor_col, wall_col, hearth) = match int.kind {
            StructureKind::House => ([0.45, 0.33, 0.22], [0.58, 0.46, 0.34], [1.0, 0.70, 0.32]),
            StructureKind::Cabin => ([0.30, 0.22, 0.15], [0.37, 0.27, 0.17], [1.0, 0.62, 0.26]),
            StructureKind::Hut => ([0.52, 0.42, 0.26], [0.63, 0.53, 0.33], [1.0, 0.74, 0.38]),
            StructureKind::Inn => ([0.44, 0.32, 0.21], [0.52, 0.40, 0.29], [1.0, 0.66, 0.30]),
            StructureKind::Barn => ([0.42, 0.38, 0.22], [0.50, 0.32, 0.19], [1.0, 0.72, 0.34]),
            StructureKind::Watchtower => ([0.44, 0.44, 0.42], [0.58, 0.55, 0.50], [0.65, 0.78, 0.95]),
            _ => ([0.20, 0.16, 0.15], [0.32, 0.27, 0.31], [0.55, 0.65, 0.95]),
        };
        if int.floor > 1 {
            // Upper floors run cooler/darker so stacked rooms never read as
            // the same room twice.
            floor_col = [floor_col[0] * 0.82, floor_col[1] * 0.82, floor_col[2] * 0.88];
        }
        // Floor: sized to contain the whole wall ring. Wall/furniture offsets
        // are world tiles but iso projection stretches them ((rw+rh) tiles
        // diagonally), so a floor of (rw+0.7)x(rh+0.7) leaves the ring and
        // corner furniture floating on the void.
        let fw = (int.rw + int.rh + 0.8) * 32.0;
        let fh = (int.rh + int.rw + 0.8) * 16.0;
        v.push(
            Sprite::new_center(bx, by, floor_col, fw, fh, 0.0)
                .with_style(SpriteStyle::Floor),
        );
        // Hearth-glow pool at the room's heart: the lamps' warmth washing the
        // boards. Pinned to the room center (not the player) so the glow
        // feels like the room's own light, and it breathes on the same slow
        // cycle as the exterior doorway ember.
        {
            let ember = 0.9 + 0.1 * (self.anim_clock * 1.7).sin();
            let mut glow = Sprite::new_center(bx, by, hearth, fw * 0.45, fh * 0.45, 0.02)
                .with_style(SpriteStyle::Generic);
            glow.alpha = 0.10 * ember;
            v.push(glow);
        }
        // Wall ring: top/bottom segments scale with room width so the fixed
        // ~40px block art always overlaps (a fixed count leaves holes in big
        // rooms that read as missing geometry). Sides keep 7 (their iso step
        // already overlaps); the middle segment is skipped for stairs (left,
        // only when stairs are actually drawn) and the door (right, framed).
        let n = ((int.rw * 2.0 / 0.55).ceil() as i32).max(7);
        // Stairs live on every floor of a multi-floor building (up from the
        // ground floor, back down from above).
        let stairs_here = int.max_floors > 1;
        // Top & bottom edges (solid ring).
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let ox = int.rw * (2.0 * t - 1.0);
            v.push(
                Sprite::new_center(bx + ox, by - int.rh, wall_col, 18.0, 44.0, 0.0)
                    .with_style(SpriteStyle::Wall),
            );
            v.push(
                Sprite::new_center(bx + ox, by + int.rh, wall_col, 18.0, 44.0, 0.0)
                    .with_style(SpriteStyle::Wall),
            );
        }
        // Left & right edges.
        for i in 1..7 {
            let t = i as f32 / 7.0;
            let oy = int.rh * (2.0 * t - 1.0);
            let mid = (t - 0.5).abs() * 7.0 < 1.0;
            if !(mid && stairs_here) {
                v.push(
                    Sprite::new_center(bx - int.rw, by + oy, wall_col, 18.0, 44.0, 0.0)
                        .with_style(SpriteStyle::Wall),
                );
            }
            if !mid {
                v.push(
                    Sprite::new_center(bx + int.rw, by + oy, wall_col, 18.0, 44.0, 0.0)
                        .with_style(SpriteStyle::Wall),
                );
            }
        }
        // Corner posts: the top/bottom and side runs meet at an iso angle
        // that leaves notches — four posts close the ring deterministically.
        for (sx, sy) in [
            (-int.rw, -int.rh),
            (int.rw, -int.rh),
            (-int.rw, int.rh),
            (int.rw, int.rh),
        ] {
            v.push(
                Sprite::new_center(bx + sx, by + sy, wall_col, 18.0, 44.0, 0.0)
                    .with_style(SpriteStyle::Wall),
            );
        }
        // Door opening (right middle): dark threshold + light jamb posts so
        // the gap reads as a door, never a hole in the wall.
        let post_col = [0.65, 0.48, 0.28];
        let gap = int.rh * 2.0 / 7.0 + 0.35;
        v.push(
            Sprite::new_center(bx + int.rw, by, [0.35, 0.26, 0.16], 14.0, 8.0, 0.0)
                .with_style(SpriteStyle::Floor),
        );
        v.push(
            Sprite::new_center(bx + int.rw - 0.4, by - gap, post_col, 5.0, 12.0, 0.0)
                .with_style(SpriteStyle::Generic),
        );
        v.push(
            Sprite::new_center(bx + int.rw - 0.4, by + gap, post_col, 5.0, 12.0, 0.0)
                .with_style(SpriteStyle::Generic),
        );
        // Staircase pathway (left middle) if the building has more floors: a
        // dark stairwell bed with three pale STONE treads and risers reaching
        // toward the room center (clear of the ring silhouette), flanked by
        // tall dark boards. Stone-gray reads constructed against the brown
        // wood room. Walk onto the steps to change floors.
        if stairs_here {
            v.push(
                Sprite::new_center(bx - int.rw, by, [0.55, 0.45, 0.28], 22.0, 24.0, 0.0)
                    .with_style(SpriteStyle::Floor),
            );
            // Dark bed first so pale treads pop at any zoom.
            v.push(
                Sprite::new_center(bx - int.rw + 1.3, by, [0.16, 0.12, 0.09], 19.0, 17.0, 0.0)
                    .with_style(SpriteStyle::Generic),
            );
            // Solid stepped blocks ascending toward the room (NOT flat
            // diamonds — flat reads as floor clutter at game scale, proven
            // across three review rounds). Real block height + top lighting
            // + overlap = unmistakable stairs. Back-to-front for painter
            // order. Stone tint is deliberately non-wood so the flight can't
            // camouflage as ring.
            let stone = [0.70, 0.68, 0.64];
            v.push(
                Sprite::new_center(bx - int.rw + 0.7, by - 0.7, stone, 18.0, 44.0, 0.0)
                    .with_style(SpriteStyle::Wall),
            );
            v.push(
                Sprite::new_center(bx - int.rw + 1.0, by, stone, 18.0, 44.0, 0.0)
                    .with_style(SpriteStyle::Wall),
            );
            v.push(
                Sprite::new_center(bx - int.rw + 1.3, by + 0.7, stone, 18.0, 44.0, 0.0)
                    .with_style(SpriteStyle::Wall),
            );
            // Bright cap on the middle block catches the eye mid-flight.
            v.push(
                Sprite::new_center(bx - int.rw + 1.0, by, [0.88, 0.86, 0.80], 10.0, 5.0, 0.0)
                    .with_style(SpriteStyle::Generic),
            );
            // Tall side boards silhouette the flight against the ring.
            v.push(
                Sprite::new_center(bx - int.rw + 0.3, by - 1.2, [0.22, 0.15, 0.10], 3.0, 19.0, 0.0)
                    .with_style(SpriteStyle::Generic),
            );
            v.push(
                Sprite::new_center(bx - int.rw + 0.3, by + 1.2, [0.22, 0.15, 0.10], 3.0, 19.0, 0.0)
                    .with_style(SpriteStyle::Generic),
            );
            // Dark opening above the top step: stairs must lead somewhere or
            // they read as floor decor. This is the cue that sells "up".
            v.push(
                Sprite::new_center(bx - int.rw + 1.1, by - 1.8, [0.08, 0.07, 0.08], 9.0, 7.0, 0.0)
                    .with_style(SpriteStyle::Generic),
            );
        }
        // Per-building furniture.
        match int.kind {
            StructureKind::House => {
                // Rug under spawn in both rooms.
                v.push(Sprite::new_center(bx, by + 0.2, [0.48, 0.20, 0.14], 80.0, 34.0, 0.0).with_style(SpriteStyle::Generic));
                if int.floor == 1 {
                    // Ground-floor living room: bed on the north wall (clear
                    // of the stair opening), table + stool NE, barrel SE,
                    // lantern SW, shelf S, banner N, planter E.
                    v.push(Sprite::new_center(bx - 0.5, by - 2.2, [0.8, 0.75, 0.6], 18.0, 12.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx + 2.4, by - 1.7, [0.62, 0.48, 0.30], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 2.4, by - 0.6, [0.45, 0.32, 0.18], 10.0, 6.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx + 3.0, by + 2.0, [0.5, 0.4, 0.3], 14.0, 20.0, 0.0).with_style(SpriteStyle::Barrel));
                    v.push(Sprite::new_center(bx - 3.0, by + 2.0, [0.9, 0.8, 0.4], 10.0, 22.0, 0.0).with_style(SpriteStyle::Lantern));
                    v.push(Sprite::new_center(bx - 0.9, by + 2.3, [0.38, 0.26, 0.15], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx - 1.1, by + 2.3, [0.70, 0.55, 0.30], 6.0, 3.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx - 0.6, by + 2.3, [0.60, 0.20, 0.20], 5.0, 3.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx + 1.5, by - 2.5, [0.70, 0.20, 0.20], 12.0, 20.0, 0.0).with_style(SpriteStyle::Banner));
                    v.push(Sprite::new_center(bx + 3.2, by - 0.9, [0.45, 0.30, 0.18], 14.0, 20.0, 0.0).with_style(SpriteStyle::Barrel));
                    v.push(Sprite::new_center(bx + 3.2, by - 0.9, [0.45, 0.62, 0.30], 12.0, 10.0, 0.0).with_style(SpriteStyle::Flower));
                    // Runner rug leading west to the stair landing (kept clear).
                    v.push(Sprite::new_center(bx - 2.2, by, [0.50, 0.22, 0.15], 30.0, 10.0, 0.0).with_style(SpriteStyle::Generic));
                } else {
                    // Upstairs bedroom: double bed, treasure chest, nightstand.
                    v.push(Sprite::new_center(bx - 2.9, by - 1.9, [0.8, 0.75, 0.6], 18.0, 12.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx - 1.9, by - 1.9, [0.8, 0.75, 0.6], 18.0, 12.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx + 2.6, by - 1.9, [0.95, 0.8, 0.3], 16.0, 18.0, 0.0).with_style(SpriteStyle::Chest));
                    v.push(Sprite::new_center(bx + 3.0, by + 2.0, [0.38, 0.26, 0.15], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx - 3.0, by + 2.0, [0.9, 0.8, 0.4], 10.0, 22.0, 0.0).with_style(SpriteStyle::Lantern));
                    v.push(Sprite::new_center(bx + 0.5, by - 2.4, [0.25, 0.35, 0.60], 12.0, 20.0, 0.0).with_style(SpriteStyle::Banner));
                }
            }
            StructureKind::Cabin => {
                // Rustic cabin: fur-throw bed, stone fireback + fire bowl north,
                // L-shaped crate corner SE, banded barrel NE. The fireback
                // breathes ember light onto the boards in front of it, and a
                // soft coal-bed glow sits inside the bowl — the room's warm
                // heart, rhyming with the cabin's lit windows outside.
                v.push(Sprite::new_center(bx, by + 0.2, [0.35, 0.22, 0.14], 60.0, 26.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx - 2.0, by - 1.4, [0.7, 0.6, 0.45], 16.0, 10.0, 0.0).with_style(SpriteStyle::Bed));
                v.push(Sprite::new_center(bx - 2.0, by - 1.4, [0.55, 0.15, 0.12], 14.0, 7.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx + 1.6, by - 1.8, [0.18, 0.17, 0.18], 26.0, 12.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx + 1.6, by - 1.2, [0.85, 0.45, 0.15], 12.0, 18.0, 0.0).with_style(SpriteStyle::Brazier));
                {
                    let ember = 0.85 + 0.15 * (self.anim_clock * 3.1).sin();
                    // Coal-bed glow inside the fire bowl.
                    let mut coals = Sprite::new_center(bx + 1.6, by - 1.2, [1.0, 0.55, 0.18], 7.0, 5.0, 0.02).with_style(SpriteStyle::Generic);
                    coals.alpha = 0.55 * ember + 0.2;
                    v.push(coals);
                    // Fireback wash: ember light pooling on the boards south
                    // of the hearth, breathing with the same ember phase.
                    let mut wash = Sprite::new_center(bx + 1.6, by - 0.55, [1.0, 0.52, 0.20], 22.0, 10.0, 0.02).with_style(SpriteStyle::Generic);
                    wash.alpha = 0.16 * ember + 0.06;
                    v.push(wash);
                }
                v.push(Sprite::new_center(bx + 0.6, by - 1.8, [0.85, 0.75, 0.35], 10.0, 20.0, 0.0).with_style(SpriteStyle::Lantern));
                v.push(Sprite::new_center(bx + 2.2, by + 1.5, [0.45, 0.35, 0.22], 12.0, 18.0, 0.0).with_style(SpriteStyle::Barrel));
                v.push(Sprite::new_center(bx - 2.2, by + 1.5, [0.50, 0.50, 0.52], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                v.push(Sprite::new_center(bx - 1.2, by + 1.5, [0.50, 0.50, 0.52], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                v.push(Sprite::new_center(bx + 2.5, by - 0.5, [0.40, 0.28, 0.16], 7.0, 4.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx + 2.5, by - 0.1, [0.45, 0.32, 0.18], 6.0, 3.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx, by - 2.0, [0.90, 0.45, 0.12], 8.0, 18.0, 0.0).with_style(SpriteStyle::Torch));
            }
            StructureKind::Hut => {
                // Tiny thatched hut: west bed, SW lantern, straw mat + straw
                // pile. Sparse on purpose — primitivism, not emptiness.
                v.push(Sprite::new_center(bx, by + 0.5, [0.40, 0.30, 0.18], 44.0, 18.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx - 1.7, by - 0.9, [0.7, 0.6, 0.45], 14.0, 8.0, 0.0).with_style(SpriteStyle::Bed));
                v.push(Sprite::new_center(bx - 1.5, by + 1.0, [0.85, 0.75, 0.35], 8.0, 18.0, 0.0).with_style(SpriteStyle::Lantern));
                v.push(Sprite::new_center(bx + 1.7, by - 0.6, [0.78, 0.64, 0.30], 10.0, 6.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx + 1.6, by + 0.3, [0.45, 0.30, 0.18], 14.0, 20.0, 0.0).with_style(SpriteStyle::Barrel));
            }
            StructureKind::Inn => {
                v.push(Sprite::new_center(bx, by + 0.6, [0.45, 0.20, 0.16], 95.0, 40.0, 0.0).with_style(SpriteStyle::Generic));
                if int.floor == 1 {
                    // Ground-floor tavern hall: counter row with stools, long
                    // south table, barrels east, shelf with mugs, banner, plant.
                    v.push(Sprite::new_center(bx + 1.8, by - 1.8, [0.40, 0.28, 0.16], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 2.8, by - 1.8, [0.40, 0.28, 0.16], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 3.8, by - 1.8, [0.40, 0.28, 0.16], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 2.3, by - 0.6, [0.45, 0.32, 0.18], 10.0, 6.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx + 3.3, by - 0.6, [0.45, 0.32, 0.18], 10.0, 6.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx - 0.5, by + 1.8, [0.60, 0.45, 0.30], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 0.7, by + 1.8, [0.60, 0.45, 0.30], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 4.0, by + 1.0, [0.5, 0.4, 0.3], 14.0, 20.0, 0.0).with_style(SpriteStyle::Barrel));
                    v.push(Sprite::new_center(bx + 4.0, by + 2.0, [0.5, 0.4, 0.3], 14.0, 20.0, 0.0).with_style(SpriteStyle::Barrel));
                    v.push(Sprite::new_center(bx + 1.0, by - 0.8, [0.9, 0.8, 0.4], 10.0, 22.0, 0.0).with_style(SpriteStyle::Lantern));
                    v.push(Sprite::new_center(bx - 1.5, by + 0.5, [0.9, 0.8, 0.4], 10.0, 22.0, 0.0).with_style(SpriteStyle::Lantern));
                    v.push(Sprite::new_center(bx - 3.0, by - 2.5, [0.38, 0.26, 0.15], 16.0, 18.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx - 3.3, by - 2.5, [0.80, 0.60, 0.30], 3.0, 2.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx - 3.0, by - 2.5, [0.80, 0.60, 0.30], 3.0, 2.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx - 2.7, by - 2.5, [0.80, 0.60, 0.30], 3.0, 2.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx - 0.5, by - 2.8, [0.70, 0.20, 0.20], 12.0, 20.0, 0.0).with_style(SpriteStyle::Banner));
                    v.push(Sprite::new_center(bx - 4.0, by + 2.2, [0.45, 0.30, 0.18], 14.0, 20.0, 0.0).with_style(SpriteStyle::Barrel));
                    v.push(Sprite::new_center(bx - 4.0, by + 2.2, [0.45, 0.62, 0.30], 12.0, 10.0, 0.0).with_style(SpriteStyle::Flower));
                } else {
                    // Upstairs guest floor: three corner beds with nightstands.
                    v.push(Sprite::new_center(bx - 3.6, by - 2.4, [0.8, 0.75, 0.6], 18.0, 12.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx - 3.6, by + 2.4, [0.8, 0.75, 0.6], 18.0, 12.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx + 3.6, by - 2.4, [0.8, 0.75, 0.6], 18.0, 12.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx - 2.6, by - 2.4, [0.38, 0.26, 0.15], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx - 2.6, by + 2.4, [0.38, 0.26, 0.15], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 2.6, by - 2.4, [0.38, 0.26, 0.15], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 2.5, by + 1.5, [0.9, 0.8, 0.4], 10.0, 22.0, 0.0).with_style(SpriteStyle::Lantern));
                    v.push(Sprite::new_center(bx - 0.5, by - 2.8, [0.25, 0.35, 0.60], 12.0, 20.0, 0.0).with_style(SpriteStyle::Banner));
                }
            }
            StructureKind::Barn => {
                // Farm barn: hay-bale pile west, trough row with hay north,
                // crates south, barrels east, lantern near the troughs. The
                // loft overhead throws cool rafter shadows across the north
                // floor, so the tall barn volume reads from inside.
                v.push(Sprite::new_center(bx - 4.3, by - 1.8, [0.72, 0.60, 0.30], 20.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                v.push(Sprite::new_center(bx - 3.1, by - 1.8, [0.72, 0.60, 0.30], 20.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                v.push(Sprite::new_center(bx - 3.7, by - 1.0, [0.72, 0.60, 0.30], 20.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                // Loft shadows: three soft rafter bands striping the north
                // floor under the hayloft. Cool and faint — shade, not decor.
                // Kept clear of the trough row (by - 2.0) so shadows fall on
                // open boards, never on furniture.
                for ox in [-2.6, -0.4, 1.8] {
                    let mut shade = Sprite::new_center(bx + ox, by - 1.15, [0.16, 0.14, 0.12], 15.0, 6.0, 0.02).with_style(SpriteStyle::Generic);
                    shade.alpha = 0.20;
                    v.push(shade);
                }
                v.push(Sprite::new_center(bx - 0.5, by - 2.0, [0.40, 0.30, 0.18], 18.0, 22.0, 0.0).with_style(SpriteStyle::Barrel));
                v.push(Sprite::new_center(bx - 0.5, by - 2.0, [0.75, 0.62, 0.30], 8.0, 4.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx + 0.9, by - 2.0, [0.40, 0.30, 0.18], 18.0, 22.0, 0.0).with_style(SpriteStyle::Barrel));
                v.push(Sprite::new_center(bx + 0.9, by - 2.0, [0.75, 0.62, 0.30], 8.0, 4.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx - 0.5, by + 1.8, [0.6, 0.5, 0.3], 24.0, 14.0, 0.0).with_style(SpriteStyle::Crate));
                v.push(Sprite::new_center(bx + 0.7, by + 1.8, [0.6, 0.5, 0.3], 24.0, 14.0, 0.0).with_style(SpriteStyle::Crate));
                v.push(Sprite::new_center(bx + 4.0, by + 1.0, [0.45, 0.35, 0.22], 18.0, 22.0, 0.0).with_style(SpriteStyle::Barrel));
                v.push(Sprite::new_center(bx + 4.0, by + 2.0, [0.45, 0.35, 0.22], 18.0, 22.0, 0.0).with_style(SpriteStyle::Barrel));
                v.push(Sprite::new_center(bx + 0.2, by - 1.0, [0.85, 0.75, 0.35], 10.0, 22.0, 0.0).with_style(SpriteStyle::Lantern));
                v.push(Sprite::new_center(bx - 4.0, by + 1.6, [0.30, 0.30, 0.34], 14.0, 18.0, 0.0).with_style(SpriteStyle::Anvil));
                v.push(Sprite::new_center(bx + 1.5, by + 0.5, [0.75, 0.62, 0.30], 7.0, 4.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx - 1.5, by + 0.8, [0.75, 0.62, 0.30], 7.0, 4.0, 0.0).with_style(SpriteStyle::Generic));
            }
            StructureKind::Watchtower => {
                v.push(Sprite::new_center(bx, by + 0.3, [0.40, 0.40, 0.42], 40.0, 18.0, 0.0).with_style(SpriteStyle::Generic));
                if int.floor == 1 {
                    // Guardroom: weapon rack with sconces on the EAST wall
                    // (west landing stays clear for the stairs), supply crate,
                    // cot south, sandbag corners.
                    v.push(Sprite::new_center(bx + 1.2, by - 1.0, [0.35, 0.25, 0.15], 14.0, 20.0, 0.0).with_style(SpriteStyle::Barrel));
                    v.push(Sprite::new_center(bx + 1.5, by - 1.5, [0.90, 0.45, 0.12], 8.0, 18.0, 0.0).with_style(SpriteStyle::Torch));
                    v.push(Sprite::new_center(bx + 1.5, by + 0.0, [0.90, 0.45, 0.12], 8.0, 18.0, 0.0).with_style(SpriteStyle::Torch));
                    v.push(Sprite::new_center(bx + 1.0, by - 2.6, [0.6, 0.45, 0.3], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx + 0.7, by + 2.4, [0.7, 0.6, 0.45], 14.0, 8.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx - 1.2, by + 3.0, [0.60, 0.52, 0.36], 12.0, 7.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx + 1.2, by + 3.0, [0.60, 0.52, 0.36], 12.0, 7.0, 0.0).with_style(SpriteStyle::Generic));
                } else {
                    // Lookout: signal-fire brazier, bedroll, crate, sandbags.
                    v.push(Sprite::new_center(bx, by - 1.0, [0.85, 0.45, 0.15], 12.0, 18.0, 0.0).with_style(SpriteStyle::Brazier));
                    v.push(Sprite::new_center(bx + 0.7, by + 2.4, [0.7, 0.6, 0.45], 14.0, 8.0, 0.0).with_style(SpriteStyle::Bed));
                    v.push(Sprite::new_center(bx + 1.0, by - 2.6, [0.6, 0.45, 0.3], 14.0, 16.0, 0.0).with_style(SpriteStyle::Crate));
                    v.push(Sprite::new_center(bx - 1.2, by + 3.0, [0.60, 0.52, 0.36], 12.0, 7.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx + 1.2, by + 3.0, [0.60, 0.52, 0.36], 12.0, 7.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx - 0.5, by - 3.2, [0.25, 0.35, 0.60], 12.0, 20.0, 0.0).with_style(SpriteStyle::Banner));
                }
            }
            _ => {
                // Dungeon: altar slab with the vault chest (vault floor only),
                // iron spike traps, bone piles, cold-blue sconce, portcullis
                // door, red cracks, rubble. The vault breathes cold light:
                // the sconce and the sealed chest pool moon-blue on the slab,
                // draining away once the vault is claimed.
                if int.floor == 2 {
                    v.push(Sprite::new_center(bx, by - 1.5, [0.32, 0.29, 0.34], 30.0, 18.0, 0.0).with_style(SpriteStyle::Generic));
                    if !int.loot_taken {
                        let shimmer = 0.85 + 0.15 * (self.anim_clock * 2.2).sin();
                        let mut pool = Sprite::new_center(bx, by - 1.1, [0.45, 0.62, 0.90], 30.0, 12.0, 0.02).with_style(SpriteStyle::Generic);
                        pool.alpha = 0.13 * shimmer + 0.05;
                        v.push(pool);
                    }
                }
                for &(hx, hy) in &int.hazards {
                    v.push(Sprite::new_center(bx + hx as f32, by + hy as f32, [0.10, 0.09, 0.10], 16.0, 6.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx + hx as f32, by + hy as f32, [0.40, 0.40, 0.46], 12.0, 14.0, 0.0).with_style(SpriteStyle::Spike));
                }
                if !int.loot_taken && int.floor == 2 {
                    v.push(Sprite::new_center(bx, by - 1.5, [1.0, 0.85, 0.40], 32.0, 14.0, 0.0).with_style(SpriteStyle::Generic));
                    v.push(Sprite::new_center(bx, by - 1.5, [0.95, 0.8, 0.3], 16.0, 18.0, 0.0).with_style(SpriteStyle::Chest));
                    // Sealed-chest gleam: a cold pinpoint on the gold bands so
                    // the unclaimed vault draws the eye across the room.
                    let mut gleam = Sprite::new_center(bx, by - 1.5, [0.75, 0.88, 1.0], 8.0, 6.0, 0.03).with_style(SpriteStyle::Generic);
                    gleam.alpha = 0.5;
                    v.push(gleam);
                }
                v.push(Sprite::new_center(bx - 2.1, by + 1.4, [0.86, 0.82, 0.70], 12.0, 10.0, 0.0).with_style(SpriteStyle::BonePile));
                v.push(Sprite::new_center(bx + 2.1, by + 1.4, [0.86, 0.82, 0.70], 12.0, 10.0, 0.0).with_style(SpriteStyle::BonePile));
                v.push(Sprite::new_center(bx + 2.2, by - 1.6, [0.50, 0.70, 1.00], 10.0, 22.0, 0.0).with_style(SpriteStyle::Lantern));
                v.push(Sprite::new_center(bx - 1.0, by + 0.8, [0.60, 0.15, 0.15], 8.0, 2.5, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx + 1.2, by - 0.6, [0.60, 0.15, 0.15], 8.0, 2.5, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx + 1.8, by + 1.8, [0.40, 0.40, 0.44], 10.0, 5.0, 0.0).with_style(SpriteStyle::Generic));
                v.push(Sprite::new_center(bx - 1.8, by + 0.2, [0.40, 0.40, 0.44], 10.0, 5.0, 0.0).with_style(SpriteStyle::Generic));
                // Portcullis bars over the door gap (bright steel) + lintel.
                for oy in [-0.5, 0.0, 0.5] {
                    v.push(Sprite::new_center(bx + int.rw, by + oy, [0.55, 0.57, 0.62], 3.0, 11.0, 0.0).with_style(SpriteStyle::Generic));
                }
                v.push(Sprite::new_center(bx + int.rw, by, [0.35, 0.33, 0.36], 10.0, 2.5, 0.0).with_style(SpriteStyle::Generic));
            }
        }
        // Dungeon patrol: foes in room coordinates with the same styles,
        // walk cycles and hit-flash as surface fights.
        for f in &int.foes {
            let mut sp = f.kind.sprite(bx + f.x, by + f.y, 1.0, f.facing);
            sp.walk = match f.state {
                AiState::Idle => 0.15,
                AiState::Attack => 0.12,
                AiState::Flee => 1.0,
                _ => 0.9,
            };
            sp.flash = f.flash;
            sp.attack = if f.windup > 0.0 {
                telegraph_progress(f.windup)
            } else {
                0.0
            };
            v.push(sp);
        }
        // Player (sits on the floor — no lift).
        v.push(
            Sprite::new_center(bx + int.px, by + int.py, [0.45, 0.55, 0.85], 16.0, 22.0, 0.0)
                .with_style(SpriteStyle::Humanoid),
        );
        v
    }

    /// True when the player is next to a Well (or shoreline) to drink from.
    /// Never indoors (you can't reach the world water from inside).
    pub fn near_water(&mut self) -> bool {
        if self.interior.is_some() {
            return false;
        }
        let (px, py) = (self.player.x, self.player.y);
        if self.structures.iter().any(|s| {
            s.kind == StructureKind::Well
                && (s.tx as f32 + 0.5 - px).abs() <= 1.6
                && (s.ty as f32 + 0.5 - py).abs() <= 1.6
        }) {
            return true;
        }
        // Standing on a shoreline (shallow/water edge) also lets you drink.
        let tx = px.floor() as i32;
        let ty = py.floor() as i32;
        tile_at(&self.world, &mut self.chunks, tx, ty).wadable()
    }

    /// True when the player stands in wadable shallows touching open water —
    /// the same shoreline the drinking check uses, but excluding wells. This
    /// is the only spot where a line can be cast.
    pub fn near_shoreline(&mut self) -> bool {
        if self.interior.is_some() {
            return false;
        }
        let tx = self.player.x.floor() as i32;
        let ty = self.player.y.floor() as i32;
        if !self.etile(tx, ty).wadable() {
            return false;
        }
        [(tx + 1, ty), (tx - 1, ty), (tx, ty + 1), (tx, ty - 1)]
            .iter()
            .any(|(x, y)| {
                matches!(
                    self.etile(*x, *y),
                    TileKind::Water | TileKind::DeepWater
                )
            })
    }

    /// Craft recipe `idx` at an Anvil. Returns false if no anvil, unaffordable,
    /// or out of range.
    /// Craft and equip an armour piece (game/src/equipment.rs owns the
    /// recipes and slot rules). Requires an anvil like other crafting.
    pub fn forge_armor_piece(&mut self, kind: u8) -> bool {
        if !self.has_anvil() {
            return false;
        }
        let Some(k) = game::equipment::ArmorKind::from_u8(kind) else {
            return false;
        };
        self.player.craft_armor(k, &mut self.inventory)
    }

    /// Repair a worn equipped piece at an anvil (iron/gold bill).
    pub fn repair_armor_piece(&mut self, kind: u8) -> bool {
        if !self.has_anvil() {
            toast("Stand near an anvil to repair armour");
            return false;
        }
        let Some(k) = game::equipment::ArmorKind::from_u8(kind) else {
            return false;
        };
        if self.player.repair_armor(k, &mut self.inventory) {
            play_sfx("craft");
            toast(&format!("{} repaired to full at the anvil", k.name()));
            true
        } else {
            toast(&format!("Cannot repair {} — check condition and iron/gold", k.name()));
            false
        }
    }

    /// Compact armour summary for the equipment (U) panel. Each equipped
    /// piece carries its condition percentage; the tail holds total def/ins.
    /// Format: "Helmet:Iron Helm 92%, Armor:-|def 18%|ins 8%".
    pub fn armor_status(&self) -> String {
        use game::equipment::SLOT_NAMES;
        let mut parts = Vec::with_capacity(4);
        for (i, slot) in self.player.equipment.slots.iter().enumerate() {
            parts.push(match slot {
                Some(k) => format!(
                    "{}:{} {}%",
                    SLOT_NAMES[i],
                    k.name(),
                    (self.player.equipment.condition(i) * 100.0).round() as u32
                ),
                None => format!("{}:-", SLOT_NAMES[i]),
            });
        }
        format!(
            "{}\nDef {}% · Ins {}%",
            parts.join("\n"),
            (self.player.equipment.total_defense() * 100.0).round() as u32,
            (self.player.equipment.insulation() * 100.0).round() as u32
        )
    }

    /// Enchanting Table HUD data: level, exact next-level gem cost and the
    /// current damage bonus. Also returns the last success/failure message so
    /// the page can show feedback without guessing from inventory changes.
    pub fn enchant_status(&self) -> String {
        let level = self.player.enchant.min(MAX_ENCHANT);
        let cost = enchant_cost(level);
        let gems = self.inventory.count(ItemKind::Gem);
        let stars = "★".repeat(level as usize);
        let empty = "☆".repeat((MAX_ENCHANT - level) as usize);
        format!(
            "{} {}{} | level {}/{} | +{}% dmg | next {} gems (have {}) | {}",
            self.player.weapon.name(),
            stars,
            empty,
            level,
            MAX_ENCHANT,
            enchant_percent(level),
            cost,
            gems,
            if self.enchant_feedback.is_empty() {
                if self.near_enchanting_table() { "press M to enchant" } else { "stand at an Enchanting Table" }
            } else {
                self.enchant_feedback.as_str()
            }
        )
    }

    pub fn craft(&mut self, idx: usize) -> bool {
        if !self.has_anvil() {
            return false;
        }
        let &(_, cost) = match CRAFT_RECIPES.get(idx) {
            Some(r) => r,
            None => return false,
        };
        if !cost.iter().all(|(k, n)| self.inventory.count(*k) >= *n) {
            return false;
        }
        for (k, n) in cost {
            self.inventory.remove(*k, *n);
        }
        match idx {
            0 => self.craft_harvest = (self.craft_harvest + 1).min(3),
            1 => {
                self.craft_armor = (self.craft_armor + 0.15).min(0.6);
                self.crafted_iron = true;
            }
            2 => self.salves += 3,
            3 => self.inventory.add(ItemKind::Food, 2),
            4 => {
                // Fortified Walls: instant 3 walls around player.
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1)] {
                    let tx = self.player.x.floor() as i32 + dx;
                    let ty = self.player.y.floor() as i32 + dy;
                    if self.can_place(StructureKind::Wall, tx, ty) {
                        self.structures.push(Structure { tx, ty, kind: StructureKind::Wall });
                    }
                }
            }
            5 => {
                let tx = self.player.x.floor() as i32;
                let ty = self.player.y.floor() as i32 + 1;
                if self.can_place(StructureKind::Brazier, tx, ty) {
                    self.structures.push(Structure { tx, ty, kind: StructureKind::Brazier });
                } else {
                    self.inventory.add(ItemKind::Wood, 2);
                }
            }
            6 => {
                let tx = self.player.x.floor() as i32;
                let ty = self.player.y.floor() as i32;
                if self.can_place(StructureKind::Banner, tx, ty) {
                    self.structures.push(Structure { tx, ty, kind: StructureKind::Banner });
                } else {
                    self.inventory.add(ItemKind::Wood, 2);
                }
            }
            7 => self.forge_tool(game::tools::ToolKind::StoneAxe),
            8 => self.forge_tool(game::tools::ToolKind::StonePick),
            9 => self.forge_tool(game::tools::ToolKind::IronAxe),
            10 => self.forge_tool(game::tools::ToolKind::IronPick),
            11 => self.sound_horn(),
            _ => {}
        }
        play_sfx("craft");
        true
    }

    /// Sound the Challenge Horn (crafted at an anvil): the next unrecovered
    /// Crown Fragment guardian hunts you down wherever you stand — the
    /// builder's path to bosses, no exploration required. With all five
    /// fragments in hand, a brutal elite answers instead (endless challenge).
    fn sound_horn(&mut self) {
        if self.interior.is_some() {
            toast("Sound it under the open sky — not indoors");
            return;
        }
        // Co-op: the server answers (snapshots would wipe a local spawn).
        if let Some(client) = self.net.as_ref() {
            client.send_msg(&ClientMsg::SoundHorn);
            play_sfx("roar");
            toast("You sound the horn — something stirs in the wilds!");
            return;
        }
        let kind = next_fragment_boss(self.fragments).unwrap_or(EnemyKind::Brute);
        let elite = if next_fragment_boss(self.fragments).is_some() {
            1.0
        } else {
            3.0
        };
        let ang = (self.anim_clock * 2.3 + self.player.x * 0.7).fract() * std::f32::consts::TAU;
        let dist = 14.0 + (self.anim_clock * 5.1).fract() * 6.0;
        let tx = (self.player.x + ang.cos() * dist).floor() as i32;
        let ty = (self.player.y + ang.sin() * dist).floor() as i32;
        if !self.etile(tx, ty).walkable() {
            toast("The horn echoes unanswered — no ground for a challenger");
            return;
        }
        self.enemies.spawn_elite(kind, tx as f32 + 0.5, ty as f32 + 0.5, elite);
        play_sfx("roar");
        toast(&format!("You sound the horn — the {} answers!", kind.name()));
    }

    /// Forge a work tool at the anvil. Re-forging a worn tool repairs it
    /// to full (the cost is the repair bill).
    fn forge_tool(&mut self, t: game::tools::ToolKind) {
        let fresh = !self.player.has_tool(t);
        self.player.unlock_tool(t);
        play_sfx("craft");
        toast(&format!(
            "{} {}! (E hits {}x, {} uses)",
            if fresh { "Forged" } else { "Repaired" },
            t.name(),
            t.power(),
            t.max_hp()
        ));
    }

    /// Consume a healing salve (R key): restores 40 HP if one is held.
    pub fn use_salve(&mut self) -> bool {
        let max_hp = self.player.max_hp();
        if self.salves == 0 || self.player.hp >= max_hp {
            return false;
        }
        self.salves -= 1;
        self.player.hp = (self.player.hp + 40.0).min(max_hp);
        true
    }

    /// Trigger a dodge roll (Space): a brief speed burst with i-frames.
    pub fn dodge(&mut self) {
        if !self.player.alive {
            return;
        }
        self.net_dodge = true;
        let dir = if let Some((ax, ay)) = self.analog {
            let len = (ax * ax + ay * ay).sqrt();
            if len < 1e-4 {
                (0.0, 0.0)
            } else {
                (ax / len, ay / len)
            }
        } else {
            player::input_dir(self.keys[0], self.keys[1], self.keys[2], self.keys[3])
        };
        self.player.try_dodge(dir);
    }

    /// Spawn `count` particles bursting from `(x, y)` in a ring, tinted `color`.
    fn spawn_particles(
        &mut self,
        x: f32,
        y: f32,
        color: [f32; 3],
        count: u32,
        speed: f32,
        life: f32,
        size: f32,
    ) {
        let base = (x * 12.9898 + y * 78.233).fract().abs() * std::f32::consts::TAU;
        for i in 0..count {
            let ang = base + (i as f32 / count.max(1) as f32) * std::f32::consts::TAU;
            let jitter = (x * 3.1 + y * 1.7 + i as f32 * 0.37).fract().abs();
            let sp = speed * (0.45 + 0.55 * jitter);
            self.particles.push(Particle {
                x,
                y,
                vx: ang.cos() * sp,
                vy: ang.sin() * sp,
                life,
                max_life: life,
                size,
                color,
            });
        }
    }

    /// Attack with the equipped weapon. Melee weapons swing (hits everything in
    /// reach); ranged weapons loose an arrow instead (crossbows fire piercing
    /// bolts). Honors the weapon's cooldown so heavier weapons swing slower.
    /// Attacking mid-dodge-roll performs a dashing strike (+2 reach, x1.2).
    /// Strikes from behind the victim's facing earn the backstab bonus.
    pub fn attack(&mut self) {
        // Indoors: melee (or a ranged complaint) against room foes.
        if self.interior.is_some() {
            self.melee_indoors(1.0, false);
            return;
        }
        if self.swing_cd > 0.0 {
            return;
        }
        let w = self.player.weapon;
        self.swing_cd = w.cooldown();
        // Dodge-strike: lunging out of a roll extends the blow.
        let dashing = self.player.dodge_timer > 0.0;
        if w.ranged() {
            self.net_shoot = true;
            if !self.player.spend_stamina(4.0) {
                return;
            }
            self.debug_shots += 1;
            if w.piercing() {
                let a = Arrow::bolt(self.player.x, self.player.y, self.player.facing.0, self.player.facing.1, self.player.weapon_damage());
                self.arrows.push(a);
            } else {
                let mut a = Arrow::new(self.player.x, self.player.y, self.player.facing.0, self.player.facing.1);
                a.damage = self.player.weapon_damage();
                self.arrows.push(a);
            }
            play_sfx("shoot");
            // small recoil puff
            let (fx, fy) = self.player.facing;
            let flen = (fx * fx + fy * fy).sqrt().max(0.01);
            let cx = self.player.x + fx / flen * 0.6;
            let cy = self.player.y + fy / flen * 0.6;
            self.spawn_particles(cx, cy, [1.0, 0.95, 0.6], 3, 26.0, 0.15, 2.0);
        } else {
            self.net_atk = true;
            if !self.player.spend_stamina(6.0) {
                return;
            }
            play_sfx("swing");
            self.debug_attacks += 1;
            let reach = w.reach() + if dashing { 2.0 } else { 0.0 };
            let dash_mult = if dashing { 1.2 } else { 1.0 };
            let mut hits = swing_hits(&self.player, self.enemies.enemies_mut(), reach);
            self.debug_swing_hits += hits.len() as u32;
            let mut sparks = Vec::new();
            let mut stabbed = false;
            let mut leeched = 0.0;
            for e in &mut hits {
                // Weak-point bonus: the Bestiary tells you which weapon a foe fears.
                // Backstab bonus: striking from behind the victim's facing.
                let bs = game::combat::backstab_mult(
                    (self.player.x, self.player.y),
                    (e.x, e.y),
                    e.facing,
                    w,
                );
                stabbed |= bs > 1.0;
                let dmg = self.player.weapon_damage() * e.kind.weakness_to(w) * bs * dash_mult;
                // Tag the victim: only player-earned kills pay XP/quests.
                e.tagged = true;
                e.take_damage(dmg);
                leeched += dmg;
                // Knock the struck enemy back along the player->enemy vector.
                let dx = e.x - self.player.x;
                let dy = e.y - self.player.y;
                let len = (dx * dx + dy * dy).sqrt().max(0.01);
                e.x += dx / len * 0.35;
                e.y += dy / len * 0.35;
                // Hammer stagger: heavy hit stuns briefly.
                if w == WeaponKind::Hammer {
                    e.flash = 1.0;
                    e.windup = e.windup.max(0.55);
                }
                sparks.push((e.x, e.y, bs));
            }
            if !hits.is_empty() {
                play_sfx("hit");
                self.hitstop = 0.06;
            }
            drop(hits);
            // Scythe reaps life: a quarter of the dealt damage returns as HP.
            if w == WeaponKind::Scythe && leeched > 0.0 && self.player.alive {
                let max_hp = self.player.max_hp();
                self.player.hp = (self.player.hp + leeched * 0.25).min(max_hp);
                self.spawn_particles(self.player.x, self.player.y, [0.45, 0.95, 0.45], 6, 30.0, 0.4, 2.4);
            }
            let tint = w.color();
            let spark = [
                (tint[0] * 0.5 + 0.5).min(1.0),
                (tint[1] * 0.5 + 0.5).min(1.0),
                (tint[2] * 0.5 + 0.5).min(1.0),
            ];
            // Backstabs burst gold so the positioning payoff reads instantly.
            for (x, y, bs) in sparks {
                self.spawn_particles(x, y, spark, 7, 55.0, 0.35, 3.5);
                if bs > 1.0 {
                    self.spawn_particles(x, y, [1.0, 0.85, 0.3], 5, 40.0, 0.3, 2.5);
                }
            }
            if stabbed {
                play_sfx("chime");
            }
            // Per-weapon sweep: each weapon reads differently — quick light
            // weapons flick a fast thin arc, heavy ones a slow wide shockwave.
            // (count, speed, life, size) tuned per kind.
            let (n, spd, life, size) = match w {
                WeaponKind::Fists => (4, 45.0, 0.15, 2.0),
                WeaponKind::Sword => (8, 70.0, 0.22, 2.2),
                WeaponKind::Axe => (5, 45.0, 0.30, 3.6),
                WeaponKind::Dagger => (12, 85.0, 0.16, 1.6),
                WeaponKind::Spear => (4, 60.0, 0.20, 2.0),
                WeaponKind::Hammer => (10, 35.0, 0.45, 4.5),
                WeaponKind::Mace => (7, 42.0, 0.32, 4.0),
                WeaponKind::Scythe => (6, 55.0, 0.30, 3.2),
                WeaponKind::Bow => (3, 30.0, 0.15, 2.0),
                WeaponKind::Crossbow => (3, 30.0, 0.15, 2.0),
            };
            let (fx, fy) = self.player.facing;
            let flen = (fx * fx + fy * fy).sqrt().max(0.01);
            let cx = self.player.x + fx / flen * reach * 0.5;
            let cy = self.player.y + fy / flen * reach * 0.5;
            self.spawn_particles(cx, cy, tint, n, spd, life, size);
            self.sweep_dead();
        }
    }

    /// Charged heavy finisher, loosed on J/K release after a hold. Melee only:
    /// damage scales 1.5x-2.5x with charge, reach stretches, victims stagger,
    /// and the impact stops the world briefly. Costs extra stamina.
    pub fn heavy_attack(&mut self, charge: f32) {
        // Indoors: heavy finisher against room foes (ranged still refused).
        if self.interior.is_some() {
            self.melee_indoors(1.5 + charge.clamp(0.0, 1.0), true);
            return;
        }
        let w = self.player.weapon;
        if w.ranged() {
            return;
        }
        if !self.player.spend_stamina(10.0) {
            return;
        }
        // Cancel a tap-swing's cooldown so the finisher always lands.
        self.swing_cd = w.cooldown() + 0.2;
        self.net_atk = true;
        let mult = 1.5 + charge.clamp(0.0, 1.0);
        let reach = w.reach() * 1.2;
        play_sfx("heavy");
        self.debug_attacks += 1;
            let mut hits = swing_hits(&self.player, self.enemies.enemies_mut(), reach);
            self.debug_swing_hits += hits.len() as u32;
            let mut leeched = 0.0;
            for e in &mut hits {
            let bs = game::combat::backstab_mult(
                (self.player.x, self.player.y),
                (e.x, e.y),
                e.facing,
                w,
            );
            e.tagged = true;
            let dmg = self.player.weapon_damage() * mult * bs;
            e.take_damage(dmg);
            leeched += dmg;
            let dx = e.x - self.player.x;
            let dy = e.y - self.player.y;
            let len = (dx * dx + dy * dy).sqrt().max(0.01);
            e.x += dx / len * 0.6;
            e.y += dy / len * 0.6;
            // Heavies stagger any victim, interrupting wind-ups.
            e.flash = 1.0;
            e.windup = e.windup.max(0.45);
        }
        if !hits.is_empty() {
            play_sfx("hit");
            self.hitstop = 0.12;
            self.shake = (self.shake + 0.6).min(1.5);
        }
        drop(hits);
        if w == WeaponKind::Scythe && leeched > 0.0 && self.player.alive {
            let max_hp = self.player.max_hp();
            self.player.hp = (self.player.hp + leeched * 0.25).min(max_hp);
            self.spawn_particles(self.player.x, self.player.y, [0.45, 0.95, 0.45], 6, 30.0, 0.4, 2.4);
        }
        let (fx, fy) = self.player.facing;
        let flen = (fx * fx + fy * fy).sqrt().max(0.01);
        self.spawn_particles(
            self.player.x + fx / flen * reach * 0.5,
            self.player.y + fy / flen * reach * 0.5,
            w.color(),
            14,
            50.0,
            0.4,
            4.0,
        );
        self.sweep_dead();
    }

    /// Melee swing inside a building: same damage formula as surface swings
    /// (weak points, backstabs, hammer stagger) against room-coordinate foes.
    /// Ranged weapons cannot fire indoors. `mult` scales heavy finishers.
    fn melee_indoors(&mut self, mult: f32, heavy: bool) {
        let w = self.player.weapon;
        if w.ranged() {
            toast("No room to shoot indoors — get close!");
            return;
        }
        if self.swing_cd > 0.0 {
            return;
        }
        self.swing_cd = if heavy { w.cooldown() + 0.2 } else { w.cooldown() };
        if !self.player.spend_stamina(if heavy { 10.0 } else { 6.0 }) {
            return;
        }
        if heavy {
            play_sfx("heavy");
        } else {
            play_sfx("swing");
        }
        self.debug_attacks += 1;
        let reach = if heavy { w.reach() * 1.2 } else { w.reach() };
        if self.net.is_some() {
            // Server-authoritative room: the swing above was FX + stamina;
            // hits, kills, drops and lifesteal resolve on the server and
            // come back as room events (see `net_sync`).
            self.send_room_attack(mult);
            return;
        }
        let int = match self.interior.as_mut() {
            Some(i) => i,
            None => return,
        };
        let (px, py) = (int.px, int.py);
        let mut sparks = Vec::new();
        let mut stabbed = false;
        let mut hits = 0u32;
        let mut leeched = 0.0;
        for f in int.foes.iter_mut() {
            let dx = f.x - px;
            let dy = f.y - py;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > reach || dist < 0.001 {
                continue;
            }
            hits += 1;
            let bs = game::combat::backstab_mult((px, py), (f.x, f.y), f.facing, w);
            stabbed |= bs > 1.0;
            let dmg = self.player.weapon_damage() * f.kind.weakness_to(w) * bs * mult;
            f.tagged = true;
            f.take_damage(dmg);
            leeched += dmg;
            let kb = if heavy { 0.6 } else { 0.35 };
            let len = dist.max(0.01);
            f.x = (f.x + dx / len * kb).clamp(-int.rw + 0.3, int.rw - 0.3);
            f.y = (f.y + dy / len * kb).clamp(-int.rh + 0.3, int.rh - 0.3);
            if heavy || w == WeaponKind::Hammer {
                f.flash = 1.0;
                f.windup = f.windup.max(if heavy { 0.45 } else { 0.55 });
            }
            sparks.push((f.x, f.y, bs));
        }
        self.debug_swing_hits += hits;
        if hits > 0 {
            play_sfx("hit");
            self.hitstop = if heavy { 0.12 } else { 0.06 };
            if heavy {
                self.shake = (self.shake + 0.6).min(1.5);
            }
        }
        let tint = w.color();
        let spark = [
            (tint[0] * 0.5 + 0.5).min(1.0),
            (tint[1] * 0.5 + 0.5).min(1.0),
            (tint[2] * 0.5 + 0.5).min(1.0),
        ];
        // Sparks land in world space at the room anchor so they draw inside.
        if self.interior.is_some() {
            let (bx, by, px, py) = match self.interior.as_ref() {
                Some(i) => (i.bx, i.by, i.px, i.py),
                None => return,
            };
            for (x, y, bs) in sparks {
                self.spawn_particles(bx + x, by + y, spark, 7, 55.0, 0.35, 3.5);
                if bs > 1.0 {
                    self.spawn_particles(bx + x, by + y, [1.0, 0.85, 0.3], 5, 40.0, 0.3, 2.5);
                }
            }
            if stabbed {
                play_sfx("chime");
            }
            if w == WeaponKind::Scythe && leeched > 0.0 && self.player.alive {
                let max_hp = self.player.max_hp();
                self.player.hp = (self.player.hp + leeched * 0.25).min(max_hp);
                self.spawn_particles(bx + px, by + py, [0.45, 0.95, 0.45], 6, 30.0, 0.4, 2.4);
            }
        }
        self.sweep_dead_indoors();
    }

    /// Clear slain room foes: death sfx + puff, drops straight to inventory
    /// (no ground system indoors) + XP. Always player-earned indoors.
    /// Offline only: in co-op the server removes foes and pays kills/drops
    /// through room events (see `net_sync`).
    fn sweep_dead_indoors(&mut self) {
        if self.net.is_some() {
            return;
        }
        let dead: Vec<(EnemyKind, f32, f32, Vec<ItemKind>, u32)> = {
            let int = match self.interior.as_mut() {
                Some(i) => i,
                None => return,
            };
            int.foes
                .iter()
                .filter(|f| !f.alive())
                .map(|f| (f.kind, f.x, f.y, f.drops(), f.kind.xp()))
                .collect()
        };
        if dead.is_empty() {
            return;
        }
        let (bx, by) = match self.interior.as_ref() {
            Some(i) => (i.bx, i.by),
            None => return,
        };
        let mut xp = 0u32;
        let mut gains: Vec<String> = Vec::new();
        for (kind, fx, fy, items, xp_each) in &dead {
            play_sfx("enemydie");
            self.spawn_particles(bx + fx, by + fy, [1.0, 0.85, 0.4], 6, 38.0, 0.28, 3.0);
            xp += *xp_each;
            gains.push(format!("Slew {}", kind.name()));
            for it in items {
                self.inventory.add(*it, 1);
                gains.push(format!("+1 {}", it.name()));
            }
            // Weapon drops mirror the surface (roll_drop_with): no ground
            // system indoors, so finds go straight to the rack.
            let roll = (((fx * 53.0 + fy * 31.0 + self.debug_attacks as f32 * 7.0)
                as i32) as u32)
                % 100;
            if let Some(wk) = game::weapons::WeaponKind::roll_drop_with(roll) {
                if !self.player.has_weapon(wk) {
                    self.player.equip_weapon(wk);
                    gains.push(format!("Found {}!", wk.name()));
                    play_sfx("pickup");
                }
            }
        }
        let gained = self.player.add_xp(xp);
        toast(&format!("{} (+{xp}xp)", gains.join(", ")));
        if gained > 0 {
            play_sfx("levelup");
            toast(&format!("Level up! You are now level {}", self.player.level));
        }
        if let Some(int) = self.interior.as_mut() {
            int.foes.retain(|f| f.alive());
        }
    }

    /// Recompute the HUD compass target: the nearest still-hostile Crown
    /// Fragment guardian, else the altar once all five are in hand, else the
    /// general direction of the next fragment's biome. Throttled to ~1 Hz.
    fn update_objective(&mut self, dt: f32) {
        if self.ending.is_some() {
            self.objective = None;
            return;
        }
        self.obj_timer -= dt;
        if self.obj_timer > 0.0 {
            return;
        }
        self.obj_timer = 1.0;

        // 1) a fragment guardian that is currently alive takes priority
        let mut best: Option<(f32, (f32, f32))> = None;
        for e in self.enemies.enemies() {
            if e.kind.fragment_bit().is_some() && e.alive() {
                let d = (e.x - self.player.x).hypot(e.y - self.player.y);
                if best.map_or(true, |(bd, _)| d < bd) {
                    best = Some((d, (e.x, e.y)));
                }
            }
        }
        if let Some((_, p)) = best {
            self.objective = Some(p);
            return;
        }
        // 2) once all five are recovered, point home to the reforging altar
        if self.fragments == 0b11111 {
            if let Some((ax, ay)) = self.altar_tile {
                self.objective = Some((ax as f32 + 0.5, ay as f32 + 0.5));
            }
            return;
        }
        // 3) otherwise aim toward the next fragment's biome (sampled ring scan)
        if let Some(k) = next_fragment_boss(self.fragments) {
            if let Some(t) = self.biome_center(k.fragment_bit().unwrap()) {
                self.objective = Some(t);
                return;
            }
        }
        self.objective = None;
    }

    /// Find a tile of the given fragment's home biome by sampling outward rings
    /// from the player (cheap: a handful of probes per ring, capped radius).
    fn biome_center(&mut self, bit: u8) -> Option<(f32, f32)> {
        // Frost Golem roams Snow and Tundra alike: probe Snow first, then
        // Tundra, so tundra-heavy worlds don't mis-point into the distance.
        let kinds: &[TileKind] = match bit {
            0 => &[TileKind::Forest],
            1 => &[TileKind::Desert],
            2 => &[TileKind::Snow, TileKind::Tundra],
            3 => &[TileKind::Swamp],
            4 => &[TileKind::Water],
            _ => return None,
        };
        let px = self.player.x;
        let py = self.player.y;
        for tk in kinds {
            for r in (8..400).step_by(4) {
                for (dx, dy) in [
                    (r, 0),
                    (-r, 0),
                    (0, r),
                    (0, -r),
                    (r, r),
                    (r, -r),
                    (-r, r),
                    (-r, -r),
                ] {
                    let x = px + dx as f32;
                    let y = py + dy as f32;
                    if tile_at(&self.world, &mut self.chunks, x.floor() as i32, y.floor() as i32)
                        == *tk
                    {
                        return Some((x, y));
                    }
                }
            }
        }
        None
    }

    /// Resolve kills: drop loot and start respawn timers.
    fn sweep_dead(&mut self) {
        let drops: Vec<((i32, i32), f32, f32, EnemyKind, bool, Vec<ItemKind>, f32)> = self
            .enemies
            .iter_mut_with_key()
            .filter(|(_, e)| !e.alive())
            .map(|((tx, ty), e)| ((tx, ty), e.x, e.y, e.kind, e.tagged, e.drops(), e.elite))
            .collect();
        for ((tx, ty), ex, ey, kind, tagged, items, elite) in drops {
            play_sfx("enemydie");
            // Death puff: a quick scatter of loot-colored sparks so kills read
            // clearly. Raiders (the nocturnal raiders) burst red, with a second
            // gold "loot scatter" ring to suggest items flying out of a fallen foe.
            if matches!(kind, EnemyKind::Raider) {
                self.spawn_particles(ex, ey, [0.85, 0.2, 0.18], 10, 44.0, 0.32, 3.2);
            } else {
                self.spawn_particles(ex, ey, [1.0, 0.85, 0.4], 6, 38.0, 0.28, 3.0);
            }
            self.spawn_particles(ex, ey, [1.0, 0.9, 0.55], 5, 22.0, 0.45, 2.5);
            // Drop loot on the ground at the enemy's position; the player walks
            // over it to collect (see collect_loot). Spread multiple drops in a
            // small ring so they don't perfectly overlap.
            let n = items.len().max(1) as f32;
            for (i, it) in items.iter().enumerate() {
                let ang = (i as f32 / n) * std::f32::consts::TAU;
                self.loot.push(LootDrop {
                    kind: *it,
                    x: ex + ang.cos() * 0.25,
                    y: ey + ang.sin() * 0.25,
                    count: 1,
                    ttl: 60.0,
                    phase: (ex + ey).fract().abs() * std::f32::consts::TAU,
                });
            }
            match kind {
                EnemyKind::Slime => {
                    if tagged {
                        self.slimes_killed += 1;
                    }
                }
                EnemyKind::Boss => {
                    if tagged {
                        self.boss_killed += 1;
                        play_sfx("victory");
                    }
                }
                EnemyKind::Colossus => {
                    if tagged {
                        self.colossus_killed += 1;
                        play_sfx("victory");
                    }
                }
                _ => {}
            }
            // Crown Fragment guardians each guard one of the five fragments. On
            // defeat, record which fragment was recovered (idempotent) and surface
            // a line of the lost empire's lore — player-earned kills only, so
            // guard/turret kills can't progress the campaign while idle.
            if tagged {
                if let Some(bit) = kind.fragment_bit() {
                    if self.fragments & (1 << bit) == 0 {
                        self.fragments |= 1 << bit;
                        let got = self.fragments.count_ones();
                        play_sfx("victory");
                        toast(&format!(
                            "Crown Fragment recovered! ({}/5) — {}",
                            got,
                            fragment_lore(bit)
                        ));
                    }
                }
                // Defending a hamlet raises that village's standing. Turret,
                // guard and trap kills are untagged and pay no reputation.
                self.reputation.credit_defense(
                    ex,
                    ey,
                    &self.villages,
                    if kind.is_boss() { 2 } else { 1 },
                );
                // Experience + level-up for the player (elite enemies pay out more).
                let lvl_before = self.player.level;
                self.player.add_xp((kind.xp() as f32 * elite) as u32);
                if self.player.level > lvl_before {
                    play_sfx("levelup");
                    toast(&format!("Level up! You are now level {}", self.player.level));
                }
                // Occasional weapon drop: a findable weapon on the ground. Heavier
                // weapons are rarer (handled in roll_drop_with).
                let roll = (((ex * 53.0 + ey * 31.0 + self.debug_attacks as f32 * 7.0) as i32) as u32) % 100;
                if let Some(wk) = game::weapons::WeaponKind::roll_drop_with(roll) {
                    self.weapon_loot.push(WeaponDrop {
                        kind: wk,
                        x: ex,
                        y: ey,
                        ttl: 90.0,
                        phase: (ex + ey).fract().abs() * std::f32::consts::TAU,
                    });
                }
            }
            // bosses never respawn; slimes return after 15s
            let respawn = if matches!(kind, EnemyKind::Boss | EnemyKind::Colossus) { f32::MAX } else { 15.0 };
            self.enemies.kill(tx, ty, respawn);
        }
    }

    /// Auto-collect nearby ground loot and expire old drops.
    fn collect_loot(&mut self, dt: f32) {
        let px = self.player.x;
        let py = self.player.y;
        let mut i = 0;
        while i < self.loot.len() {
            let l = &mut self.loot[i];
            l.ttl -= dt;
            l.phase += dt * 3.0;
            if l.ttl <= 0.0 {
                self.loot.remove(i);
                continue;
            }
            let dx = l.x - px;
            let dy = l.y - py;
            if dx * dx + dy * dy < 1.1 * 1.1 {
                self.inventory.add(l.kind, l.count);
                play_sfx("pickup");
                self.loot.remove(i);
                continue;
            }
            i += 1;
        }
        // Weapons lying on the ground: bob, expire, and get equipped on contact.
        let px = self.player.x;
        let py = self.player.y;
        let mut j = 0;
        while j < self.weapon_loot.len() {
            let w = &mut self.weapon_loot[j];
            w.ttl -= dt;
            w.phase += dt * 3.0;
            if w.ttl <= 0.0 {
                self.weapon_loot.remove(j);
                continue;
            }
            let dx = w.x - px;
            let dy = w.y - py;
            if dx * dx + dy * dy < 1.1 * 1.1 {
                let k = w.kind;
                self.player.equip_weapon(k);
                toast(&format!("Found {}!", k.name()));
                play_sfx("pickup");
                self.weapon_loot.remove(j);
                continue;
            }
            j += 1;
        }
    }

    /// Begin the portal trip to the town: start the loading overlay; actual
    /// teleport + (first-time) build animation happen when the timer elapses.
    fn use_portal(&mut self) {
        if self.town_transition > 0.0 {
            return;
        }
        if self.towns.is_empty() {
            return;
        }
        self.town_transition = TOWN_LOAD_TIME;
        play_sfx("door");
        toast("The portal hums — travelling to the city…");
    }

    /// True if `(tx, ty)` lies within the walled town's footprint (so its
    /// buildings can be gated by the build-in animation).
    fn is_town_tile(&self, tx: i32, ty: i32) -> bool {
        self.towns
            .iter()
            .any(|&(cx, cy, _)| (tx - cx).abs() <= 14 && (ty - cy).abs() <= 14)
    }

    fn harvest(&mut self) {
        self.net_harvest = true;
        // Village portal: standing on the gate and pressing E whisks you to the
        // walled town, playing a "the city is being built" animation on arrival.
        if let Some((px, py)) = self.portal {
            let d = (self.player.x - px).hypot(self.player.y - py);
            if d < 1.8 {
                self.use_portal();
                return;
            }
        }
        // Fast travel: standing on a settlement signpost cycles to the next
        // settlement (villages + towns together), so you can traverse the world
        // without walking the long distances.
        let ptx = self.player.x.floor() as i32;
        let pty = self.player.y.floor() as i32;
        let dests: Vec<(i32, i32, String)> = self
            .villages
            .iter()
            .cloned()
            .chain(self.towns.iter().cloned())
            .collect();
        if let Some(idx) = dests.iter().position(|(x, y, _)| *x == ptx && *y == pty) {
            let nxt = dests[(idx + 1) % dests.len()].clone();
            self.player.x = nxt.0 as f32 + 0.5;
            self.player.y = nxt.1 as f32 + 0.5;
            self.spawn_point = (self.player.x, self.player.y);
            self.interior = None;
            toast(&format!("Fast-travelled to {}", nxt.2));
            play_sfx("door");
            return;
        }
        // Reforge at the altar when all five Crown Fragments are in hand: this
        // arms the choice; the HUD shows Reign/Shatter and forwards the pick to
        // reforge().
        if self.ending.is_none() {
            if let Some((ax, ay)) = self.altar_tile {
                let d = (self.player.x - (ax as f32 + 0.5))
                    .abs()
                    .max((self.player.y - (ay as f32 + 0.5)).abs());
                if d <= CHEST_RANGE {
                    if self.fragments == 0b11111 {
                        self.ending_pending = true;
                        return;
                    } else if !self.altar_hinted {
                        let left = 5 - self.fragments.count_ones();
                        toast(&format!(
                            "The altar is cold. {left} Crown Fragment{} still lost to the world.",
                            if left == 1 { "" } else { "s" }
                        ));
                        self.altar_hinted = true;
                    }
                }
            }
        }
        if self.open_nearest_chest() {
            return;
        }
        // Harvest a ready farm plot if standing next to one.
        for s in self.structures.iter() {
            if s.kind == StructureKind::FarmPlot {
                let d = (self.player.x - (s.tx as f32 + 0.5))
                    .abs()
                    .max((self.player.y - (s.ty as f32 + 0.5)).abs());
                if d <= CHEST_RANGE {
                    let cd = self.farm_cd.entry((s.tx, s.ty)).or_insert(0.0);
                    if *cd <= 0.0 {
                        self.inventory.add(ItemKind::Food, 2);
                        play_sfx("harvest");
                        *cd = 30.0;
                        return;
                    }
                }
            }
        }
        if let Some((tx, ty, kind)) = self.nearest_resource() {
            // Wobble the struck node so every chop lands visually (decays in
            // `update`; render-side only, so co-op stays server-authoritative).
            self.node_shake.insert((tx, ty), 1.0);
            // Work tools bite deeper: axes fell wood faster, picks crack rock
            // (1 chop by hand, 2 with stone, 3 with iron).
            let power = self.player.chop_power(kind);
            let tool = self.player.work_tool(kind);
            for _ in 0..power {
                if let Some(item) = self.nodes.chop(tx, ty, kind) {
                    play_sfx("harvest");
                    // Bigger feedback: screen shake, chunky particles, and a flash.
                    self.shake = (self.shake + 0.45).min(1.2);
                    let (lx, ly) = (tx as f32 + 0.5, ty as f32 + 0.5);
                    let col = match item {
                        ItemKind::Wood => [0.42, 0.28, 0.16],
                        ItemKind::Stone => [0.65, 0.65, 0.68],
                        _ => item.color(),
                    };
                    self.spawn_particles(lx, ly, col, 10, 3.2, 0.55, 3.0);
                    self.spawn_particles(lx, ly, [1.0, 0.95, 0.6], 5, 2.0, 0.4, 2.2);
                    // Honed Tools (crafted at an Anvil) yield bonus resources. Drop
                    // the yield as ground loot (collected on proximity) rather than
                    // crediting inventory directly, so harvesting reads like looting.
                    let n = 1 + self.craft_harvest;
                    self.loot.push(LootDrop {
                        kind: item,
                        x: lx,
                        y: ly,
                        count: n,
                        ttl: 60.0,
                        phase: (lx + ly).fract().abs() * std::f32::consts::TAU,
                    });
                } else {
                    break;
                }
            }
            if let Some(t) = tool {
                if !self.player.wear_tool(t) {
                    play_sfx("hit");
                    toast(&format!("Your {} broke!", t.name()));
                }
            }
        } else if self.near_shoreline() {
            // Shoreline interaction reuses E: cast, then reel on the bite.
            self.fish();
        } else {
            // Nothing to harvest: break ground instead (the Minecraft E).
            self.try_dig();
        }
    }

    /// Dig with bare hands: break a nearby Stone tile (or old blockwork)
    /// into dug earth, dropping its stone as ground loot. Quarrying is how
    /// blockwork gets built — stone is the earth you moved.
    fn try_dig(&mut self) {
        if self.net.is_some() {
            toast("Digging is single-player for now");
            return;
        }
        let r = HARVEST_RANGE.ceil() as i32;
        let (px, py) = (self.player.x, self.player.y);
        let mut best: Option<(f32, i32, i32, game::world::TileKind)> = None;
        for ty in py.floor() as i32 - r..=py.floor() as i32 + r {
            for tx in px.floor() as i32 - r..=px.floor() as i32 + r {
                let tile = self.etile(tx, ty);
                if !matches!(
                    tile,
                    game::world::TileKind::Stone | game::world::TileKind::Built
                ) {
                    continue;
                }
                // Don't undermine buildings.
                if self.structures.iter().any(|s| s.tx == tx && s.ty == ty) {
                    continue;
                }
                let d = (px - (tx as f32 + 0.5))
                    .abs()
                    .max((py - (ty as f32 + 0.5)).abs());
                if d <= HARVEST_RANGE && best.map_or(true, |b| d < b.0) {
                    best = Some((d, tx, ty, tile));
                }
            }
        }
        // Nothing diggable near: E stays silent rather than nagging.
        let Some((_, tx, ty, tile)) = best else { return };
        self.edits.insert((tx, ty), game::world::TileKind::Dug);
        // Picks multiply the quarry take (hands 2, stone 3, iron 4);
        // recycling old blockwork refunds a single stone.
        let refund = if tile == game::world::TileKind::Built {
            1
        } else {
            2 + self.player.dig_bonus()
        };
        let (lx, ly) = (tx as f32 + 0.5, ty as f32 + 0.5);
        self.loot.push(LootDrop {
            kind: ItemKind::Stone,
            x: lx,
            y: ly,
            count: refund,
            ttl: 60.0,
            phase: (lx + ly).fract().abs() * std::f32::consts::TAU,
        });
        play_sfx("harvest");
        self.shake = (self.shake + 0.3).min(1.2);
        self.spawn_particles(lx, ly, [0.50, 0.44, 0.38], 8, 3.0, 0.5, 2.5);
        if let Some(t) = self.player.dig_tool() {
            if !self.player.wear_tool(t) {
                play_sfx("hit");
                toast(&format!("Your {} broke!", t.name()));
            }
        }
    }

    /// Pack a stone block on the faced tile (Y, 2 stone). Blockwork walls
    /// like a wall everywhere pathing, spawning and rendering look.
    fn place_block(&mut self) {
        if self.net.is_some() {
            toast("Building blockwork is single-player for now");
            return;
        }
        let (fx, fy) = self.player.facing;
        let fl = (fx * fx + fy * fy).sqrt();
        let (fx, fy) = if fl < 1e-4 { (0.0, 1.0) } else { (fx / fl, fy / fl) };
        let tx = (self.player.x + fx).floor() as i32;
        let ty = (self.player.y + fy).floor() as i32;
        if tx == self.player.x.floor() as i32 && ty == self.player.y.floor() as i32 {
            toast("Step forward — no room to pack a block underfoot");
            return;
        }
        let base = tile_at(&self.world, &mut self.chunks, tx, ty);
        if !base.walkable() {
            toast("Need solid ground to build on");
            return;
        }
        if self.etile(tx, ty) == game::world::TileKind::Built {
            return; // already blockwork: stay quiet
        }
        if self.structures.iter().any(|s| s.tx == tx && s.ty == ty) {
            toast("Something is already built there");
            return;
        }
        if resource_on(tx, ty, base).is_some() && !self.nodes.is_depleted(tx, ty) {
            toast("Clear the growth first (E to harvest)");
            return;
        }
        if self.inventory.count(ItemKind::Stone) < 2 {
            toast("Need 2 stone to pack a block");
            return;
        }
        self.inventory.remove(ItemKind::Stone, 2);
        self.edits.insert((tx, ty), game::world::TileKind::Built);
        play_sfx("build");
        self.spawn_particles(tx as f32 + 0.5, ty as f32 + 0.5, [0.60, 0.58, 0.55], 8, 3.0, 0.5, 2.5);
    }

    /// Open a closed chest within reach: adds its loot once. Returns true
    /// if a chest was opened.
    fn open_nearest_chest(&mut self) -> bool {
        let mut best: Option<(f32, i32, i32)> = None;
        for s in &self.structures {
            if !s.kind.is_chest() || self.opened_chests.contains(&(s.tx, s.ty)) {
                continue;
            }
            let d = (self.player.x - (s.tx as f32 + 0.5))
                .abs()
                .max((self.player.y - (s.ty as f32 + 0.5)).abs());
            if d <= CHEST_RANGE && best.map_or(true, |b| d < b.0) {
                best = Some((d, s.tx, s.ty));
            }
        }
        if let Some((_, tx, ty)) = best {
            self.opened_chests.insert((tx, ty));
            play_sfx("chest");
            self.inventory.add(ItemKind::Food, 2);
            self.inventory.add(ItemKind::Wood, 2);
            self.inventory.add(ItemKind::Stone, 1);
            // Chests often hide a weapon to find (and equip).
            let roll = ((tx as u32 * 31 + ty as u32 * 17) % 100) as u32;
            if let Some(wk) = game::weapons::WeaponKind::roll_drop_with(roll) {
                self.player.equip_weapon(wk);
                toast(&format!("Chest contained a {}!", wk.name()));
            }
            true
        } else {
            false
        }
    }

    /// Can a structure of `kind` be placed on tile `(tx, ty)` right now?
    fn can_place(&mut self, kind: StructureKind, tx: i32, ty: i32) -> bool {
        if self.structures.iter().any(|s| s.tx == tx && s.ty == ty) {
            return false;
        }
        let tile = self.etile(tx, ty);
        if !tile.walkable() {
            return false;
        }
        if resource_on(tx, ty, tile).is_some() && !self.nodes.is_depleted(tx, ty) {
            return false;
        }
        if kind.cost().iter().any(|(item, n)| self.inventory.count(*item) < *n) {
            return false;
        }
        true
    }

    /// Place `kind` at `(tx, ty)` if it is a legal spot (pays the cost).
    /// Terraria room rule: a claimed house (bed + light nearby, see
    /// `game::building::house_claimed`) attracts a merchant settler — one per
    /// house, up to a cap. Called after every successful placement so any
    /// completion order (bed first or light first) works.
    fn maybe_house_merchant(&mut self) {
        const MAX_HOUSED: usize = 3;
        if self.housed.len() >= MAX_HOUSED {
            return;
        }
        let mut fresh = Vec::new();
        for s in &self.structures {
            let house_name = match s.kind {
                StructureKind::House => Some("House"),
                StructureKind::Cabin => Some("Cabin"),
                StructureKind::Hut => Some("Hut"),
                StructureKind::Inn => Some("Inn"),
                StructureKind::Barn => Some("Barn"),
                StructureKind::Watchtower => Some("Watchtower"),
                _ => None,
            };
            let Some(name) = house_name else { continue };
            if self.housed.contains(&(s.tx, s.ty)) {
                continue;
            }
            if game::building::house_claimed(&self.structures, s.tx, s.ty) {
                fresh.push((s.tx, s.ty, name));
                if self.housed.len() + fresh.len() >= MAX_HOUSED {
                    break;
                }
            }
        }
        for (tx, ty, name) in fresh {
            self.housed.insert((tx, ty));
            const NAMES: &[&str] = &["Bram", "Sella", "Odo", "Mira", "Tobin", "Wren"];
            let nm = NAMES[tx.wrapping_mul(31).wrapping_add(ty.wrapping_mul(17)).unsigned_abs() as usize % NAMES.len()];
            let home = (tx as f32 + 0.5, ty as f32 + 0.5);
            self.npcs.push(Npc::new(
                game::npc::NpcKind::Merchant,
                home.0,
                home.1,
                format!("{nm} the Settler"),
                home,
            ));
            play_sfx("door");
            toast(&format!("A merchant moves into your {name}! (O to trade)"));
        }
    }

    fn place(&mut self, kind: StructureKind, tx: i32, ty: i32) {
        if !self.can_place(kind, tx, ty) {
            // A build hotkey that just returns reads as a broken control.
            // Name the failed precondition so the player can act on it.
            let tile = self.etile(tx, ty);
            let reason = if self.structures.iter().any(|s| s.tx == tx && s.ty == ty) {
                "the tile is occupied"
            } else if !tile.walkable() {
                "the ground is blocked"
            } else if resource_on(tx, ty, tile).is_some() && !self.nodes.is_depleted(tx, ty) {
                "a resource is in the way"
            } else {
                "not enough resources"
            };
            toast(&format!("Can't place {:?} — {}", kind, reason));
            return;
        }
        match try_build(kind, tx, ty, &mut self.inventory) {
            Ok(s) => {
                self.structures.push(s);
                self.maybe_house_merchant();
            }
            Err(item) => toast(&format!("Can't place {:?} — need more {}", kind, item.name())),
        }
    }

    /// Build a structure. In build mode the placement target is the hovered
    /// ghost tile (mouse); otherwise the structure is dropped on the player's
    /// own tile (the original hotkey behaviour).
    fn build(&mut self, kind: StructureKind) {
        // Tech tree: advanced structures require prerequisites so progression
        // has a shape. Anvil unlocks support/turret tech; forging iron at the
        // anvil (any weapon/plate) unlocks the Turret specifically.
        if matches!(kind, StructureKind::HealingTotem | StructureKind::Turret) && !self.has_anvil() {
            toast("Build an Anvil before advanced structures");
            return;
        }
        if kind == StructureKind::Turret && !self.crafted_iron {
            toast("Forge iron at an anvil first (craft any weapon/plate)");
            return;
        }
        // Latch a networked build intent (server validates range + cost).
        let (bk, btx, bty) = if let Some((gk, gx, gy, valid)) = self.build_ghost {
            if gk == kind && valid {
                (kind, gx, gy)
            } else {
                (kind, self.player.x.floor() as i32, self.player.y.floor() as i32)
            }
        } else {
            (kind, self.player.x.floor() as i32, self.player.y.floor() as i32)
        };
        self.net_build = Some((bk, btx, bty));
        if let Some((gk, gx, gy, valid)) = self.build_ghost {
            if gk == kind {
                if valid {
                    self.place(kind, gx, gy);
                }
                return;
            }
        }
        let tx = self.player.x.floor() as i32;
        let ty = self.player.y.floor() as i32;
        self.place(kind, tx, ty);
    }

    /// Bed furniture in reach, returned as the world-space home tile a sleep
    /// should set as respawn. Inside a room the bed is drawn at the top-left;
    /// outdoors it is the placed `StructureKind::Bed`.
    fn bed_respawn_point(&self) -> Option<(f32, f32)> {
        if let Some(int) = &self.interior {
            let bedx = int.bx - int.rw + 0.8;
            let bedy = int.by - int.rh + 0.8;
            let dx = bedx - (int.bx + int.px);
            let dy = bedy - (int.by + int.py);
            if dx * dx + dy * dy < 1.2 {
                return Some((int.bx as f32 + 0.5, int.by as f32 + 0.5));
            }
        }
        self.structures
            .iter()
            .find(|s| {
                s.kind == StructureKind::Bed
                    && {
                        let dx = s.tx as f32 + 0.5 - self.player.x;
                        let dy = s.ty as f32 + 0.5 - self.player.y;
                        dx * dx + dy * dy < 4.0
                    }
            })
            .map(|s| (s.tx as f32 + 0.5, s.ty as f32 + 0.5))
    }

    /// True while the player can rest (and slowly heal) beside a bed.
    pub fn near_bed(&self) -> bool {
        self.bed_respawn_point().is_some()
    }

    /// Sleep in a bed: skip the night and wake at dawn. Resting also heals HP
    /// over time each frame while the player lingers near the bed (see
    /// `update`), so a wounded player does not need to sleep to recover.
    fn try_sleep(&mut self) {
        let Some(home) = self.bed_respawn_point() else {
            toast("No bed nearby to rest");
            return;
        };
        self.time_of_day = 0.32; // wake ~07:40 with daylight climbing
        self.player.hunger = (self.player.hunger + 30.0).min(100.0);
        self.player.thirst = (self.player.thirst + 30.0).min(100.0);
        self.player.hp = (self.player.hp + 40.0).min(self.player.max_hp());
        // Sleeping somewhere new moves home there: respawns wake at the exact
        // bed tile (previously the player's arbitrary standing position).
        self.spawn_point = home;
        play_sfx("sleep");
        toast("Rested — home set here");
    }

    /// Effective tile for gameplay: player edits win offline; co-op stays
    /// on server-authoritative base tiles (dig/place are single-player).
    fn etile(&mut self, tx: i32, ty: i32) -> game::world::TileKind {
        if self.net.is_some() {
            tile_at(&self.world, &mut self.chunks, tx, ty)
        } else {
            game::world::edited_tile(&self.edits, &self.world, &mut self.chunks, tx, ty)
        }
    }

    fn nearest_resource(&mut self) -> Option<(i32, i32, ResourceKind)> {
        let px = self.player.x;
        let py = self.player.y;
        let r = HARVEST_RANGE.ceil() as i32;
        let mut best: Option<(f32, i32, i32, ResourceKind)> = None;
        for ty in py.floor() as i32 - r..=py.floor() as i32 + r {
            for tx in px.floor() as i32 - r..=px.floor() as i32 + r {
                let tile = self.etile(tx, ty);
                let Some(kind) = resource_on(tx, ty, tile) else {
                    continue;
                };
                if self.nodes.is_depleted(tx, ty) {
                    continue;
                }
                let d = (px - (tx as f32 + 0.5))
                    .abs()
                    .max((py - (ty as f32 + 0.5)).abs());
                if d <= HARVEST_RANGE && best.map_or(true, |b| d < b.0) {
                    best = Some((d, tx, ty, kind));
                }
            }
        }
        best.map(|(_, tx, ty, k)| (tx, ty, k))
    }

    /// Regenerate the world from `seed` and reset all run state for a clean
    /// run (used by both New Game+ and the Save/Load "New Game" path).
    fn reset_world(&mut self, seed: u32) {
        self.world_seed = seed;
        self.world = WorldGen::new(seed);
        self.chunks = ChunkCache::new(256);
        self.ruins = ruins_at(seed, |tx, ty| tile_at(&self.world, &mut self.chunks, tx, ty).walkable());
        let (px, py) = player::find_spawn(&self.world, &mut self.chunks);
        self.spawn_point = (px, py);
        self.player = Player::new(px, py);
        self.inventory = Inventory::new();
        self.food = FoodSupply::new();
        self.fishing = Fishing::new();
        self.reputation = Reputation::new();
        self.resting = false;
        self.nodes = NodeRegistry::new();
        self.edits = game::world::TileEdits::default();
        self.arrows = Vec::new();
        self.enemies = EnemyRegistry::new();
        self.opened_chests = std::collections::HashSet::new();
        self.craft_harvest = 0;
        self.craft_armor = 0.0;
        self.salves = 0;
        // World structures come from the shared POI generator — the exact
        // layout the co-op server builds for this seed (single source of
        // truth in `game::poi`). NPCs, names and portal state below stay
        // client-side (cosmetic).
        let structures = poi_structures(seed, &self.world, &mut self.chunks);
        // Villages: a few named hamlets of houses (which double as shelters) plus
        // a sign, an anvil and a well so each is a functional safe haven.
        self.villages.clear();
        self.npcs.clear();
        let sites = village_sites(seed, 3, |tx, ty| {
            tile_at(&self.world, &mut self.chunks, tx, ty).walkable()
        });
        // Capture the first village so we can (re)spawn the player inside a
        // settlement even after `sites` is consumed by the generation loop below.
        let first_village = sites.first().copied();
        // Village houses are rendered ~50% oversized (large roofs), so the
        // ring sits at 7/12 tiles out — keeps a clear spawn plaza at the
        // center instead of burying the player under overlapping roofs.
        // (The ring doubles for town-villager placement below; the actual
        // house tiles come from `poi_structures` above.)
        let ring: [(i32, i32); 12] = [
            (7, 0),
            (-7, 0),
            (0, 7),
            (0, -7),
            (7, 7),
            (-7, -7),
            (7, -7),
            (-7, 7),
            (12, 0),
            (-12, 0),
            (0, 12),
            (0, -12),
        ];
        const FIRST_NAMES: &[&str] = &[
            "Bryn", "Cael", "Dora", "Edda", "Finn", "Greta", "Hale", "Ivo", "Jora", "Kell",
            "Lia", "Mira", "Nils", "Orin", "Petra", "Quill", "Rowan", "Sefa", "Tobias", "Ulla",
        ];
        for (vx, vy) in sites {
            let name = village_name(vx, vy);
            self.villages.push((vx, vy, name.clone()));
            // Structures (sign, houses, anvil, well) already came from
            // `poi_structures`; here we only populate the hamlet with a guard
            // by the sign, a stone golem defender,
            // a merchant by the well, and a few villagers among the houses.
            let c = (vx as f32 + 0.5, vy as f32 + 0.5);
            self.npcs.push(Npc::new(NpcKind::Guard, c.0, c.1, format!("Guard of {}", name), (vx as f32, vy as f32)));
            self.npcs.push(Npc::new(
                NpcKind::Golem,
                c.0 + 1.2,
                c.1 + 0.4,
                format!("{} the Golem", name),
                (vx as f32, vy as f32),
            ));
            self.npcs.push(Npc::new(
                NpcKind::Merchant,
                vx as f32 + 0.5,
                vy as f32 + 2.0 + 0.5,
                format!("{} the Merchant", FIRST_NAMES[(vx.wrapping_abs() as usize) % FIRST_NAMES.len()]),
                (vx as f32, vy as f32 + 2.0),
            ));
            for k in 0..4 {
                // Villagers mingle on the inner tiles (between the houses), not on
                // the house tiles themselves.
                let offs = [(1, 1), (-1, 1), (1, -1), (-1, -1)];
                let hx = vx + offs[k].0;
                let hy = vy + offs[k].1;
                let nm = FIRST_NAMES[(vx.wrapping_abs() as usize + k as usize * 3) % FIRST_NAMES.len()].to_string();
                self.npcs.push(Npc::new(
                    NpcKind::Villager,
                    hx as f32 + 0.5,
                    hy as f32 + 0.5,
                    nm,
                    (hx as f32, hy as f32),
                ));
            }
        }

        // Village portal: the gate structure came from `poi_structures`; here
        // we only record its world position for `use_portal`.
        if let Some((fvx, fvy)) = first_village {
            let spots = [(fvx, fvy - 2), (fvx, fvy + 2), (fvx + 2, fvy), (fvx - 2, fvy)];
            if let Some(&(px, py)) = spots
                .iter()
                .find(|&&(x, y)| tile_at(&self.world, &mut self.chunks, x, y).walkable())
            {
                self.portal = Some((px as f32 + 0.5, py as f32 + 0.5));
            }
        }

        // ---------------------------------------------------------------------
        // Town / city: a walled settlement far from spawn, crossed by an old
        // railway with a parked train and a few abandoned cars. Villages are left
        // open; only the town gets a wall boundary (with gated gaps).
        // ---------------------------------------------------------------------
        self.towns.clear();
        let (tx0, ty0) = town_site(seed, |tx, ty| tile_at(&self.world, &mut self.chunks, tx, ty).walkable());
        let town_nm = town_name(tx0, ty0);
        self.towns.push((tx0, ty0, town_nm.clone()));
        // Walls, plaza, railway, buildings and cars all came from
        // `poi_structures`; here we only populate the town with citizens.
        let r = 14;
        // Populate the town with citizens: guards at the gates, a merchant, villagers.
        let tc = (tx0 as f32 + 0.5, ty0 as f32 + 0.5);
        self.npcs.push(Npc::new(
            NpcKind::Guard,
            tx0 as f32 - r as f32 + 1.5,
            ty0 as f32,
            format!("Gate Guard of {}", town_nm),
            (tx0 as f32 - r as f32 + 1.0, ty0 as f32),
        ));
        self.npcs.push(Npc::new(
            NpcKind::Merchant,
            tx0 as f32 + 0.5,
            ty0 as f32 + 2.5,
            format!("{} the Trader", FIRST_NAMES[(tx0.unsigned_abs() as usize) % FIRST_NAMES.len()]),
            tc,
        ));
        for k in 0..6 {
            let hx = tx0 + ring[k % 8].0;
            let hy = ty0 + ring[k % 8].1;
            let nm = FIRST_NAMES[(tx0.unsigned_abs() as usize + k as usize * 5) % FIRST_NAMES.len()].to_string();
            self.npcs.push(Npc::new(
                NpcKind::Villager,
                hx as f32 + 0.5,
                hy as f32 + 0.5,
                nm,
                (hx as f32, hy as f32),
            ));
        }

        // Record the town's generated layout so it can be persisted and revealed
        // progressively (the "town is being built" animation) on first arrival.
        let r = 14;
        self.town_structures = structures
            .iter()
            .filter(|s| (s.tx - tx0).abs() <= r && (s.ty - ty0).abs() <= r)
            .map(|s| (s.tx, s.ty, s.kind))
            .collect();
        // A freshly rolled world hasn't been visited yet, so the creation animation
        // will play the first time the player steps through the portal.
        self.town_visited = false;
        self.town_build_t = 1.0;

        // Always start the player inside a settlement (a village first, else the town).
        let start = first_village.unwrap_or((tx0, ty0));
        let (spx, spy) = (start.0 as f32 + 0.5, start.1 as f32 + 0.5);
        self.spawn_point = (spx, spy);
        self.player = Player::new(spx, spy);

        self.structures = structures;
        self.quest = QuestLog::new();
        self.boss_killed = 0;
        self.colossus_killed = 0;
        self.fragments = 0;
        self.discovered.clear();
        self.weather = 0;
        self.weather_timer = 25.0;
        self.weather_fires = WeatherFireState::new();
        self.enchant_feedback.clear();
        self.elite_timer = 60.0;
        self.raider_timer = 75.0;
        self.boss_spawned = false;
        self.altar_placed = false;
        self.altar_tile = None;
        self.near_altar = false;
        self.altar_hinted = false;
        self.ending_pending = false;
        self.ending = None;
        self.time_of_day = START_TIME;
        self.day_count = 0;
        self.shatter_announced = false;
        self.shatter_pack = false;
        self.respawn_timer = 0.0;
        self.build_mode = None;
        self.build_ghost = None;
        self.mouse_screen = None;
    }

    /// Reforge the Crown (campaign finale). `choice`: 0 = Reign (victory),
    /// 1 = Shatter (New Game+ with a harder, reseeded world). If the Colossus
    /// has also been defeated, a Reign reforge becomes the **true** ending
    /// (code 2, the Twin Star Crowns) — that is the hard gate on the second
    /// ending. Both start a fresh run with `ng_plus` incremented.
    pub fn reforge(&mut self, choice: u8) {
        if self.ending.is_some() || self.fragments != 0b11111 {
            return;
        }
        let ending = if choice % 2 == 1 {
            1
        } else if self.colossus_killed >= 1 {
            2
        } else {
            0
        };
        self.ending = Some(ending);
        self.ng_plus += 1;
        // Victory lap first: the overlay + stage 9 need live frames to show.
        // The NG+ world begins when victory_timer elapses in update().
        self.victory_timer = 8.0;
    }

    /// New Game+ difficulty ("Shatter delivers a harder world, faster nights"):
    /// +25% enemy damage and 20% faster day/night cycles per completed cycle.
    /// Single-player only — co-op rooms run the shared `game::Simulation`.
    pub fn ng_damage_mult(&self) -> f32 {
        1.0 + 0.25 * self.ng_plus as f32
    }

    pub fn ng_day_length(&self) -> f32 {
        DAY_LENGTH / (1.0 + 0.20 * self.ng_plus as f32)
    }

    /// Start a brand-new run with a randomly-chosen seed.
    pub fn new_game(&mut self) {
        self.ng_plus = 0;
        self.ending = None;
        let seed = {
            let mut s = 1337u32;
            if let Some(win) = web_sys::window() {
                if let Some(p) = win.performance() {
                    s = (p.now() as u32) ^ 0x5eed_1337;
                }
            }
            s
        };
        self.reset_world(seed);
        self.reset_run_state();
    }

    /// Start a brand-new run at a specific seed (player-entered world seed).
    pub fn new_game_with_seed(&mut self, seed: u32) {
        self.ng_plus = 0;
        self.ending = None;
        self.reset_world(seed);
        self.reset_run_state();
    }

    /// Reset transient per-run state that isn't rebuilt by `reset_world`.
    fn reset_run_state(&mut self) {
        self.farm_cd.clear();
        self.turret_cd.clear();
        self.node_shake.clear();
        self.crafted_iron = false;
        self.loot.clear();
        self.weapon_loot.clear();
        self.charge_start = None;
        // Fresh run = outside with unclaimed interiors (new world, new tiles).
        self.interior = None;
        self.looted_interiors.clear();
        self.housed.clear();
    }

    // ---- Save / Load ------------------------------------------------------

    pub fn to_save(&self) -> crate::save::SaveState {
        use game::items::ItemKind;
        let inv = [
            ItemKind::Wood,
            ItemKind::Stone,
            ItemKind::Food,
            ItemKind::Fragment,
            ItemKind::Herb,
            ItemKind::Gem,
            ItemKind::Iron,
            ItemKind::Gold,
            ItemKind::IronPlate,
        ]
        .iter()
            .map(|k| (*k, self.inventory.count(*k)))
            .collect();
        crate::save::SaveState {
            version: crate::save::CURRENT_SAVE_VERSION,
            world_seed: self.world_seed,
            player: crate::save::PlayerSave {
                x: self.player.x,
                y: self.player.y,
                hp: self.player.hp,
                hunger: self.player.hunger,
                stamina: self.player.stamina,
                facing: self.player.facing,
                xp: self.player.xp,
                level: self.player.level,
            },
            inv,
            structures: self.structures.clone(),
            opened_chests: self.opened_chests.iter().cloned().collect(),
            looted_interiors: self.looted_interiors.iter().cloned().collect(),
            depleted_nodes: self.nodes.depleted_list(),
            enemies: self.enemies.enemies().map(|e| (e.kind, e.x, e.y, e.hp)).collect(),
            quest_stage: self.quest.stage,
            slimes_killed: self.slimes_killed,
            boss_killed: self.boss_killed,
            colossus_killed: self.colossus_killed,
            fragments: self.fragments,
            discovered: self.discovered.iter().cloned().collect(),
            boss_spawned: self.boss_spawned,
            altar_placed: self.altar_placed,
            altar_tile: self.altar_tile,
            ending_pending: self.ending_pending,
            ending: self.ending,
            ng_plus: self.ng_plus,
            time_of_day: self.time_of_day,
            spawn_point: self.spawn_point,
            craft_harvest: self.craft_harvest,
            craft_armor: self.craft_armor,
            salves: self.salves,
            crafted_iron: self.crafted_iron,
            weapon: self.player.weapon.as_u8(),
            weapon_unlocked: self.player.unlocked,
            enchant: self.player.enchant,
            town: if self.town_structures.is_empty() {
                None
            } else {
                Some(self.town_structures.clone())
            },
            town_visited: self.town_visited,
            housed: self.housed.iter().cloned().collect(),
            tile_edits: self.edits.iter().map(|(k, v)| (*k, *v)).collect(),
            tools: self.player.tools,
            tool_hp: self.player.tool_hp,
            day_count: self.day_count,
            food: self.food,
            fishing: self.fishing,
            reputation: self.reputation.clone(),
        }
    }

    pub fn apply_save(&mut self, s: &crate::save::SaveState) {
        use game::items::Inventory;
        use game::resources::NodeRegistry;
        self.reset_world(s.world_seed);
        // overlay the saved dynamic state
        self.player.x = s.player.x;
        self.player.y = s.player.y;
        self.player.hp = s.player.hp;
        self.player.hunger = s.player.hunger;
        self.player.stamina = s.player.stamina;
        self.player.facing = s.player.facing;
        self.player.xp = s.player.xp;
        self.player.level = s.player.level;

        self.inventory = Inventory::new();
        for (k, n) in &s.inv {
            self.inventory.add(*k, *n);
        }
        self.structures = s.structures.clone();
        self.opened_chests = s.opened_chests.iter().cloned().collect();
        // A load always resumes outside: a saved run never persists the
        // room itself, so a stale interior would strand its foes and camera.
        self.interior = None;
        self.reset_run_state();
        // reset_run_state clears per-run claims, so restore the persisted
        // ones AFTER it (clearing first kept a load from re-granting every
        // pantry/vault and re-spawning every settler).
        self.looted_interiors = s.looted_interiors.iter().cloned().collect();
        self.housed = s.housed.iter().cloned().collect();
        self.edits = s.tile_edits.iter().cloned().collect();
        for (tx, ty) in &s.housed {
            let still_house = self.structures.iter().any(|st| {
                st.tx == *tx
                    && st.ty == *ty
                    && matches!(
                        st.kind,
                        StructureKind::House
                            | StructureKind::Cabin
                            | StructureKind::Hut
                            | StructureKind::Inn
                            | StructureKind::Barn
                            | StructureKind::Watchtower
                    )
            });
            if still_house
                && !self.npcs.iter().any(|n| {
                    n.kind == game::npc::NpcKind::Merchant
                        && (n.home.0 - (*tx as f32 + 0.5)).abs() < 0.01
                        && (n.home.1 - (*ty as f32 + 0.5)).abs() < 0.01
                })
            {
                let home = (*tx as f32 + 0.5, *ty as f32 + 0.5);
                self.npcs.push(Npc::new(
                    game::npc::NpcKind::Merchant,
                    home.0,
                    home.1,
                    "Returning Settler".to_string(),
                    home,
                ));
            }
        }

        self.enemies = EnemyRegistry::new();
        for (kind, x, y, hp) in &s.enemies {
            let tx = x.floor() as i32;
            let ty = y.floor() as i32;
            if let Some(e) = self.enemies.get(tx, ty, *kind, 0.0) {
                e.x = *x;
                e.y = *y;
                e.hp = *hp;
                e.state = AiState::Idle;
                e.attack_timer = 0.0;
            }
        }

        self.quest = QuestLog::new();
        self.quest.stage = s.quest_stage;
        self.slimes_killed = s.slimes_killed;
        self.boss_killed = s.boss_killed;
        self.colossus_killed = s.colossus_killed;
        self.fragments = s.fragments;
        self.discovered = s.discovered.iter().copied().collect();
        self.boss_spawned = s.boss_spawned;
        self.altar_placed = s.altar_placed;
        self.altar_tile = s.altar_tile;
        self.near_altar = false;
        self.ending_pending = s.ending_pending;
        self.ending = s.ending;
        self.ng_plus = s.ng_plus;
        self.time_of_day = s.time_of_day;
        self.spawn_point = s.spawn_point;
        self.craft_harvest = s.craft_harvest;
        self.craft_armor = s.craft_armor;
        self.salves = s.salves;
        self.crafted_iron = s.crafted_iron;
        self.player.weapon = game::weapons::WeaponKind::from_u8(s.weapon);
        self.player.unlocked = s.weapon_unlocked;
        self.player.enchant = s.enchant;
        self.player.tools = s.tools;
        self.player.tool_hp = s.tool_hp;
        self.day_count = s.day_count;
        self.food = s.food;
        self.fishing = s.fishing;
        self.reputation = s.reputation.clone();
        self.resting = false;
        self.shatter_announced = false;
        self.shatter_pack = false;
        // Restore the persisted town so it cannot be re-rolled into something new:
        // the captured layout (and the "already visited" flag) survive the reload.
        self.town_visited = s.town_visited;
        if let Some(town) = &s.town {
            self.town_structures = town.clone();
        }
        self.respawn_timer = 0.0;
        self.arrows = Vec::new();
        // A save taken during the post-reforge victory lap restores the
        // overlay AND its countdown (which is not itself persisted).
        self.victory_timer = if s.ending.is_some() { 8.0 } else { 0.0 };
        self.nodes = NodeRegistry::new();
        for (tx, ty, kind) in &s.depleted_nodes {
            self.nodes.restore_depleted(*tx, *ty, *kind);
        }
    }

    pub fn resize(&mut self) {
        let (mut width, mut height, dpr) = canvas_size(&self.canvas);
        // Cap the internal render/readback resolution. The scene is rasterized
        // and read back in software (SwiftShader), so a large backing makes each
        // readback+blit very expensive and the #blit display lags behind the
        // simulation -> movement looks "very slow". Render at a smaller backing
        // and let CSS upscale it (pixelated). (0, 0) = native (no cap).
        let user_cap = get_render_cap();
        // Highest-quality ladder level allowed by the user's render cap.
        self.max_res_level = RES_LEVELS
            .iter()
            .enumerate()
            .filter(|(_, (w, h))| *w <= user_cap.0 && *h <= user_cap.1)
            .map(|(i, _)| i)
            .next()
            .unwrap_or(0);
        if self.res_level < self.max_res_level {
            self.res_level = self.max_res_level;
        }
        // Effective internal resolution: the chosen ladder level, never above the
        // user's cap.
        let (lvl_w, lvl_h) = RES_LEVELS[self.res_level.min(RES_LEVELS.len() - 1)];
        let (cap_w, cap_h) = (lvl_w.min(user_cap.0), lvl_h.min(user_cap.1));
        if cap_w > 0 && cap_h > 0 {
            let scale = (cap_w as f64 / width as f64)
                .min(cap_h as f64 / height as f64)
                .min(1.0);
            if scale < 1.0 {
                width = (width as f64 * scale).max(1.0) as u32;
                height = (height as f64 * scale).max(1.0) as u32;
            }
        }
        // Configure at most once, and write the backing store only once. The
        // old code set the canvas to the full window size here and then again
        // to the capped size, then reconfigured unconditionally — that made
        // Dawn import the swapchain texture with a stale allocation on real
        // GPUs ("Requested allocation size ... smaller than the image
        // requires"). A no-op resize must not touch the surface at all.
        if width == self.config.width && height == self.config.height {
            return;
        }
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        let _ = self.canvas.set_attribute(
            "style",
            &format!("width:{}px;height:{}px", width as f64 / dpr, height as f64 / dpr),
        );
        glog(&format!("[gfx] resize -> {width}x{height} (cap {cap_w}x{cap_h})"));
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.offscreen = create_offscreen(&self.device, self.config.format, width, height);
        if let Some(scene) = self.scene3d.as_mut() {
            scene.resize(&self.device, width, height);
        }
        self.alloc_readback();
        self.viewport = [width as f32, height as f32];
        self.write_uniforms();
    }

    /// (Re)allocate the reusable GPU→CPU readback buffer for the current size.
    /// A single buffer is reused across frames; the old one is dropped.
    fn alloc_readback(&mut self) {
        let width = self.config.width;
        let height = self.config.height;
        let bytes_per_row = ((width * 4 + 255) / 256) * 256;
        self.readback_buffer = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: bytes_per_row as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }));
        READBACK_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        READBACK_INFLIGHT.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn write_uniforms(&self) {
        let mut data = [0.0f32; 8 + LIGHT_FLOATS];
        data[0] = self.viewport[0];
        data[1] = self.viewport[1];
        data[2] = daylight_at(self.time_of_day);
        let tint = sky_tint(self.time_of_day);
        data[4] = tint[0];
        data[5] = tint[1];
        data[6] = tint[2];
        let lights = self.light_data();
        data[8..].copy_from_slice(&lights);
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck_cast(&data));
    }

    pub fn update(&mut self, dt: f32) {
        // While inside a building we run a separate, lighter simulation: just the
        // room walk + stairs. The world keeps ticking for remote players via the
        // network step below, but local combat/survival is paused indoors.
        // Visual clocks run everywhere — even indoors — or rooms render frozen
        // (no torch flicker, no walk cycle, entry particles hanging mid-air).
        self.anim_clock = (self.anim_clock + dt).rem_euclid(3600.0);
        // Victory lap timer: after the NG+ countdown the fresh harder world
        // begins (ng_plus survives reset_world; everything else restarts).
        if self.victory_timer > 0.0 {
            self.victory_timer -= dt;
            if self.victory_timer <= 0.0 {
                let seed = 1338 + self.ng_plus.saturating_sub(1);
                self.reset_world(seed);
                self.reset_run_state();
            }
        }
        // integrate + cull particles
        for p in &mut self.particles {
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            p.vx *= 0.88;
            p.vy *= 0.88;
            p.life -= dt;
            p.size *= 0.95;
        }
        self.particles.retain(|p| p.life > 0.0);
        // Indoors the world sim is skipped; the room walk runs here while the
        // camera and mesh rebuild below run for both paths so rooms render live.
        if self.interior.is_some() {
            self.update_interior(dt);
        } else {
        self.frames += 1;
        self.hurt_flash = (self.hurt_flash * 0.86).max(0.0);
        self.swing_cd = (self.swing_cd - dt).max(0.0);
        // Expose swing progress (0..1 over the weapon's cooldown) so the world
        // renderer can lunge the player's torso/arms on a strike.
        let cd = self.player.weapon.cooldown().max(0.05);
        self.player.swing_t = if self.swing_cd > 0.0 {
            1.0 - self.swing_cd / cd
        } else {
            0.0
        };
        // Weapon trail for heavy swings — hammer/axe leave a bright arc.
        if self.player.swing_t > 0.25
            && matches!(self.player.weapon, WeaponKind::Hammer | WeaponKind::Axe)
        {
            let col = if self.player.weapon == WeaponKind::Hammer {
                [0.95, 0.85, 0.45]
            } else {
                [0.85, 0.85, 0.92]
            };
            let ax = self.player.facing.0 * 1.2;
            let ay = self.player.facing.1 * 1.2;
            self.spawn_particles(self.player.x + ax, self.player.y + ay, col, 2, 1.2, 0.22, 2.0);
        }
        // Decay any active screen-shake (set when a boss lands a hit).
        self.shake = (self.shake * 0.82).max(0.0);
        // Minimal screen-shake: when a boss lands a blow on the player, nudge the
        // camera a touch. Re-armed only on the frame the hit lands (hurt_timer
        // rising edge) and only if a boss is actually in melee range.
        let hurt_now = self.player.hurt_timer;
        if hurt_now > 0.0 && self.prev_hurt <= 0.0 {
            let px = self.player.x;
            let py = self.player.y;
            let boss_near = self
                .enemies
                .iter_mut_with_key()
                .any(|(_, e)| {
                    (e.kind == EnemyKind::Boss || e.kind == EnemyKind::Colossus)
                        && ((e.x - px).powi(2) + (e.y - py).powi(2)).sqrt() < 2.2
                });
            if boss_near {
                self.shake = (self.shake + 0.35).min(0.5);
            }
        }
        self.prev_hurt = hurt_now;
        // Hit-stop: briefly scale the simulation dt toward zero so landed blows
        // land with a satisfying snap. Rendering continues at full rate.
        let real_dt = dt;
        let dt = if self.hitstop > 0.0 {
            self.hitstop = (self.hitstop - real_dt).max(0.0);
            real_dt * 0.12
        } else {
            real_dt
        };

        // Adaptive resolution: keep fps high on backends with a slow present /
        // readback path (e.g. default Linux Chrome without Vulkan). We measure
        // the real step rate (EMA) and step the internal resolution down when
        // it sags, back up when there's headroom. Hysteresis avoids oscillation.
        // Disabled via the settings menu: resolution stays at the user's cap.
        let adaptive = *ADAPTIVE_RES.lock().unwrap();
        if adaptive {
            let inst_fps = 1.0 / dt.max(0.001);
            self.fps_est = self.fps_est * 0.9 + inst_fps * 0.1;
            self.res_timer += dt;
            if self.res_timer >= 1.5 {
                self.res_timer = 0.0;
                if self.fps_est < 50.0 && self.res_level < RES_LEVELS.len() - 1 {
                    self.res_level += 1;
                    self.resize();
                } else if self.fps_est > 75.0 && self.res_level > self.max_res_level {
                    self.res_level -= 1;
                    self.resize();
                }
            }
        } else if self.res_level != self.max_res_level {
            self.res_level = self.max_res_level;
            self.resize();
        }

        self.ensure_visible();
        // NG+ runs a faster day/night cycle (see `ng_day_length`).
        let nt = (self.time_of_day + dt / self.ng_day_length()).rem_euclid(1.0);
        if nt < self.time_of_day {
            // Midnight crossing: a new day dawns; tonight's slate resets.
            self.day_count += 1;
            self.shatter_announced = false;
            self.shatter_pack = false;
        }
        self.time_of_day = nt;

        // Night pressure + Shattered Nights: darkness doubles elite/raider
        // pressure, and every 4th night the wilds send a bonus hunting pack
        // till dawn (run home to the lamplight or fight).
        let night = daylight_at(self.time_of_day) < NIGHTFALL;
        let tonight = shattered_night(self.day_count, self.world_seed);
        if tonight && night && self.player.alive {
            if !self.shatter_announced {
                self.shatter_announced = true;
                play_sfx("thunder");
                toast("🌙 The Shattered Night rises — elites hunt till dawn!");
            }
            if !self.shatter_pack && self.interior.is_none() {
                self.shatter_pack = true;
                for (i, skind) in [EnemyKind::Raider, EnemyKind::Wolf].into_iter().enumerate() {
                    let ang = (self.anim_clock * 3.7 + i as f32 * 2.4).fract()
                        * std::f32::consts::TAU;
                    let dist = 15.0 + (self.anim_clock * 4.3 + i as f32).fract() * 5.0;
                    let tx = (self.player.x + ang.cos() * dist).floor() as i32;
                    let ty = (self.player.y + ang.sin() * dist).floor() as i32;
                    if self.etile(tx, ty).walkable() {
                        self.enemies
                            .spawn_elite(skind, tx as f32 + 0.5, ty as f32 + 0.5, 1.5);
                    }
                }
                play_sfx("roar");
            }
        }

        // Portal trip: count down the "city is being built" loading overlay, then
        // arrive (teleport) and, on the first visit, begin the in-world build-in.
        if self.town_transition > 0.0 {
            self.town_transition = (self.town_transition - dt).max(0.0);
            if self.town_transition == 0.0 {
                if let Some(&(tx0, ty0, ref nm)) = self.towns.first() {
                    self.player.x = tx0 as f32 + 0.5;
                    self.player.y = ty0 as f32 + 0.5;
                    self.spawn_point = (self.player.x, self.player.y);
                    self.interior = None;
                    if !self.town_visited {
                        self.town_build_t = 0.0;
                        self.town_visited = true;
                    }
                    play_sfx("door");
                    toast(&format!("Arrived at {}", nm));
                }
            }
        }
        // In-world town build-in animation (first arrival only).
        if self.town_build_t < 1.0 {
            self.town_build_t = (self.town_build_t + dt / TOWN_BUILD_TIME).min(1.0);
        }

        // Weather: periodically reconsider rain. Storms last ~20-40s; clear
        // spells ~25-45s. Cheap deterministic-ish roll from the clock.
        self.weather_timer -= dt;
        if self.weather_timer <= 0.0 {
            let r = (self.anim_clock * 7.0 + self.time_of_day * 311.0).fract();
            // Clear weather ends; otherwise roll a new condition: rain, snow,
            // a fierce storm, or a heat wave.
            if self.weather != 0 {
                self.weather = 0;
                self.weather_timer = 25.0 + r * 20.0;
            } else if r < 0.20 {
                self.weather = 1; // rain
                self.weather_timer = 20.0 + r * 20.0;
            } else if r < 0.30 {
                self.weather = 2; // snow
                self.weather_timer = 20.0 + r * 20.0;
            } else if r < 0.38 {
                self.weather = 3; // storm
                self.weather_timer = 16.0 + r * 12.0;
            } else if r < 0.46 {
                self.weather = 4; // heat wave
                self.weather_timer = 28.0 + r * 18.0;
            } else {
                self.weather_timer = 25.0 + r * 20.0;
            }
        }

        // Roaming elite (mini-boss): every few minutes a tougher-than-average
        // foe materializes in the wilds near the player and hunts them. A telegraphed
        // threat that scales with the world's danger. Darkness doubles the pace.
        self.elite_timer -= dt * if night { 2.0 } else { 1.0 };
        if self.elite_timer <= 0.0 && self.player.alive {
            self.elite_timer = 70.0 + (self.anim_clock * 13.0).fract() * 70.0;
            // Pick a tile 14-20 tiles away from the player on walkable ground.
            let ang = (self.anim_clock * 2.3 + self.player.x * 0.7).fract() * std::f32::consts::TAU;
            let dist = 14.0 + (self.anim_clock * 5.1).fract() * 6.0;
            let tx = (self.player.x + ang.cos() * dist).floor() as i32;
            let ty = (self.player.y + ang.sin() * dist).floor() as i32;
            if self.etile(tx, ty).walkable() {
                // Campaign: if a Crown Fragment guardian still roams, hunt it down.
                // Prefer the boss of the biome the player is currently in; failing
                // that, send the next unrecovered fragment's guardian so all five
                // are reachable no matter where the player wanders.
                let here = tile_at(&self.world, &mut self.chunks, self.player.x.floor() as i32, self.player.y.floor() as i32);
                let boss = boss_for_biome(here)
                    .filter(|k| k.fragment_bit().map_or(false, |b| self.fragments & (1 << b) == 0))
                    .or_else(|| next_fragment_boss(self.fragments));
                if let Some(kind) = boss {
                    self.enemies.spawn_elite(kind, tx as f32 + 0.5, ty as f32 + 0.5, 1.0);
                    toast(&format!("The {} emerges — a Crown Fragment is at stake!", kind.name()));
                    play_sfx("roar");
                } else {
                    let kind = if (self.anim_clock as i32) % 2 == 0 {
                        EnemyKind::Brute
                    } else {
                        EnemyKind::Ogre
                    };
                    let elite = 2.5 + (self.anim_clock * 3.0).fract() * 1.5;
                    self.enemies.spawn_elite(kind, tx as f32 + 0.5, ty as f32 + 0.5, elite);
                    toast(&format!(
                        "A roaming {} (elite x{:.1}) has appeared nearby!",
                        kind.name(),
                        elite
                    ));
                    play_sfx("levelup");
                }
            }
        }

        // Night raiders: after dark, bands of Raiders sweep in toward the player's
        // base to test the guards/Banners. They only appear once the player has
        // actually built something worth raiding. Darkness doubles the pace.
        self.raider_timer -= dt * if night { 2.0 } else { 1.0 };
        if self.raider_timer <= 0.0 && self.player.alive {
            self.raider_timer = 55.0 + (self.anim_clock * 7.0).fract() * 45.0;
            if night && !self.structures.is_empty() {
                let idx = (self.anim_clock as usize) % self.structures.len();
                let s = self.structures[idx];
                for i in 0..2 {
                    let ang = (self.anim_clock * 1.7 + 3.1 * i as f32).fract() * std::f32::consts::TAU;
                    let tx = s.tx + (ang.cos() * 4.0) as i32;
                    let ty = s.ty + (ang.sin() * 4.0) as i32;
                    if self.etile(tx, ty).walkable() {
                        self.enemies
                            .spawn_elite(EnemyKind::Raider, tx as f32 + 0.5, ty as f32 + 0.5, 1.0);
                    }
                }
                toast("⚔ Raiders are attacking your base!");
                play_sfx("roar");
            }
        }

        // survival: hunger/stamina/temperature. Standing near any light source
        // (campfire/torch/lantern/brazier) counts as "warm" — slower hunger
        // drain and no starvation damage.
        let warm = self.player.alive
            && self.structures.iter().any(|s| {
                s.kind.emits_light()
                    && {
                        let dx = s.tx as f32 + 0.5 - self.player.x;
                        let dy = s.ty as f32 + 0.5 - self.player.y;
                        dx * dx + dy * dy < 2.5 * 2.5
                    }
            });
        // Shelter: standing in/next to a house (House/Cabin/Hut) is a safe zone —
        // it counts as warm and slowly mends wounds, so homes are worth defending.
        let sheltered = self.player.alive
            && self.structures.iter().any(|s| {
                matches!(
                    s.kind,
                    StructureKind::House | StructureKind::Cabin | StructureKind::Hut
                ) && {
                    let dx = s.tx as f32 + 0.5 - self.player.x;
                    let dy = s.ty as f32 + 0.5 - self.player.y;
                    dx * dx + dy * dy < 1.6 * 1.6
                }
            });
        let warm = warm || sheltered;

        // Weather vs fire: rain soaks uncovered campfires until they die;
        // storms can ignite a new fire in the open. Roofs block both effects.
        // The pure state machine lives in game::weather, so the same rules are
        // unit-tested without a browser and cannot branch on frame timing.
        let fire_tiles: Vec<(i32, i32)> = self
            .structures
            .iter()
            .filter(|s| s.kind == StructureKind::Campfire)
            .map(|s| (s.tx, s.ty))
            .collect();
        let roof_tiles: Vec<(i32, i32)> = self
            .structures
            .iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    StructureKind::House
                        | StructureKind::Cabin
                        | StructureKind::Hut
                        | StructureKind::Inn
                        | StructureKind::Barn
                        | StructureKind::Watchtower
                )
            })
            .map(|s| (s.tx, s.ty))
            .collect();
        let covered = |tile: (i32, i32)| {
            roof_tiles
                .iter()
                .any(|r| (r.0 - tile.0).abs() <= 1 && (r.1 - tile.1).abs() <= 1)
        };
        let events = self.weather_fires.tick(
            dt,
            self.weather,
            &fire_tiles,
            covered,
            sheltered,
            (self.player.x.floor() as i32, self.player.y.floor() as i32),
            self.frames as u32,
        );
        if !events.doused.is_empty() {
            self.structures.retain(|s| {
                !(s.kind == StructureKind::Campfire && events.doused.contains(&(s.tx, s.ty)))
            });
            toast(&format!(
                "Rain extinguished {} campfire{} — build a shelter or relight",
                events.doused.len(),
                if events.doused.len() == 1 { "" } else { "s" }
            ));
            play_sfx("splash");
        }
        if let Some((tx, ty)) = events.lightning {
            let occupied = self.structures.iter().any(|s| s.tx == tx && s.ty == ty);
            if !occupied && self.etile(tx, ty).walkable() {
                self.structures.push(Structure { tx, ty, kind: StructureKind::Campfire });
                play_sfx("roar");
                toast("Lightning struck the wilds — a fire has taken hold!");
            }
        }
        // Tile under the player drives biome-specific survival + movement.
        let ptx = self.player.x.floor() as i32;
        let pty = self.player.y.floor() as i32;
        let biome = tile_at(&self.world, &mut self.chunks, ptx, pty);
        self.cur_biome = biome;
        // Village welcome: when the player first wanders into a hamlet, announce it.
        for (vx, vy, name) in &self.villages {
            if !self.visited_villages.contains(&(*vx, *vy)) {
                let dx = self.player.x - (*vx as f32 + 0.5);
                let dy = self.player.y - (*vy as f32 + 0.5);
                if dx * dx + dy * dy < 36.0 {
                    self.visited_villages.insert((*vx, *vy));
                    toast(&format!("Entered {} — a safe haven", name));
                }
            }
        }
        // Town welcome: a walled city with a railway — announced once on entry.
        for (vx, vy, name) in &self.towns {
            if !self.visited_towns.contains(&(*vx, *vy)) {
                let dx = self.player.x - (*vx as f32 + 0.5);
                let dy = self.player.y - (*vy as f32 + 0.5);
                if dx * dx + dy * dy < 256.0 {
                    self.visited_towns.insert((*vx, *vy));
                    toast(&format!("Entered {} — a walled old-world city", name));
                }
            }
        }
        // Food spoils while carried; cooked meals in the food supply never do.
        let spoiled = self.food.tick(&mut self.inventory, dt);
        if spoiled > 0 {
            toast(&format!("{spoiled} raw food spoiled — cook it at a campfire!"));
        }
        // The shoreline bobber keeps moving even while the player walks away.
        self.fishing.tick(dt);
        if self.player.alive {
            let wet = self.weather == 1;
            self.player
                .tick(dt, temperature(self.time_of_day), warm, wet, biome, self.weather);
            // Beds mend HP gradually while the player lingers nearby — a gap
            // the old "instant heal only when pressing Z" left open.
            self.resting = self.near_bed();
            if self.resting {
                self.player.rest_tick(dt);
            }
            // Resting by a fire (or inside a home) slowly mends wounds.
            let max_hp = self.player.max_hp();
            if warm && self.player.hp < max_hp {
                self.player.hp = (self.player.hp + dt * 3.0).min(max_hp);
            }
            if sheltered && self.player.hp < max_hp {
                self.player.hp = (self.player.hp + dt * 2.0).min(max_hp);
            }
        } else {
            self.resting = false;
            self.respawn_timer -= dt;
            if self.respawn_timer <= 0.0 {
                // Respawn at the last bed slept in (or the waking altar tile).
                // `respawn_at` keeps the single respawn primitive honest — no
                // post-hoc position overwrite that could be forgotten.
                self.player.respawn_at(self.spawn_point.0, self.spawn_point.1);
            }
        }

        // hydrate slime spawners on swamp tiles in view, then run AI
        // (edits resolve inline: the tile loop already borrows the visible
        // cache, so `etile`'s whole-`self` borrow cannot be used here).
        let offline = self.net.is_none();
        for &(tx, ty) in &self.visible_cache.4 {
            let tile = if offline {
                game::world::edited_tile(&self.edits, &self.world, &mut self.chunks, tx, ty)
            } else {
                tile_at(&self.world, &mut self.chunks, tx, ty)
            };
            if let Some(kind) = spawner_on(tx, ty, tile) {
                // Nocturnal enemies only emerge after dark.
                if kind.nocturnal() && daylight_at(self.time_of_day) > 0.5 {
                    continue;
                }
                // Lit ground is safe ground (mirrors the server sim).
                if game::building::lit_within(
                    &self.structures,
                    tx,
                    ty,
                    game::building::LIGHT_SAFE_RADIUS,
                ) {
                    continue;
                }
                self.enemies.get(tx, ty, kind, dt);
            }
        }
        let px = self.player.x;
        let py = self.player.y;
        let day = daylight_at(self.time_of_day);
        let mut contact: Option<(f32, f32, f32)> = None;
        // Townsfolk wander; village guards actively defend the hamlet by chasing
        // and striking any hostile enemy that comes near, then return to strolling.
        let enemy_spots: Vec<(f32, f32)> = self.enemies.enemies().map(|e| (e.x, e.y)).collect();
        // Snapshot every townsperson's position before the mutable loop so the
        // AI can apply a deterministic crowd-separation nudge from its peers.
        let npc_spots: Vec<(f32, f32)> = self.npcs.iter().map(|n| (n.x, n.y)).collect();
        let mut others: Vec<(f32, f32)> = Vec::with_capacity(npc_spots.len().saturating_sub(1));
        // (edits resolve inline: this closure outlives into the NPC loop
        // below, so `etile`'s whole-`self` borrow cannot be used here).
        let offline = self.net.is_none();
        let mut blocked = |tx: f32, ty: f32| -> bool {
            let (tx, ty) = (tx as i32, ty as i32);
            let tile = if offline {
                game::world::edited_tile(&self.edits, &self.world, &mut self.chunks, tx, ty)
            } else {
                tile_at(&self.world, &mut self.chunks, tx, ty)
            };
            !tile.walkable()
                || self
                    .structures
                    .iter()
                    .any(|s| s.tx == tx && s.ty == ty && s.kind.blocks_movement())
                || resource_on(tx, ty, tile).is_some_and(|k| k.blocks_movement())
                    && !self.nodes.is_depleted(tx, ty)
        };
        // Proper NPC AI: civilians sleep at night / flee danger / greet the
        // player, guards and golems patrol and give chase. The state machine
        // lives in game/src/npc.rs; the renderer only supplies world facts.
        let night = game::daynight::daylight(self.time_of_day) < 0.35;
        for (i, n) in self.npcs.iter_mut().enumerate() {
            let mut danger: Option<(f32, (f32, f32))> = None;
            for &(ex, ey) in &enemy_spots {
                let d = (ex - n.x).hypot(ey - n.y);
                if d < 8.0 && danger.map_or(true, |(bd, _)| d < bd) {
                    danger = Some((d, (ex, ey)));
                }
            }
            let ctx = game::npc::NpcContext {
                player: (self.player.x, self.player.y),
                danger: danger.map(|(_, p)| p),
                night,
                talk_range: 3.4,
            };
            // Every NPC except this one — never include its own position,
            // which would look like a zero-distance neighbour.
            others.clear();
            for (j, &spot) in npc_spots.iter().enumerate() {
                if j != i {
                    others.push(spot);
                }
            }
            n.update_with_context(dt, &mut blocked, ctx, &others);
        }
        let enemy_speed = game::enemy::Enemy::speed_scale_for_level(self.player.level);
        // (edits resolve inline: the enemy loop below borrows `enemies`
        // mutably, so `etile`'s whole-`self` borrow cannot be used here).
        let enemy_offline = self.net.is_none();
        for e in self.enemies.enemies_mut() {
            self.discovered.insert(e.kind);
            // Keep enemy pace in step with the player's progression so they don't
            // become trivial to outrun as you level up.
            e.speed_mult = enemy_speed;
            if let Some(dmg) = e.update((px, py), dt, |tx, ty| {
                let tile = if enemy_offline {
                    game::world::edited_tile(&self.edits, &self.world, &mut self.chunks, tx, ty)
                } else {
                    tile_at(&self.world, &mut self.chunks, tx, ty)
                };
                !tile.walkable()
                    || self
                        .structures
                        .iter()
                        .any(|s| s.tx == tx && s.ty == ty && s.kind.blocks_movement())
                    || resource_on(tx, ty, tile).is_some_and(|k| k.blocks_movement())
                        && !self.nodes.is_depleted(tx, ty)
            }) {
                contact = Some((e.x, e.y, dmg));
            }
            // Nocturnal undead burn in daylight and should not be prowling by day.
            e.daylight_burn(dt, day);
            // Village guards defend: any hostile enemy within a guard's reach takes
            // steady damage, so mobs that wander into a hamlet get driven off.
            let guarded = self.npcs.iter().any(|n| {
                (n.kind == NpcKind::Guard || n.kind == NpcKind::Golem)
                    && (n.x - e.x).hypot(n.y - e.y) < 7.0
            });
            if guarded {
                // A War Banner within 6 tiles of the guarding NPC empowers it,
                // reinforcing base defense (the Banner's reason for existing).
                let buffed = self.npcs.iter().any(|n| {
                    (n.kind == NpcKind::Guard || n.kind == NpcKind::Golem)
                        && (n.x - e.x).hypot(n.y - e.y) < 7.0
                        && self
                            .structures
                            .iter()
                            .any(|s| {
                                s.kind == StructureKind::Banner
                                    && ((s.tx as f32 + 0.5) - n.x).hypot((s.ty as f32 + 0.5) - n.y) < 6.0
                            })
                });
                e.take_damage(20.0 * dt * if buffed { 1.8 } else { 1.0 });
            }
            // Ranged enemies fire: turn the pending shot into an enemy arrow.
            if let Some((dx, dy)) = e.pending_shot.take() {
                self.arrows.push(Arrow::enemy(e.x, e.y, dx, dy));
            }
            // Spike traps: any enemy standing on a Spike tile takes continuous
            // damage (the player's defensive hazard).
            let etx = e.x.floor() as i32;
            let ety = e.y.floor() as i32;
            if self
                .structures
                .iter()
                .any(|s| s.tx == etx && s.ty == ety && (s.kind == StructureKind::Spike || s.kind == StructureKind::Trap))
            {
                e.take_damage(12.0 * dt);
            }
        }
        if let Some((ex, ey, dmg)) = contact {
            // Iron Plate (crafted at an Anvil) reduces incoming damage, and the
            // world bites harder at night — and harder still with each New Game+
            // cycle. Blocking (Shift) parries 70% if you have stamina.
            let night = 1.0 - daylight_at(self.time_of_day).clamp(0.25, 1.0);
            let ng = self.ng_damage_mult();
            let mut dmg = dmg * (1.0 - self.craft_armor) * (1.0 + 0.6 * night) * ng;
            if self.player.blocking && self.player.stamina > 10.0 {
                dmg *= 0.30;
                self.player.stamina = (self.player.stamina - 10.0).max(0.0);
                self.spawn_particles(self.player.x, self.player.y, [0.7, 0.85, 1.0], 7, 2.8, 0.45, 2.4);
            }
            self.player.take_damage(dmg);
            if dmg > 0.5 {
                self.hitstop = 0.06;
                if self.player.blocking {
                    play_sfx("block");
                }
            }
            // Knock the player back away from the attacker.
            let dx = self.player.x - ex;
            let dy = self.player.y - ey;
            self.player.knockback(dx, dy, 0.4);
            play_sfx("hurt");
            self.hurt_flash = 1.0;
            if !self.player.alive {
                play_sfx("death");
            }
        }
        self.sweep_dead();
        self.collect_loot(dt);

        // Farm plots regrow their crops over time.
        for s in self.structures.iter() {
            if s.kind == StructureKind::FarmPlot {
                let cd = self.farm_cd.entry((s.tx, s.ty)).or_insert(0.0);
                *cd = (*cd - dt).max(0.0);
            }
        }
        // Harvest wobble decays fast (~0.45s): a sharp shake, not a sway.
        self.node_shake.retain(|_, t| {
            *t -= dt / 0.45;
            *t > 0.0
        });

        // Turrets auto-fire at the nearest enemy in range; Healing Totems slowly
        // regenerate the player while they linger nearby.
        const TURRET_RANGE: f32 = 9.0;
        const TURRET_CD: f32 = 1.1;
        const HEAL_RADIUS: f32 = 4.0;
        const HEAL_RATE: f32 = 8.0;
        let px = self.player.x;
        let py = self.player.y;
        // Shared targeting rule (co-op server uses the same helper): nearest
        // living hostile in range WITH line of sight. Emplacements have no
        // ammo — firing costs nothing but the cooldown.
        let foes: Vec<(f32, f32)> = self
            .enemies
            .enemies()
            .filter(|e| e.alive())
            .map(|e| (e.x, e.y))
            .collect();
        let world = &self.world;
        let cache = &mut self.chunks;
        let edits = &self.edits;
        let structs = &self.structures;
        let mut opaque = |tx: i32, ty: i32| -> bool {
            let tile = game::world::edited_tile(edits, world, cache, tx, ty);
            !tile.walkable()
                || structs.iter().any(|s| {
                    s.tx == tx
                        && s.ty == ty
                        && s.kind.blocks_movement()
                        && s.kind != StructureKind::Turret // emplacement itself
                })
        };
        for s in &self.structures {
            if s.kind == StructureKind::Turret {
                let cx = s.tx as f32 + 0.5;
                let cy = s.ty as f32 + 0.5;
                let cd = self.turret_cd.entry((s.tx, s.ty)).or_insert(0.0);
                *cd = (*cd - dt).max(0.0);
                if *cd <= 0.0 {
                    if let Some((ex, ey)) =
                        turret_target((cx, cy), TURRET_RANGE, foes.iter(), &mut opaque)
                    {
                        let (dx, dy) = (ex - cx, ey - cy);
                        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
                        // Turret shots share spoils but earn no XP/quest/rep
                        // credit, and cost no ammunition.
                        let mut ta = Arrow::new(cx, cy, dx / len, dy / len);
                        ta.damage = TURRET_SHOT_DAMAGE;
                        ta.tagged = false;
                        self.arrows.push(ta);
                        *cd = TURRET_CD;
                    }
                }
            } else if s.kind == StructureKind::HealingTotem {
                let cx = s.tx as f32 + 0.5;
                let cy = s.ty as f32 + 0.5;
                let dx = px - cx;
                let dy = py - cy;
                if dx * dx + dy * dy <= HEAL_RADIUS * HEAL_RADIUS && self.player.alive {
                    self.player.hp = (self.player.hp + HEAL_RATE * dt).min(player::MAX_HP);
                }
            }
        }

        // Ambient structure particles: campfire embers, portal sparkles,
        // healing totem aura.
        {
            let t = self.anim_clock;
            let mut spawns: Vec<(f32, f32, [f32; 3], u32, f32, f32, f32)> = Vec::new();
            for s in &self.structures {
                match s.kind {
                    StructureKind::Campfire => {
                        let phase = (t * 2.5 + s.tx as f32 * 0.7 + s.ty as f32 * 1.3).fract();
                        if phase < dt * 2.5 {
                            spawns.push((s.tx as f32 + 0.5, s.ty as f32 + 0.5, [1.0, 0.6, 0.15], 2, 12.0, 0.8, 1.5));
                        }
                    }
                    StructureKind::Portal => {
                        let phase = (t * 1.5 + s.tx as f32 * 1.1 + s.ty as f32 * 0.9).fract();
                        if phase < dt * 1.5 {
                            spawns.push((s.tx as f32 + 0.5, s.ty as f32 + 0.5, [0.5, 0.3, 0.9], 3, 18.0, 0.6, 1.2));
                        }
                    }
                    StructureKind::HealingTotem => {
                        let phase = (t * 1.2 + s.tx as f32 * 0.5 + s.ty as f32 * 1.7).fract();
                        if phase < dt * 1.2 {
                            spawns.push((s.tx as f32 + 0.5, s.ty as f32 + 0.5, [0.3, 0.85, 0.4], 2, 10.0, 0.7, 1.8));
                        }
                    }
                    _ => {}
                }
            }
            for (x, y, c, n, sp, l, sz) in spawns {
                self.spawn_particles(x, y, c, n, sp, l, sz);
            }
        }

        // story beats: cheap facts from the session state
        let near_ruins = (self.player.x - (self.ruins.0 as f32 + 0.5))
            .abs()
            .max((self.player.y - (self.ruins.1 as f32 + 0.5)).abs())
            <= 4.0;

        // The Forest Warden spawns at the ruins once Chapter 1 is complete.
        // Re-arms if its fragment is still missing and no Warden lives
        // (a stolen kill used to brick fragment 0 forever).
        let warden_up = self
            .enemies
            .enemies()
            .any(|e| e.kind == EnemyKind::Boss && e.alive());
        if self.quest.stage >= 5
            && (!self.boss_spawned || ((self.fragments & 1) == 0 && !warden_up))
        {
            self.enemies.get(self.ruins.0, self.ruins.1, EnemyKind::Boss, dt);
            self.boss_spawned = true;
            play_sfx("roar");
        }
        // The Reforging Altar rises at the waking place once the fragment is taken.
        if self.quest.stage >= 6 && !self.altar_placed {
            let (ax, ay) = (
                self.spawn_point.0.floor() as i32,
                self.spawn_point.1.floor() as i32,
            );
            self.structures.push(Structure { tx: ax, ty: ay, kind: StructureKind::Altar });
            self.altar_placed = true;
            self.altar_tile = Some((ax, ay));
        }
        self.near_altar = self
            .altar_tile
            .map_or(false, |(ax, ay)| {
                (self.player.x - (ax as f32 + 0.5))
                    .abs()
                    .max((self.player.y - (ay as f32 + 0.5)).abs())
                    <= CHEST_RANGE
            });

        // Recompute the HUD compass objective (throttled internally).
        self.update_objective(dt);

        // In co-op the room's server advances the campaign; the synced stage is
        // authoritative (see net_sync). Only drive it locally in single-player.
        if self.net.is_none() {
        self.quest.update(
            self.inventory.count(ItemKind::Wood),
            self.inventory.count(ItemKind::Stone),
            self.structures
                .iter()
                .any(|s| s.kind == StructureKind::Wall),
            self.structures
                .iter()
                .any(|s| s.kind == StructureKind::Campfire),
            self.has_anvil(),
            self.crafted_iron,
            self.slimes_killed,
            near_ruins,
            self.opened_chests.contains(&self.ruins),
            self.fragments,
            self.ending.is_some(),
            self.colossus_killed >= 1,
        );
        }

        // arrows fly, hit, and expire (a hit removes the arrow).
        // Hoisted: `retain_mut` borrows `self.arrows`, so the NG+ multiplier
        // (a `&self` method) must be computed before the closure is built.
        let ng_mult = self.ng_damage_mult();
        let mut hit_pos = Vec::new();
        self.arrows.retain_mut(|a| {
            if !a.step(dt) {
                return false;
            }
            if a.from_player {
                // Piercing bolts damage every foe in their path (once each —
                // struck tiles are remembered); normal arrows stop at the
                // first victim.
                let mut struck_any = false;
                for (_key, e) in self.enemies.iter_mut_with_key() {
                    if arrow_hits(a, std::iter::once(&*e)).is_none() {
                        continue;
                    }
                    if a.piercing {
                        let et = (e.x.floor() as i32, e.y.floor() as i32);
                        if a.struck.contains(&et) {
                            continue;
                        }
                        a.struck.push(et);
                    }
                    e.take_damage(a.damage);
                    // Player arrows tag; turret arrows (tagged=false) don't.
                    if a.tagged {
                        e.tagged = true;
                    }
                    hit_pos.push((e.x, e.y));
                    struck_any = true;
                    if !a.piercing {
                        play_sfx("hit");
                        self.hitstop = 0.06;
                        return false;
                    }
                }
                if struck_any {
                    play_sfx("hit");
                    self.hitstop = 0.06;
                }
            } else {
                // enemy arrow: hits the player (NG+ scales like contact damage)
                let dx = self.player.x - a.x;
                let dy = self.player.y - a.y;
                if dx * dx + dy * dy <= 0.8 * 0.8 {
                    let night = 1.0 - daylight_at(self.time_of_day).clamp(0.25, 1.0);
                    let dmg = a.damage * (1.0 - self.craft_armor) * (1.0 + 0.6 * night) * ng_mult;
                    self.player.take_damage(dmg);
                    if dmg > 0.5 {
                        self.hitstop = 0.06;
                        if self.player.blocking {
                            play_sfx("block");
                        }
                    }
                    self.player.knockback(dx, dy, 0.25);
                    play_sfx("hurt");
                    self.hurt_flash = 1.0;
                    if !self.player.alive {
                        play_sfx("death");
                    }
                    hit_pos.push((a.x, a.y));
                    return false;
                }
            }
            true
        });
        for (x, y) in hit_pos {
            self.spawn_particles(x, y, [1.0, 0.92, 0.62], 5, 45.0, 0.35, 3.0);
        }
        self.sweep_dead();

        let dir = if let Some((ax, ay)) = self.analog {
            let len = (ax * ax + ay * ay).sqrt();
            if len < 1e-4 {
                (0.0, 0.0)
            } else {
                (ax / len, ay / len)
            }
        } else {
            player::input_dir(self.keys[0], self.keys[1], self.keys[2], self.keys[3])
        };
        let bx = self.player.x;
        let by = self.player.y;
        // Wading through shallow water (rivers/streams) slows you down.
        let wade = tile_at(
            &self.world,
            &mut self.chunks,
            self.player.x.floor() as i32,
            self.player.y.floor() as i32,
        )
        .wadable();
        let move_dt = if wade { dt * 0.55 } else { dt };
        // Rough terrain under the player slows travel (snow especially).
        let speed_mul = match biome {
            TileKind::Snow => 0.7,
            TileKind::Swamp => 0.85,
            TileKind::Sand => 0.9,
            TileKind::Volcanic => 0.82,
            _ => 1.0,
        };
        // During a dodge roll, move in the dodge direction at boosted speed.
        let (move_dir, move_dt2) = if self.player.dodge_timer > 0.0 {
            (self.player.dodge_dir, move_dt * player::DODGE_BOOST)
        } else {
            (dir, move_dt)
        };
        // (edits resolve inline: `move_player` already borrows the player
        // mutably, so `etile`'s whole-`self` borrow cannot be used here).
        let move_offline = self.net.is_none();
        player::move_player(&mut self.player, move_dir, move_dt2, speed_mul, |tx, ty| {
            let tile = if move_offline {
                game::world::edited_tile(&self.edits, &self.world, &mut self.chunks, tx, ty)
            } else {
                tile_at(&self.world, &mut self.chunks, tx, ty)
            };
            !tile.walkable()
                || self
                    .structures
                    .iter()
                    .any(|s| s.tx == tx && s.ty == ty && s.kind.blocks_movement())
                || resource_on(tx, ty, tile).is_some_and(|k| k.blocks_movement())
                    && !self.nodes.is_depleted(tx, ty)
        });
        let moved = ((self.player.x - bx).powi(2) + (self.player.y - by).powi(2)).sqrt();
        self.speed = if dt > 0.0 { moved / dt } else { 0.0 };

        // Footstep SFX: while actually moving, tick on a cadence scaled by speed
        // (faster = quicker steps). Suppressed during a dodge roll. Wading
        // steps splash + ripple instead of thudding.
        self.step_timer -= dt;
        if self.speed > 0.6 && self.player.dodge_timer <= 0.0 && self.step_timer <= 0.0 {
            if wade {
                play_sfx("splash");
                self.spawn_particles(self.player.x, self.player.y, [0.55, 0.75, 0.9], 4, 1.6, 0.5, 2.6);
            } else {
                play_sfx("step");
                // Kicked-up dust while running on land (not while wading).
                if self.speed > 3.0 {
                    self.spawn_particles(
                        self.player.x,
                        self.player.y,
                        [0.62, 0.55, 0.42],
                        1,
                        1.2,
                        0.45,
                        2.2,
                    );
                }
            }
            self.step_timer = (0.42 - (self.speed * 0.02).min(0.18)).max(0.18);
        }

        // Charged heavy telegraph: golden sparks gather around the player
        // while J/K is held past the tap window (melee only).
        if let Some(t0) = self.charge_start {
            let held = self.anim_clock - t0;
            if held > 0.35 && !self.player.weapon.ranged() && self.player.alive {
                let k = ((held - 0.35).min(1.0) * 0.5 + 0.5).min(1.0);
                self.spawn_particles(
                    self.player.x,
                    self.player.y,
                    [1.0, 0.75 + 0.2 * k, 0.3],
                    2,
                    12.0,
                    0.3,
                    2.0 + 1.5 * k,
                );
            }
        }

        // authoritative FPS from real sim steps
        self.fps_acc += 1;
        self.fps_time += dt;
        if self.fps_time >= 0.5 {
            self.fps = self.fps_acc as f32 / self.fps_time;
            self.fps_acc = 0;
            self.fps_time = 0.0;
        }

        } // end outdoors-only world sim
        // camera look-ahead: lead the camera a little in the direction of
        // travel so the player sees what's coming, easing back to center.
        let vx = (self.player.x - self.last_px) / dt.max(1e-4);
        let vy = (self.player.y - self.last_py) / dt.max(1e-4);
        self.last_px = self.player.x;
        self.last_py = self.player.y;
        let lead_target = (vx * 0.35, vy * 0.35);
        let ka = (dt * 3.0).min(1.0);
        self.cam_lead.0 += (lead_target.0 - self.cam_lead.0) * ka;
        self.cam_lead.1 += (lead_target.1 - self.cam_lead.1) * ka;
        let focus = if let Some(int) = &self.interior {
            // Center the room exactly like the player: back the camera off by
            // the viewport offset (mirrors render::focus_target, whose
            // PLAYER_SCREEN_Y is 0.62), or the room lands at the top-left
            // screen corner instead of mid-screen.
            let (sx, sy) = game::iso::world_to_iso(int.bx + int.px, int.by + int.py);
            game::iso::iso_to_world(
                sx - self.viewport[0] / 2.0,
                sy + game::iso::HALF_H - self.viewport[1] * 0.62,
            )
        } else {
            let f = render::focus_target(&self.player, (self.viewport[0], self.viewport[1]));
            (f.0 + self.cam_lead.0, f.1 + self.cam_lead.1)
        };
        player::follow_camera(&mut self.camera, focus, dt);
        self.ensure_visible();
        // Multiplayer: send our input and overlay the authoritative server
        // world on top of this frame's local (predictive) simulation.
        // Interiors included: the input carries our room spot and the
        // snapshot carries the shared room back (see `apply_shared_room`).
        // Surface adoption is gated inside `net_sync` so the room walk
        // itself stays local-only.
        self.net_sync();
        let sprites = self.sprites();
        // While inside a building we draw only the interior sprites (the room) and
        // suppress terrain by passing an empty tile list.
        let tiles: &[_] = if self.interior.is_some() {
            &self.visible_cache.4[..0]
        } else {
            &self.visible_cache.4
        };
        // Movement intensity drives the humanoid walk cycle (0 = standing, 1 = brisk walk).
        let player_walk = (self.speed / 8.0).clamp(0.0, 1.0);
        let mesh_player = if self.interior.is_some() {
            None
        } else {
            Some(&self.player)
        };
        self.quad_count = render::build_tile_mesh(
            &self.world,
            &mut self.chunks,
            &self.edits,
            self.camera,
            (self.viewport[0], self.viewport[1]),
            tiles,
            &sprites,
            mesh_player,
            &mut self.vertices,
            self.anim_clock,
            player_walk,
        );
        // Camera zoom: scale world vertices toward viewport center.
        if (self.zoom - 1.0).abs() > 0.001 {
            let cx = self.viewport[0] * 0.5;
            let cy = self.viewport[1] * 0.5;
            for i in (0..self.vertices.len()).step_by(6) {
                self.vertices[i] = cx + (self.vertices[i] - cx) * self.zoom;
                self.vertices[i + 1] = cy + (self.vertices[i + 1] - cy) * self.zoom;
            }
        }
        // The player quad is always emitted while `player` is Some (it is, in
        // the live loop).
        // Additive 3D path: rebuild the instanced scene from this frame's sim
        // state. The 2.5D vertex stream above is still produced so the legacy
        // renderer, frame dump and readback stats keep working unchanged.
        if self.scene3d.is_some() {
            self.update_3d_scene(&sprites);
        }
    }

    /// Synchronize with the multiplayer server: send this frame's input and
    /// overlay the authoritative snapshot onto our local fields. Single-player
    /// (no `net`) is a no-op. Remote players are rebuilt here and drawn as
    /// humanoid sprites in `sprites()`.
    fn net_sync(&mut self) {
        let client = match self.net.as_ref() {
            Some(c) => c,
            None => return,
        };

        let (mx, my) = match self.analog {
            Some((ax, ay)) => (ax, ay),
            None => player::input_dir(self.keys[0], self.keys[1], self.keys[2], self.keys[3]),
        };
        let input = PlayerInput {
            move_x: mx,
            move_y: my,
            dodge: self.net_dodge,
            attack: self.net_atk,
            harvest: self.net_harvest,
            eat: self.net_eat,
            shoot: self.net_shoot,
            build: self.net_build.take(),
            weapon: self.player.weapon.as_u8(),
            weapon_unlocked: self.player.unlocked,
            enchant: self.player.enchant,
            craft: None,
            // Live room spot while inside (the server simulates the shared
            // room around its occupants); `None` outdoors.
            room: self.interior.as_ref().map(|int| RoomSpot {
                bx: int.htx,
                by: int.hty,
                floor: int.floor,
                x: int.px,
                y: int.py,
            }),
        };
        self.net_dodge = false;
        self.net_atk = false;
        self.net_harvest = false;
        self.net_eat = false;
        self.net_shoot = false;
        client.send_input(&input);

        // Play a one-shot "join" cue the first time the server welcomes us.
        let my_id = match client.id() {
            Some(id) => {
                if self.net_id.is_none() {
                    play_sfx("join");
                    glog("[net] connected to co-op server");
                }
                id
            }
            None => return,
        };
        self.net_id = Some(my_id);
        let snap = match client.sample() {
            Some(s) => s,
            None => return,
        };

        if let Some(lp) = snap.players.iter().find(|p| p.id == my_id) {
            // Inside, the surface body stands where we left it (the server
            // freezes it): only adopt vitals, never the room-external spot.
            if self.interior.is_none() {
                self.player.x = lp.x;
                self.player.y = lp.y;
            }
            self.player.hp = lp.hp;
            self.player.hunger = lp.hunger;
            self.player.stamina = lp.stamina;
            self.player.facing = lp.facing;
            self.player.alive = lp.alive;
        }
        self.apply_shared_room(&snap);

        // Adopt the room's authoritative campaign progress so every co-op player
        // sees the same quest objective and crafting milestone in the HUD.
        // The room's NG+ cycle also drives the local HUD badge (and any local
        // NG scaling) so co-op difficulty reads the same for everyone.
        self.quest.stage = snap.quest_stage;
        self.crafted_iron = snap.iron_crafted;
        self.ng_plus = snap.ng_cycle;

        let mut enemies = Vec::with_capacity(snap.enemies.len());
        for es in &snap.enemies {
            let mut e = Enemy::new(es.x, es.y, es.kind);
            e.hp = es.hp;
            e.facing = es.facing;
            e.state = es.state;
            e.windup = es.windup;
            e.flash = es.flash;
            e.enraged = es.enraged;
            e.phase2_flash = es.phase2_flash;
            enemies.push(e);
        }
        self.enemies.render_sync(enemies);

        self.structures = snap
            .structures
            .iter()
            .map(|s| Structure { tx: s.tx, ty: s.ty, kind: s.kind })
            .collect();
        self.arrows = snap
            .arrows
            .iter()
            .map(|a| Arrow {
                x: a.x,
                y: a.y,
                dx: a.dx,
                dy: a.dy,
                life: 3.0,
                from_player: a.from_player,
                damage: ARROW_DAMAGE,
                tagged: a.from_player,
                piercing: a.piercing,
                struck: Vec::new(),
            })
            .collect();
        self.time_of_day = snap.time_of_day;

        self.remote_players = snap
            .players
            .iter()
            .filter(|p| p.id != my_id)
            .map(|p| {
                let mut pl = Player::new(p.x, p.y);
                pl.hp = p.hp;
                pl.hunger = p.hunger;
                pl.stamina = p.stamina;
                pl.facing = p.facing;
                pl.alive = p.alive;
                (p.id, pl)
            })
            .collect();
    }

    /// Adopt the shared room for the interior we're standing in: the
    /// server's foe roster + loot flags, plus kill/claim events addressed
    /// to us. Each event `seq` pays exactly once — full snapshots replay
    /// recent events, and `seen_room_events` dedupes them.
    fn apply_shared_room(&mut self, snap: &game::sim::SimSnapshot) {
        use game::sim::RoomEvent;
        let (htx, hty, floor, bx, by) = match self.interior.as_ref() {
            Some(i) => (i.htx, i.hty, i.floor, i.bx, i.by),
            None => return,
        };
        let room = match snap
            .rooms
            .iter()
            .find(|r| r.bx == htx && r.by == hty && r.floor == floor)
        {
            Some(r) => r,
            // Server hasn't materialized us yet (Enter still in flight).
            None => return,
        };
        let foes: Vec<Enemy> = room
            .foes
            .iter()
            .map(|f| {
                let mut e = Enemy::new(f.x, f.y, f.kind);
                e.hp = f.hp;
                e.facing = f.facing;
                e.state = f.state;
                e.windup = f.windup;
                e.flash = f.flash;
                e.enraged = f.enraged;
                e.phase2_flash = f.phase2_flash;
                e
            })
            .collect();
        let events = room.events.clone();
        if let Some(int) = self.interior.as_mut() {
            int.loot_taken = room.loot_taken;
            int.foes = foes;
        }
        let my_id = self.net_id;
        for ev in &events {
            match ev {
                RoomEvent::Kill { seq, killer, kind, x, y }
                    if Some(*killer) == my_id =>
                {
                    if !self.seen_room_events.insert(((htx, hty, floor), *seq)) {
                        continue;
                    }
                    play_sfx("enemydie");
                    self.spawn_particles(bx + x, by + y, [1.0, 0.85, 0.4], 6, 38.0, 0.28, 3.0);
                    let xp = kind.xp();
                    let gained = self.player.add_xp(xp);
                    let mut msg = format!("Slew {} (+{xp}xp)", kind.name());
                    for it in kind.drops() {
                        self.inventory.add(it, 1);
                        msg.push_str(&format!(", +1 {}", it.name()));
                    }
                    toast(&msg);
                    if gained > 0 {
                        play_sfx("levelup");
                        toast(&format!("Level up! You are now level {}", self.player.level));
                    }
                }
                RoomEvent::Claim { seq, claimer, item, n, xp }
                    if Some(*claimer) == my_id =>
                {
                    if !self.seen_room_events.insert(((htx, hty, floor), *seq)) {
                        continue;
                    }
                    self.inventory.add(*item, *n);
                    let gained = self.player.add_xp(*xp);
                    play_sfx("pickup");
                    if *xp > 0 {
                        toast(&format!("You cracked the vault! +{n} {} and +{xp}xp", item.name()));
                    } else {
                        toast(&format!("Claimed the pantry: +{n} {}", item.name()));
                    }
                    if gained > 0 {
                        play_sfx("levelup");
                        toast(&format!("Level up! You are now level {}", self.player.level));
                    }
                }
                _ => {}
            }
        }
    }

    /// Recompute the visible-tile list only when the camera or viewport
    /// changes; otherwise reuse the cached set (avoids sorting ~2400 tiles
    /// multiple times per frame).
    fn ensure_visible(&mut self) {
        let key = (
            self.camera.x as i32,
            self.camera.y as i32,
            self.viewport[0] as i32,
            self.viewport[1] as i32,
        );
        if self.visible_cache.0 != key.0
            || self.visible_cache.1 != key.1
            || self.visible_cache.2 != key.2
            || self.visible_cache.3 != key.3
        {
            self.visible_cache = (
                key.0,
                key.1,
                key.2,
                key.3,
                render::visible_tiles(self.camera, (self.viewport[0], self.viewport[1])),
            );
        }
    }

    /// Resource nodes + structures + enemies visible in the current view.
    /// Resource/decor sprites come from the per-chunk cache (resolved once at
    /// generation), so we iterate the few visible chunks instead of re-hashing
    /// ~2400 tiles every frame.
    fn sprites(&mut self) -> Vec<Sprite> {
        if let Some(int) = &self.interior {
            return self.interior_sprites(int);
        }
        let mut sprites = Vec::new();
        // Visible chunk range (matches the tile range used by `visible_tiles`).
        let r = ((self.viewport[0] / HALF_W + self.viewport[1] / HALF_H) / 2.0).ceil() as i32 + 2;
        let min_cx = ((self.camera.x as i32) - r).div_euclid(CHUNK_SIZE);
        let max_cx = ((self.camera.x as i32) + r).div_euclid(CHUNK_SIZE);
        let min_cy = ((self.camera.y as i32) - r).div_euclid(CHUNK_SIZE);
        let max_cy = ((self.camera.y as i32) + r).div_euclid(CHUNK_SIZE);
        for cx in min_cx..=max_cx {
            for cy in min_cy..=max_cy {
                let chunk = self.chunks.get(&self.world, cx * CHUNK_SIZE, cy * CHUNK_SIZE);
                for &(tx, ty, kind) in &chunk.resources {
                    if !self.nodes.is_depleted(tx, ty) {
                        let mut sp = kind.sprite(tx, ty);
                        // Harvest wobble (see `game::resources::shake_offset`).
                        if let Some(sh) = self.node_shake.get(&(tx, ty)) {
                            sp.x += game::resources::shake_offset(*sh, tx, ty);
                        }
                        sprites.push(sp);
                    }
                }
                for &(tx, ty, kind) in &chunk.decor {
                    sprites.push(kind.sprite(tx, ty));
                }
            }
        }
        for s in &self.structures {
            // Town build-in: while the in-world reveal is still ramping, hold back
            // (tx,ty) buildings whose staggered threshold hasn't been reached, so the
            // city appears to rise into place on first arrival.
            if self.town_build_t < 1.0 && self.is_town_tile(s.tx, s.ty) {
                let reveal = portal_reveal_at(s.tx, s.ty);
                if self.town_build_t < reveal {
                    continue;
                }
            }
            if s.kind == StructureKind::Chest && self.opened_chests.contains(&(s.tx, s.ty)) {
                sprites.push(Sprite::new(s.tx, s.ty, [0.40, 0.26, 0.10], 16.0, 12.0, 6.0));
            } else {
                sprites.push(s.kind.sprite(s.tx, s.ty));
                // Puddle reflections during rain/storm under buildings.
                if self.weather == 1 || self.weather == 3 {
                    if matches!(
                        s.kind,
                        StructureKind::House
                            | StructureKind::Cabin
                            | StructureKind::Hut
                            | StructureKind::Inn
                            | StructureKind::Barn
                            | StructureKind::Watchtower
                    ) {
                        let mut puddle = game::render::Sprite::new(
                            s.tx,
                            s.ty,
                            [0.65, 0.75, 0.88],
                            HALF_W * 0.85,
                            HALF_H * 0.85,
                            0.01,
                        );
                        puddle.alpha = 0.18;
                        sprites.push(puddle);
                    }
                }
            }
        }
        // Hoisted: this loop borrows `self.enemies`, so the clock for the
        // boss-telegraph throbs below must be copied before the loop is built.
        let tick = self.anim_clock;
        for e in self.enemies.enemies() {
            let hp_frac = (e.hp / e.kind.max_hp()).clamp(0.0, 1.0);
            let mut sp = e.kind.sprite(e.x, e.y, hp_frac, e.facing);
            // Aggro pulse ring for chasing enemies (red, fading with flash).
            if e.state == AiState::Chase && e.flash > 0.25 {
                let pulse = e.flash * 0.7;
                let mut ring = game::render::Sprite::new(
                    e.x.floor() as i32,
                    e.y.floor() as i32,
                    [1.0, 0.25, 0.25],
                    sp.half_w * (1.25 + pulse * 0.35),
                    sp.half_h * (1.25 + pulse * 0.35),
                    0.02,
                );
                // Keep ring tile-aligned to enemy's tile center, preserve x/y.
                ring.x = e.x;
                ring.y = e.y;
                ring.alpha = 0.22 + pulse * 0.28;
                sprites.push(ring);
            }
            let f = e.flash.min(1.0);
            if f > 0.0 {
                sp.color = [
                    sp.color[0] + (1.0 - sp.color[0]) * f,
                    sp.color[1] + (1.0 - sp.color[1]) * f,
                    sp.color[2] + (1.0 - sp.color[2]) * f,
                ];
            }
            // Wind-up telegraph: as the strike nears, the figure flushes red so
            // the player gets a clear dodge cue before contact damage lands.
            if e.windup > 0.0 {
                let t = (e.windup / WINDUP).clamp(0.0, 1.0);
                sp.color = [
                    sp.color[0] + (1.0 - sp.color[0]) * 0.6 * t,
                    sp.color[1] * (1.0 - 0.45 * t),
                    sp.color[2] * (1.0 - 0.45 * t),
                ];
            }
            // Daylight scorch: nocturnal undead caught in the sun flush ember-orange.
            let b = e.burn.min(1.0);
            if b > 0.0 {
                sp.color = [
                    sp.color[0] * (1.0 - b) + 1.0 * b,
                    sp.color[1] * (1.0 - b) + 0.45 * b,
                    sp.color[2] * (1.0 - b) + 0.15 * b,
                ];
            }
            // Drive walk-cycle animation: idle enemies breathe; chasing ones
            // stride, attackers plant (the lunge carries the motion), fleeing
            // foes sprint. Brutes lean on the charge (fast dash) over the
            // walk so the dash reads as a burst, not a stroll.
            sp.walk = match e.state {
                AiState::Idle => 0.15,
                AiState::Attack => 0.12,
                AiState::Flee => 1.0,
                _ => {
                    if e.kind == EnemyKind::Brute && e.charge_t > 0.0 {
                        1.0
                    } else {
                        0.9
                    }
                }
            };
            // Attack lunge: ramps up as the wind-up completes (the strike lands
            // when windup reaches 0), so melee foes visibly lunge on contact.
            sp.attack = if e.windup > 0.0 {
                1.0 - (e.windup / WINDUP).clamp(0.0, 1.0)
            } else {
                0.0
            };
            // Authored-clip state for the 3D pass: mirror the AI state, with
            // the hit flash and a corpse taking priority over locomotion.
            sp.anim = if e.hp <= 0.0 {
                AnimState::Death
            } else if f > 0.25 {
                AnimState::Hurt
            } else if e.windup > 0.0 {
                AnimState::Attack
            } else {
                match e.state {
                    AiState::Idle => AnimState::Idle,
                    AiState::Chase => AnimState::Walk,
                    AiState::Flee => AnimState::Run,
                    AiState::Attack => AnimState::Attack,
                }
            };
            // Per-boss strike telegraph: a kind-specific tell that swells as
            // the wind-up completes, so each guardian reads differently in its
            // dodge window. Enraged bosses throb twice as fast.
            if e.windup > 0.0 && e.kind.telegraph() != Telegraph::None {
                let prog = telegraph_progress(e.windup);
                let rate = if e.enraged { 2.0 } else { 1.0 };
                let throb = (tick * 6.0 * rate).sin() * 0.5 + 0.5;
                let mut tell = |x: f32, y: f32, hw: f32, hh: f32, lift: f32, col: [f32; 3], alpha: f32| {
                    let mut s = Sprite::new_center(x, y, col, hw, hh, lift)
                        .with_style(SpriteStyle::Generic);
                    s.alpha = alpha.clamp(0.0, 1.0);
                    sprites.push(s);
                };
                match e.kind.telegraph() {
                    Telegraph::None => {}
                    Telegraph::Lunge => {
                        let col = if e.enraged { [1.0, 0.15, 0.05] } else { [1.0, 0.3, 0.2] };
                        tell(e.x, e.y, sp.half_w * (1.5 + prog * 0.5), sp.half_h * (1.5 + prog * 0.5), 0.02, col, 0.22 + 0.30 * prog);
                    }
                    Telegraph::StingRaise => {
                        // Venom stinger rising overhead + a dripping glob.
                        tell(e.x, e.y, 5.0 + prog * 4.0, 6.0 + prog * 5.0, 30.0 + prog * 16.0, [0.75, 0.3, 0.95], 0.5 + 0.4 * prog);
                        tell(e.x + 4.0, e.y, 2.0 + throb * 1.5, 2.0 + throb * 1.5, 22.0 + prog * 10.0, [0.6, 0.9, 0.3], 0.6);
                    }
                    Telegraph::IceSwell => {
                        // Three ice shards orbiting outward as the slam charges.
                        for i in 0..3 {
                            let ang = tick * 2.0 * rate + i as f32 * std::f32::consts::TAU / 3.0;
                            let r = 0.9 + prog * 0.7;
                            tell(
                                e.x + ang.cos() * r,
                                e.y + ang.sin() * r,
                                4.0 + prog * 3.5,
                                5.0 + prog * 4.0,
                                6.0,
                                [0.6, 0.85, 1.0],
                                0.55,
                            );
                        }
                    }
                    Telegraph::ThroatPuff => {
                        // Toxic throat sac inflating toward the player.
                        let len = (e.facing.0 * e.facing.0 + e.facing.1 * e.facing.1).sqrt().max(1e-4);
                        tell(
                            e.x + e.facing.0 / len * (0.7 + prog * 0.5),
                            e.y + e.facing.1 / len * (0.7 + prog * 0.5),
                            5.0 + prog * 8.0,
                            5.0 + prog * 8.0,
                            10.0,
                            [0.4, 0.9, 0.3],
                            0.4 + 0.35 * prog,
                        );
                    }
                    Telegraph::TidalRing => {
                        tell(e.x, e.y, sp.half_w * (1.2 + prog * 0.9), sp.half_h * (1.2 + prog * 0.9), 0.02, [0.3, 0.9, 0.85], 0.3 + 0.3 * prog);
                    }
                    Telegraph::SlamRing => {
                        // Double shockwave: inner ring collapses in, outer bursts out.
                        tell(e.x, e.y, 17.0 - prog * 8.0, 17.0 - prog * 8.0, 0.02, [0.8, 0.75, 0.7], 0.45);
                        tell(e.x, e.y, 10.0 + prog * 15.0, 10.0 + prog * 15.0, 0.02, [0.9, 0.85, 0.8], 0.25 + 0.25 * throb);
                    }
                    // The phase-two entrance burst is drawn from
                    // `phase2_flash` below, independent of the wind-up tell.
                    Telegraph::EnrageBurst => {}
                }
            }
            // Phase-two entrance tell: a distinct expanding ring when the
            // guardian crosses its own HP threshold. It fades over 1.5s while
            // the boss's speed / cooldown / damage have already changed.
            if e.phase2_flash > 0.0 && e.kind.phase2_telegraph() == Telegraph::EnrageBurst {
                let p = 1.0 - e.phase2_flash.clamp(0.0, 1.0);
                let col = e.kind.color();
                let r = 10.0 + p * 26.0;
                let mut ring = Sprite::new_center(e.x, e.y, col, r, r * 0.5, 0.03)
                    .with_style(SpriteStyle::Generic);
                ring.alpha = 0.7 * e.phase2_flash.clamp(0.0, 1.0);
                sprites.push(ring);
                let mut core = Sprite::new_center(
                    e.x,
                    e.y,
                    [1.0, 0.85, 0.35],
                    sp.half_w * 1.2,
                    sp.half_h * 1.2,
                    0.04,
                )
                .with_style(SpriteStyle::Generic);
                core.alpha = 0.35 * e.phase2_flash.clamp(0.0, 1.0);
                sprites.push(core);
            }
            // Flash is already baked into sp.color above; keep the generic path idle.
            sp.flash = 0.0;
            sprites.push(sp);
            // hp bar: dark framed plate + colored fill, floating above the figure
            let bar_lift = match e.kind {
                EnemyKind::Boss => 54.0,
                EnemyKind::Slime => 18.0,
                EnemyKind::Skeleton => 22.0,
                EnemyKind::Goblin => 22.0,
                EnemyKind::Bat => 12.0,
                EnemyKind::Spider => 14.0,
                EnemyKind::Imp => 14.0,
                EnemyKind::Ogre => 28.0,
                EnemyKind::Wraith => 24.0,
                EnemyKind::Stoneslinger => 24.0,
                EnemyKind::Colossus => 64.0,
                EnemyKind::ScorpionQueen => 52.0,
                EnemyKind::FrostGolem => 58.0,
                EnemyKind::ToadKing => 66.0,
                EnemyKind::OceanLeviathan => 56.0,
                EnemyKind::Brute => 30.0,
                EnemyKind::Stormcaller => 48.0,
                EnemyKind::Wolf => 16.0,
                EnemyKind::Archer => 24.0,
                EnemyKind::Raider => 24.0,
            };
            sprites.push(
                Sprite::new_center(e.x, e.y, [0.0, 0.0, 0.0], 11.0, 2.5, bar_lift)
                    .with_style(SpriteStyle::HpBack),
            );
            sprites.push(
                Sprite::new_center(
                    e.x,
                    e.y,
                    [1.0 - hp_frac, hp_frac, 0.1],
                    11.0 * hp_frac.max(0.05),
                    2.5,
                    bar_lift,
                )
                .with_style(SpriteStyle::HpFill),
            );
        }
        // Remote multiplayer players: humanoid figures, each tinted a distinct
        // hue from their server id (and a small HP plate) so allies are easy to
        // tell apart at a glance.
        for (id, rp) in &self.remote_players {
            if !rp.alive {
                continue;
            }
            let hue = ((*id * 47) % 360) as f32;
            let col = hsv_to_rgb(hue, 0.6, 1.0);
            sprites.push(
                Sprite::new_center(rp.x, rp.y, col, 16.0, 22.0, 0.0)
                    .with_style(SpriteStyle::Humanoid)
                    .with_facing(rp.facing)
                    .with_walk(0.6)
                    .with_anim(AnimState::Walk),
            );
            sprites.push(
                Sprite::new_center(rp.x, rp.y, [0.0, 0.0, 0.0], 11.0, 2.5, 28.0)
                    .with_style(SpriteStyle::HpBack),
            );
            let hp01 = (rp.hp / 100.0).clamp(0.0, 1.0);
            sprites.push(
                Sprite::new_center(rp.x, rp.y, [1.0 - hp01, hp01, 0.1], 11.0 * hp01.max(0.05), 2.5, 28.0)
                    .with_style(SpriteStyle::HpFill),
            );
        }
        for a in &self.arrows {
            sprites.push(
                Sprite::new_center(a.x, a.y, [0.95, 0.90, 0.85], 5.0, 2.0, 0.0)
                    .with_facing((a.dx, a.dy))
                    .with_style(SpriteStyle::Arrow),
            );
        }
        // ground loot: small bobbing diamonds tinted by item kind
        for l in &self.loot {
            let bob = (l.phase.sin() * 2.0).max(0.0);
            let mut sp = Sprite::new_center(l.x, l.y, l.kind.color(), 7.0, 7.0, 6.0 + bob)
                .with_style(SpriteStyle::Generic);
            sp.alpha = 1.0;
            sprites.push(sp);
            // bright core
            let mut core = Sprite::new_center(l.x, l.y, [1.0, 1.0, 1.0], 2.5, 2.5, 7.0 + bob)
                .with_style(SpriteStyle::Generic);
            core.alpha = 0.8;
            sprites.push(core);
        }
        // weapon drops: bobbing diamonds tinted by weapon color
        for w in &self.weapon_loot {
            let bob = (w.phase.sin() * 2.0).max(0.0);
            let mut sp = Sprite::new_center(w.x, w.y, w.kind.color(), 9.0, 9.0, 7.0 + bob)
                .with_style(SpriteStyle::Generic);
            sp.alpha = 1.0;
            sprites.push(sp);
            let mut core = Sprite::new_center(w.x, w.y, [1.0, 1.0, 1.0], 3.0, 3.0, 8.0 + bob)
                .with_style(SpriteStyle::Generic);
            core.alpha = 0.85;
            sprites.push(core);
        }
        for p in &self.particles {
            let a = (p.life / p.max_life).clamp(0.0, 1.0);
            let mut ps = Sprite::new_center(p.x, p.y, p.color, p.size, p.size, 4.0)
                .with_style(SpriteStyle::Generic);
            ps.alpha = a;
            sprites.push(ps);
        }
        // Townsfolk: humanoid figures tinted by role, with a walk cycle driven by
        // their wander state. Guards wear helmet + sword + shield; golems are
        // bulky stone sentinels with a club — both clearly distinct from villagers.
        for n in &self.npcs {
            let (style, hw, hh) = match n.kind {
                NpcKind::Guard => (SpriteStyle::Guard, 9.0, 22.0),
                NpcKind::Golem => (SpriteStyle::Golem, 11.0, 28.0),
                _ => (SpriteStyle::Humanoid, 7.5, 17.0),
            };
            // The AI state (not the bob phase in `n.walk`) decides which
            // authored clip a townsfolk plays: patrol/wander/alert walk,
            // fleeing runs, greetings/trade/sleep stay on the idle loop.
            let anim_state = match n.state {
                NpcState::Wander | NpcState::Patrol | NpcState::Alert => AnimState::Walk,
                NpcState::Flee => AnimState::Run,
                _ => AnimState::Idle,
            };
            sprites.push(
                Sprite::new_center(n.x, n.y, n.kind.color(), hw, hh, 0.0)
                    .with_style(style)
                    .with_facing(n.facing)
                    .with_walk((n.walk * 0.15).min(1.0))
                    .with_anim(anim_state),
            );
        }
        // build-mode ghost preview: a translucent tinted copy of the selected
        // structure on the tile under the cursor — green if it can be placed,
        // red if blocked/occupied/too expensive.
        self.build_ghost = None;
        if let Some(kind) = self.build_mode {
            if let Some((mx, my)) = self.mouse_screen {
                let (wx, wy) = iso_to_world(mx, my);
                let tx = (wx + self.camera.x).floor() as i32;
                let ty = (wy + self.camera.y).floor() as i32;
                let valid = self.can_place(kind, tx, ty);
                self.build_ghost = Some((kind, tx, ty, valid));
                // Big tile highlight ring under the ghost — larger and more visible.
                let mut ring = game::render::Sprite::new(tx, ty, [1.0, 0.92, 0.35], HALF_W * 1.1, HALF_H * 1.1, 0.05);
                ring.color = if valid { [0.35, 1.0, 0.45] } else { [1.0, 0.35, 0.35] };
                ring.alpha = 0.35;
                sprites.push(ring);
                let mut g = kind.sprite(tx, ty);
                g.color = if valid { [0.35, 1.0, 0.45] } else { [1.0, 0.35, 0.35] };
                g.alpha = 0.82;
                // Ghost slightly larger for clear placement.
                g.half_w *= 1.08;
                g.half_h *= 1.08;
                sprites.push(g);
            }
        }
        sprites
    }

    /// Campfire point lights in screen pixels: [x, y, intensity, radius, r, g, b, 0] per slot.
    fn light_data(&self) -> [f32; LIGHT_FLOATS] {
        let mut data = [0.0f32; LIGHT_FLOATS];
        // Slot 0 is reserved for the player's lantern-like aura (see below);
        // world lights fill the remaining slots.
        let mut n = 1;
        // The player carries a soft, cool lantern-like aura so they stay
        // readable at night and exploring feels atmospheric. Slot 0 is reserved
        // for it; world lights fill the remaining slots.
        {
            let (sx, sy) = game::iso::world_to_iso(
                self.player.x - self.camera.x,
                self.player.y - self.camera.y,
            );
            let pflick = 0.9 + 0.1 * (self.anim_clock * 6.0).sin();
            data[0..4].copy_from_slice(&[sx, sy, 0.32 * pflick, 66.0]);
            data[4..8].copy_from_slice(&[0.85, 0.78, 0.55, 0.0]);
        }
        for s in self
            .structures
            .iter()
            .filter(|s| s.kind.emits_light())
        {
            if n >= MAX_LIGHTS {
                break;
            }
            let (sx, sy) = game::iso::world_to_iso(
                s.tx as f32 + 0.5 - self.camera.x,
                s.ty as f32 + 0.5 - self.camera.y,
            );
            let (mut intensity, radius, rgb) = match s.kind {
                StructureKind::Lantern => (0.40, 70.0, [1.0, 0.80, 0.40]),
                StructureKind::Brazier => (0.70, 120.0, [1.0, 0.50, 0.20]),
                _ => (0.55, 90.0, [1.0, 0.62, 0.28]),
            };
            // Warm, irregular candle flicker: two detuned sines per fixture so the
            // whole lit scene gently breathes instead of sitting at a flat brightness.
            let seed = s.tx as f32 * 0.7 + s.ty as f32 * 1.3;
            let flick = 0.82
                + 0.18
                    * ((self.anim_clock * 9.0 + seed).sin() * 0.6
                        + (self.anim_clock * 17.0 + seed * 2.1).sin() * 0.4)
                    .clamp(-1.0, 1.0);
            intensity *= flick;
            let slot = n * 8;
            data[slot..slot + 4].copy_from_slice(&[sx, sy, intensity, radius]);
            data[slot + 4..slot + 8].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 0.0]);
            n += 1;
        }
        data
    }

    fn record_pass(&self, view: &wgpu::TextureView, encoder: &mut wgpu::CommandEncoder) {
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tile_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.05,
                        g: 0.07,
                        b: 0.11,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if self.quad_count > 0 {
            rp.set_pipeline(&self.pipeline);
            rp.set_bind_group(0, &self.bind_group, &[]);
            rp.set_vertex_buffer(0, self.vertex_buffer.buffer.slice(..));
            rp.draw(0..self.quad_count * 6, 0..1);
        }
    }

    /// Force a readback on the next frame if one isn't already in flight.
    pub fn trigger_readback(&mut self) {
        READBACK_INFLIGHT.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Last completed readback result (or "pending"/"no app").
    pub fn readback_stats(&self) -> String {
        READBACK.lock().unwrap().clone()
    }

    pub fn render(&mut self) {
        // Minimal screen-shake: offset the camera by a tiny, fast-flickering
        // amount while `shake` is active, then restore it before returning so the
        // next frame's follow-camera logic starts from a clean position.
        let (shake_x, shake_y) = if self.shake > 0.001 {
            (
                (self.anim_clock * 47.0).sin() * self.shake * 0.5,
                (self.anim_clock * 53.0 + 1.3).sin() * self.shake * 0.5,
            )
        } else {
            (0.0, 0.0)
        };
        self.camera.x += shake_x;
        self.camera.y += shake_y;
        self.write_uniforms();
        if self.quad_count > 0 {
            self.vertex_buffer.upload(&self.queue, &self.vertices);
        }
        if self.frames <= 2 {
            glog(&format!(
                "[gfx] first render: quads={} viewport=({:.0},{:.0})",
                self.quad_count, self.viewport[0], self.viewport[1]
            ));
        }

        // Prefer presenting directly to the WebGPU surface (#game): a single GPU
        // present per frame that never stalls. The read-back-to-#blit path is
        // only a fallback for environments where the surface can't reach the
        // screen (e.g. SwiftShader where present() is a no-op). Forcing it
        // unconditionally made the whole game freeze on normal GPUs, because the
        // readback buffer stayed busy and frames were skipped.
        let surface_tex: Option<wgpu::SurfaceTexture> = if GPU_IMPORT_BROKEN
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            // A driver/compositor that cannot import the swapchain texture must
            // not acquire it at all — use the offscreen + readback path.
            if self.backend_mode != 2 {
                self.backend_mode = 2;
                self.using_blit = true;
                set_backend("blit");
            }
            None
        } else {
            let frame = self.surface.get_current_texture();
            match frame {
                wgpu::CurrentSurfaceTexture::Success(f) => Some(f),
                wgpu::CurrentSurfaceTexture::Suboptimal(f) => Some(f),
                // Momentarily unavailable (tab hidden / vsync timeout): keep the
                // last presented frame on screen.
                wgpu::CurrentSurfaceTexture::Timeout
                | wgpu::CurrentSurfaceTexture::Occluded => None,
                // Genuinely broken surface: drop to the blit readback fallback.
                _ => {
                    if self.backend_mode != 2 {
                        self.backend_mode = 2;
                        self.using_blit = true;
                        set_backend("blit");
                    }
                    None
                }
            }
        };

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame_encoder"),
            });

        if let Some(f) = surface_tex {
            // The WebGPU surface may not composite on this browser, but its
            // backing is still drawable — so we present (to recycle the
            // swapchain) and then copy it onto the 2D #blit canvas with a fast
            // GPU->GPU `drawImage`, avoiding the slow GPU->CPU readback entirely.
            let view = f.texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.record_frame(&view, &mut encoder);
            let cmd = encoder.finish();
            self.queue.submit([cmd]);
            self.queue.present(f);
            if FORCE_GPU.load(std::sync::atomic::Ordering::Relaxed) {
                // EXPERIMENT (?gpu): trust that the surface composites and show
                // it directly, skipping the per-frame readback that stalls fps.
                if self.backend_mode != 1 {
                    self.backend_mode = 1;
                    self.using_blit = false;
                    set_backend("gpu");
                }
            } else {
                blit_via_draw(
                    self.config.width,
                    self.config.height,
                    self.time_of_day,
                    self.anim_clock,
                    self.weather,
                    self.player.hp / 100.0,
                    self.hurt_flash,
                );
                if self.backend_mode != 2 {
                    self.backend_mode = 2;
                    self.using_blit = true;
                    set_backend("blit");
                }
            }
        } else if self.backend_mode == 2 {
            // Blit fallback: render to the offscreen target and read it back to
            // the 2D #blit canvas (only used when the surface can't present).
            let off_view = self
                .offscreen
                .create_view(&wgpu::TextureViewDescriptor::default());
            self.record_frame(&off_view, &mut encoder);

            // We reuse ONE readback buffer instead of allocating a fresh one every
            // frame. If the buffer is still mapped from the previous frame we skip
            // this frame's readback (cheaply presenting the last picture) rather
            // than double-mapping.
            let width = self.config.width;
            let height = self.config.height;
            let bytes_per_row = ((width * 4 + 255) / 256) * 256;

            let need_new = match &self.readback_buffer {
                Some(b) => b.size() != bytes_per_row as u64 * height as u64,
                None => true,
            };
            if need_new {
                self.readback_buffer = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("readback"),
                    size: bytes_per_row as u64 * height as u64,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }));
                self.readback_busy.store(false, std::sync::atomic::Ordering::Relaxed);
            }

            let cmd = encoder.finish();
            if !self.readback_busy.load(std::sync::atomic::Ordering::Relaxed) {
                self.readback_busy.store(true, std::sync::atomic::Ordering::Relaxed);
                let buf = self.readback_buffer.as_ref().unwrap().clone();
                let busy = self.readback_busy.clone();
                let tod = self.time_of_day;
                let aclock = self.anim_clock;
                let weather = self.weather;
                let mut enc = self
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("readback_encoder"),
                    });
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.offscreen,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buf,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(bytes_per_row),
                            rows_per_image: Some(height),
                        },
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
                let rc = enc.finish();
                let hp01 = self.player.hp / 100.0;
                let hurt01 = self.hurt_flash;
                rc.map_buffer_on_submit(
                    &buf.clone(),
                    wgpu::MapMode::Read,
                    ..,
                    move |res| {
                        match res {
                            Ok(()) => {
                                if let Ok(data) = buf.slice(..).get_mapped_range() {
                                    blit_to_2d_canvas(
                                        &data,
                                        width,
                                        height,
                                        bytes_per_row,
                                        tod,
                                        aclock,
                                        weather,
                                        hp01,
                                        hurt01,
                                    );
                                    drop(data);
                                    *READBACK.lock().unwrap() = String::from("blitted");
                                } else {
                                    *READBACK.lock().unwrap() = String::from("mapped but no range");
                                }
                                buf.unmap();
                            }
                            Err(e) => {
                                *READBACK.lock().unwrap() = format!("map error: {e}");
                                buf.unmap();
                            }
                        }
                        busy.store(false, std::sync::atomic::Ordering::Relaxed);
                    },
                );
                self.queue.submit([cmd, rc]);
            } else {
                // Previous readback still in flight: just present this render.
                self.queue.submit([cmd]);
            }
        } else {
            // Surface transiently unavailable (Timeout/Occluded): nothing to
            // present this frame; drop the encoder so the last frame persists.
            drop(encoder);
        }

        // Heartbeat for smoke-testing live renders (once a minute, not once
        // a second — console spam costs frames on some machines).
        if self.frames % 3600 == 0 {
            glog(&format!(
                "[gfx] heartbeat #{} quads={} backend={}",
                self.frames,
                self.quad_count,
                if self.using_blit { "blit" } else { "gpu" }
            ));
        }

        // Restore the camera so the shake offset doesn't leak into next frame.
        self.camera.x -= shake_x;
        self.camera.y -= shake_y;
    }

    /// Request a one-off readback + #blit (used by the screenshot key).
    pub fn request_capture(&mut self) {
        self.capture_requested = true;
    }
}

fn create_offscreen(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Read the desired backing size without touching the canvas. Callers that
/// actually change size set width/height exactly once and configure once.
fn canvas_size(_canvas: &HtmlCanvasElement) -> (u32, u32, f64) {
    let window = web_sys::window().unwrap();
    let dpr = window.device_pixel_ratio();
    let width = (window.inner_width().unwrap().as_f64().unwrap() * dpr).round() as u32;
    let height = (window.inner_height().unwrap().as_f64().unwrap() * dpr).round() as u32;
    (width.max(1), height.max(1), dpr)
}

fn resize_canvas(canvas: &HtmlCanvasElement) -> (u32, u32) {
    let (width, height, dpr) = canvas_size(canvas);
    canvas.set_width(width);
    canvas.set_height(height);
    let _ = canvas.set_attribute(
        "style",
        &format!(
            "width:{}px;height:{}px",
            width as f64 / dpr,
            height as f64 / dpr
        ),
    );
    (width, height)
}

fn create_uniforms(device: &wgpu::Device) -> (wgpu::Buffer, wgpu::BindGroup) {
    const UNIFORM_BYTES: u64 = (8 + LIGHT_FLOATS) as u64 * 4;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("uniforms"),
        size: UNIFORM_BYTES,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let layout = create_bind_group_layout(device);
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("uniform_group"),
        layout: &layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });
    (buffer, group)
}

fn create_pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("tile_shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = create_pipeline_layout(device, &create_bind_group_layout(device));
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("tile_pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: VERTEX_STRIDE,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_pipeline_layout(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("tile_pipeline_layout"),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    })
}

fn create_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("uniform_layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new((8 + LIGHT_FLOATS) as u64 * 4),
            },
            count: None,
        }],
    })
}
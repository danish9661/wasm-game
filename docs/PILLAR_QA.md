# Pillar QA — plain grey column rebuild

Scope: `pillar.glb` and `kit_pillar.glb` only. No engine, build or metrics files
were changed. No commit.

## Identification

The two supplied screenshots use opposite render modes:

* `vw_07_3d.png` is the **2.5D sprite** view. Its tall grey tower at left
  (`course bands + three arrow slits + door + gold beacon`) is the procedural
  `watchtower` sprite in `game/src/elements/house.rs`; the small grey plinths
  with stacked diamonds at the right edge are procedural `Statue` sprites
  (`game/src/elements/statue.rs`). Both are generated in Rust, not from GLBs,
  and are outside this task's edit scope.
* `vw_02_game_2d.png` is the **3D glTF** view (`Digit3` toggles *from* 3D *to*
  sprites). `web/src/renderer.rs::scene_model_for` maps
  `SpriteStyle::Pillar -> "pillar"`, so the plain grey waystones standing in
  that scene are `assets/models/pillar.glb`. The other plain slim column in the
  family is the one-storey architecture piece `assets/models/kit_pillar.glb`
  (a 56-tri unbanded shaft before this change).

Candidates rendered headless at gameplay scale for comparison (player beside
each): `pillar`, `kit_pillar`, `statue`, `sandstone_pillar`, `ice_spire`,
`obsidian_spire`, `town_clock`, `street_lamp`, `signpost`, `street_bollard`,
`spike`, `watchtower`, `ruin_tower`, `dungeon_broken_pillar`, `ruin_colonnade`,
`dungeon_gate`, `well`, `ice_crystal`, `totem`, `healing_totem`, `torch`,
`banner`, `altar`. Only `pillar` and `kit_pillar` matched "plain grey column
with a thin dark band/slit near the top".

Frame dumps from the live game confirmed `Pillar` is a common world sprite
(80 instances in a fresh world), so the GLB change is visible throughout the
3D view.

## What changed

Both models are rebuilt in `scripts/blender/pillar_refine.py`, which is called
by `gen_nature.py` (`build_pillar`) and `gen_kit_expansion.py` (standalone
`kit_pillar`; interior corner columns keep the cheap Frame builder). The
finish step bakes part transforms, applies a single 80°-limited bevel to the
silhouette parts, joins, recalculates normals, applies weighted normals, forces
flat shading, smart-packs UV0 and rebases to base z = 0 / centred X/Y.
Materials are palette-only Principled colours; no textures, no new hues.

* `pillar.glb`: stepped chamfered foot, tapered eight-sided shaft with two
  carved courses and three flutes, a recessed niche with a warm gold emissive
  inlay replacing the old dark slit, a chamfered capital/abacus and a gold
  finial. 120 -> 294 tris; 0.56 x 0.56 x 1.57 u (was 1.59 u, -1.3%).
* `kit_pillar.glb`: stepped chamfered foot, six-sided shaft with three collar
  bands, two flutes, a dark sigil recess with an emissive gold inlay at eye
  height, a neck and gold finial. 56 -> 290 tris; 0.30 x 0.30 x 2.50 u
  (height unchanged).

## Evidence and checks

* Gameplay-scale before/after render: `docs/qa-evidence/pillar_preview_after.png`
  (same copy at `/tmp/opencode/pillar_after.png`).
* `python3 scripts/verify_models.py --quiet --json /tmp/opencode/pillar_metrics_after.json
  --md /tmp/opencode/pillar_ASSET_METRICS_after.md`:
  **1276 GLBs: 1276 passed, 0 failed**. The two rebuilt models pass with base
  0.000, centre X/Z +0.000, 294 / 290 tris, 5 / 6 materials, no violations.
  Output paths were redirected so the tracked `assets/models/metrics.json` and
  `docs/ASSET_METRICS.md` were not touched.
* `assets/previews/nature.png` and `assets/previews/kit_expansion.png` are the
  family sheets that contain these models. They were **not** overwritten:
  regenerating them requires a full family generator run, which would rewrite
  every GLB in those families and exceed this task's file scope. The QA
  cell render above is the updated preview evidence for the two changed
  assets.

## Note on the 2D sprites

The plain grey `Pillar` and `Statue` art in the sprite view comes from Rust
procedural sprites in `game/src/elements/`; changing those requires a separate
task with `game/src` in scope. The 3D GLB counterparts are now refined.

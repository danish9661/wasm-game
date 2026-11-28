# Skinned player asset (GPU skinning)

`assets/models/skinned/player_skinned.glb` is a **real skinned mesh**, not a set
of swapped baked frames. It contains one glTF skin (21 joints), one low-poly
mesh with `JOINTS_0` / `WEIGHTS_0` on every primitive, and five embedded
animation clips. The renderer can evaluate the joint matrices each frame and
skin vertices on the GPU.

## Re-run the generator

```bash
blender -b --python scripts/build_skinned_assets.py
# on this machine Blender is not on PATH:
/home/danish1075/.local/blender/blender -b --python scripts/build_skinned_assets.py
```

The script writes both `assets/models/skinned/player_skinned.glb` and
`assets/models/skinned/manifest.json`, then verifies them by parsing the GLB and
re-importing it into a clean Blender scene. It fails if the skin, the weight
attributes or multiple clips are missing.

Inputs (read only):

- `assets/animations/player/manifest.json` — `rig.joints_m` and
  `rig.derived_dimensions_m`, i.e. the rest joints derived by
  `scripts/generate_player_final.py` from the verified 1.55 u player mesh;
- `scripts/generate_player_final.py` — `PARTS`, `CHAIN`, `MESH_TO_JOINT` and the
  pose functions (`idle_pose`, `loco_pose`, `attack_pose`, `dodge_roll_pose`,
  `hit_pose`);
- `docs/ART_DIRECTION.md` — the low-poly diorama palette used by the body
  geometry, which is now authored directly in `build_skinned_assets.py`.

If the authored player animation set is regenerated, re-run this script so the
skinned rig stays in sync.

## Bones (21, glTF joint names)

`root`, `hips`, `spine`, `chest`, `neck`, `head`,
`upper_arm_l`, `lower_arm_l`, `hand_l`,
`upper_arm_r`, `lower_arm_r`, `hand_r`,
`upper_leg_l`, `lower_leg_l`, `foot_l`, `toes_l`,
`upper_leg_r`, `lower_leg_r`, `foot_r`, `toes_r`,
`attach_hand_r`.

Hierarchy is `CHAIN` from `generate_player_final.py`. Every mesh vertex is
bound to exactly one of these bones with weight `1.0` (one-hot `WEIGHTS_0`);
there is no blending and no vertex is left unbound. `toes_*` and
`attach_hand_r` are retained as rig nodes for compatibility and carry no mesh.

## Clips (all authored at 30 fps, LINEAR samplers)

| Clip | Key frames | Keys | Duration | Loop | Notes |
|---|---|---:|---:|---|---|
| `idle` | 0–120 | 121 | 4.000 s | yes | guard stance, breath, weight shift; last key duplicates frame 0 |
| `walk` | 0–24 | 25 | 0.800 s | yes | 24-frame cycle; alternating arm/leg swing; root travels 0.84 m in glTF +Z per cycle |
| `attack_1` | 0–47 | 48 | 1.567 s | no | 36 authored frames + 12-frame settle tail; overhead cut with step-in |
| `dodge_roll` | 0–53 | 54 | 1.767 s | no | 42 authored + 12 settle; forward tumble, low guard at the end |
| `hit_light` | 0–41 | 42 | 1.367 s | no | 30 authored + 12 settle; small backward recoil |

Frame ranges above are the actual glTF sampler time ranges (`t / 30` seconds),
so a renderer can drive each clip directly from its sampler inputs. Walk
alternation is measurable: at frame 6 the left/right upper-arm rotations differ
by 13.6°, and at frame 18 they swap.

`root` carries horizontal travel (all clips follow the authored generator
convention), `hips` carries the vertical bob. A renderer that wants in-place
playback can ignore the root bone's translation while still using the other
joint matrices; doing so loses foot planting but keeps the body at the spawn
point.

## Geometry and materials

- 1436 vertices, **704 triangles** (< 800 budget), seven primitives/materials
  from the ART_DIRECTION contract: `player_tunic` (`#FF8C26`), `player_skin`
  (`#EAB88C`), `player_leather` (`#6B4423`), `player_dark_leather` (`#592F1A`),
  `player_steel` (`#C8D0D8`, metallic 0.7), `player_iron` (`#7A7F87`,
  metallic 0.55) and `player_gold` (`#D9A62E`, metallic 0.75). Principled BSDF,
  roughness 0.85 except the metal accents, no textures, flat per-face normals.
- Silhouette: four-ring tapered/waisted tunic with flared skirt and separate
  shoulders, faceted head with hair cap/fringe/eyes/nose/mouth, hands with
  thumbs, leather boots with soles, cuffs and iron knee plates, gold belt
  buckle, and a steel sword (guard + grip + pommel + tapered blade) bound to
  the real `attach_hand_r` joint so it follows the swing.
- Bind pose is normalised to glTF base `Y = 0` and `X/Z` centre `(0, 0)`;
  overall rest height is 1.5804 u. The exporter uses Y-up.
- There is no external dependency beyond `bpy` and the generator module above.

## Verified numbers (from the exported GLB)

| Check | Result |
|---|---|
| glTF skins | 1 (21 joints, names identical to `PARTS`) |
| primitives with `JOINTS_0` + `WEIGHTS_0` | 7 of 7 |
| weight sum per vertex | 1.0; exactly one non-zero influence |
| animations | 5 (`idle`, `walk`, `attack_1`, `dodge_roll`, `hit_light`), 42 channels each (21 translation + 21 rotation), real keys at 30 fps |
| bone count / vertex count on re-import | 21 / 1436 |
| re-imported animation actions | 5 (147 f-curves each, >1 key per curve) |
| bind-pose bounds | X ±0.2180, Y 0.0–1.5804, Z ±0.1510 |
| flat shading | every GLB face's three NORMALs are identical; no textures/images |
| `scripts/verify_models.py` on `assets/models/skinned/` | 1 model, PASS (704 tris; `player_skinned` takes the complex-model budget) |
| `scripts/verify_models.py` on `assets/models/` | 1276 models, all PASS (skinned subdir not scanned) |

Those same numbers are recorded in `assets/models/skinned/manifest.json`. A
Blender Workbench contact sheet of walk frames 0/3/6/9/12/15/18/21 was rendered
after re-import to `/tmp/opencode/player_refine.png`; it shows alternating arm
and leg swing, sword following the right hand, and the palette reading at
gameplay scale.

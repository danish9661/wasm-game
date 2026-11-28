"""Refined stone pillars for the two plain grey columns in the live game.

The world's `SpriteStyle::Pillar` prop (`pillar.glb`) and the one-storey kit
column (`kit_pillar.glb`) were featureless grey shafts: a thin dark band read as
an untextured seam rather than as architecture.  This module rebuilds both as
palette-only, flat-shaded low-poly assets with:

  * chamfered square feet and capitals (selective 1-segment angle bevels),
  * carved collar bands and vertical fluting on the shaft,
  * a recessed niche with a warm gold emissive inlay (`pillar`),
  * a centred gold sigil (`kit_pillar`),

while keeping the original filenames, pivot (base z = 0, centred X/Y), 1 u
grid footprint and heights (1.59 u / 2.50 u).  Each model stays under 600
triangles.

Used by gen_nature.py (standalone `pillar`) and gen_kit_expansion.py
(standalone `kit_pillar`).  The interior kit still uses its cheap Frame pillar.

Run alone with:
    ~/.local/blender/blender -b --python scripts/blender/pillar_refine.py
"""
import math
import os
import sys

import bpy
from mathutils import Vector

sys.path.insert(0, os.path.dirname(__file__))
from common import C, OUT, collection, export_asset, mat, new_scene  # noqa: E402

# ---------------------------------------------------------------------------
# Palette-only materials (lightness variants of docs/ART_DIRECTION.md)
# ---------------------------------------------------------------------------

def _materials(prefix):
    return {
        "stone": mat(prefix + "_stone", C["stone"]),
        "stone_dark": mat(prefix + "_stone_dark", "#5E646B"),
        "stone_light": mat(prefix + "_stone_light", "#9BA3AB"),
        "iron": mat(prefix + "_iron", C["iron"], metallic=0.25),
        "gold": mat(prefix + "_gold", C["gold"], metallic=0.35, rough=0.5),
        "inlay": mat(prefix + "_inlay", C["gold"], rough=0.4,
                     emission=C["gold"], strength=0.45),
    }


def _make_box(name, loc, size, material, col):
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=loc)
    o = bpy.context.object
    o.name = name
    o.scale = size
    for link in list(o.users_collection):
        link.objects.unlink(o)
    col.objects.link(o)
    o.data.materials.append(material)
    return o


def _make_cone(name, loc, r_bottom, r_top, depth, sides, material, col):
    bpy.ops.mesh.primitive_cone_add(vertices=sides, radius1=r_bottom,
                                    radius2=r_top, depth=depth, location=loc)
    o = bpy.context.object
    o.name = name
    for link in list(o.users_collection):
        link.objects.unlink(o)
    col.objects.link(o)
    o.data.materials.append(material)
    return o


def _apply_transform(obj):
    bpy.ops.object.select_all(action="DESELECT")
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj
    bpy.ops.object.transform_apply(location=True, rotation=True, scale=True)


def _bevel(obj, width):
    mod = obj.modifiers.new("pillar_bevel", "BEVEL")
    mod.width = width
    mod.segments = 1
    mod.limit_method = "ANGLE"
    mod.angle_limit = math.radians(80)
    bpy.ops.object.select_all(action="DESELECT")
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj
    bpy.ops.object.modifier_apply(modifier=mod.name)


def finish(col, bevel_names, width):
    """Bake transforms, selective bevel, join, weighted normals, flat + UV."""
    meshes = [o for o in col.objects if o.type == "MESH"]
    for o in meshes:
        _apply_transform(o)
    for o in meshes:
        if any(tag in o.name for tag in bevel_names):
            _bevel(o, width)
    bpy.ops.object.select_all(action="DESELECT")
    for o in meshes:
        o.select_set(True)
    bpy.context.view_layer.objects.active = meshes[0]
    if len(meshes) > 1:
        bpy.ops.object.join()
    obj = bpy.context.view_layer.objects.active

    # Recalculate outward normals after joining bevelled parts.
    import bmesh
    bm = bmesh.new()
    bm.from_mesh(obj.data)
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    bm.to_mesh(obj.data)
    bm.free()

    wn = obj.modifiers.new("pillar_weighted_normals", "WEIGHTED_NORMAL")
    wn.weight = 50
    wn.keep_sharp = True
    bpy.ops.object.modifier_apply(modifier=wn.name)
    for p in obj.data.polygons:
        p.use_smooth = False

    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.uv.smart_project(island_margin=0.012)
    bpy.ops.object.mode_set(mode="OBJECT")
    bpy.context.view_layer.update()
    rebase_vertices(col)
    return col


def _bounds(col):
    lo = [float("inf")] * 3
    hi = [float("-inf")] * 3
    for o in col.objects:
        if o.type != "MESH":
            continue
        for corner in o.bound_box:
            p = o.matrix_world @ Vector(corner)
            for k in range(3):
                lo[k] = min(lo[k], p[k])
                hi[k] = max(hi[k], p[k])
    return lo, hi


def rebase_vertices(col):
    """Data-level re-base: base z = 0, centred X/Y, identity node transforms."""
    lo, hi = _bounds(col)
    shift = Vector((-(lo[0] + hi[0]) / 2.0,
                    -(lo[1] + hi[1]) / 2.0,
                    -lo[2]))
    for o in col.objects:
        if o.type == "MESH":
            for v in o.data.vertices:
                v.co += shift
    bpy.context.view_layer.update()


def measure(name, col):
    lo, hi = _bounds(col)
    tris = 0
    for o in col.objects:
        if o.type == "MESH":
            o.data.calc_loop_triangles()
            tris += len(o.data.loop_triangles)
    print("PILLAR_REFINE %-12s %0.3f x %0.3f x %0.3f u  %d tris  base %.3f"
          % (name, hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2],
             tris, lo[2]))


# ---------------------------------------------------------------------------
# pillar.glb — the world's standing waystone, 0.56 sq x 1.59 u
# ---------------------------------------------------------------------------

def build_pillar_col():
    col = collection("pillar")
    M = _materials("pill")
    # Stepped chamfered foot.
    _make_box("foot", (0, 0, 0.050), (0.56, 0.56, 0.10), M["stone_dark"], col)
    _make_box("plinth", (0, 0, 0.140), (0.46, 0.46, 0.08), M["stone"], col)
    # Slightly tapered eight-sided shaft; two carved courses break the slab read.
    _make_cone("shaft", (0, 0, 0.700), 0.175, 0.158, 1.04, 8, M["stone"], col)
    for z in (0.300, 1.140):
        _make_cone("course_%.2f" % z, (0, 0, z), 0.185, 0.185, 0.045,
                   8, M["stone_light"], col)
    # Three shallow vertical flutes give the shaft a readable lit/shadow edge;
    # the front (-Y) face is left clear for the recessed niche below.
    for x, y, w, d in ((0, 0.174, 0.045, 0.022),
                       (-0.174, 0, 0.022, 0.045), (0.174, 0, 0.022, 0.045)):
        _make_box("flute", (x, y, 0.72), (w, d, 0.70), M["stone_light"], col)
    # Recessed niche with a warm inlay: the old dark slit becomes a feature.
    _make_box("niche", (0, -0.168, 0.930), (0.11, 0.045, 0.24),
              M["stone_dark"], col)
    _make_box("niche_inlay", (0, -0.194, 0.930), (0.060, 0.016, 0.145),
              M["inlay"], col)
    # Chamfered capital, narrow abacus and a small gold finial.
    _make_box("capital", (0, 0, 1.270), (0.50, 0.50, 0.10), M["stone_light"], col)
    _make_box("abacus", (0, 0, 1.340), (0.38, 0.38, 0.04), M["stone"], col)
    _make_cone("finial", (0, 0, 1.465), 0.095, 0.0, 0.21, 4, M["gold"], col)
    return finish(col, ("foot", "capital", "abacus"), 0.012)


# ---------------------------------------------------------------------------
# kit_pillar.glb — one-storey architectural column, 0.30 sq x 2.50 u
# ---------------------------------------------------------------------------

def build_kit_pillar_col():
    col = collection("kit_pillar")
    M = _materials("kitpill")
    _make_box("foot", (0, 0, 0.060), (0.30, 0.30, 0.12), M["stone_dark"], col)
    _make_box("plinth", (0, 0, 0.160), (0.26, 0.26, 0.08), M["stone"], col)
    _make_cone("shaft", (0, 0, 1.160), 0.108, 0.096, 1.92, 6, M["stone"], col)
    # Two flutes catch the isometric key light; collars echo the wall kit.
    for x in (-0.100, 0.100):
        _make_box("flute", (x, 0, 1.15), (0.020, 0.030, 1.20),
                  M["stone_light"], col)
    for z, r in ((0.350, 0.116), (1.980, 0.108)):
        _make_cone("collar_%.2f" % z, (0, 0, z), r, r, 0.060, 6, M["iron"], col)
    # A mid-height carved course breaks the long shaft; the small recessed
    # gold sigil at eye height is the only accent (no new hue, no texture).
    _make_cone("mid_course", (0, 0, 1.150), 0.107, 0.107, 0.040, 6,
               M["stone_light"], col)
    _make_box("sigil_recess", (0, -0.101, 1.330), (0.105, 0.030, 0.165),
              M["stone_dark"], col)
    _make_box("sigil", (0, -0.119, 1.330), (0.052, 0.016, 0.098),
              M["inlay"], col)
    _make_box("capital", (0, 0, 2.170), (0.30, 0.30, 0.10), M["stone_light"], col)
    _make_box("neck", (0, 0, 2.250), (0.22, 0.22, 0.06), M["stone"], col)
    _make_box("cap", (0, 0, 2.350), (0.30, 0.30, 0.14), M["stone_light"], col)
    _make_cone("finial", (0, 0, 2.460), 0.060, 0.0, 0.08, 4, M["gold"], col)
    return finish(col, ("foot", "capital", "cap"), 0.008)


BUILDERS = (("pillar", build_pillar_col), ("kit_pillar", build_kit_pillar_col))


def main():
    new_scene()
    for name, build in BUILDERS:
        col = build()
        measure(name, col)
        export_asset(name, col)
        new_scene()
    print("PILLAR_REFINE_DONE", os.path.join(OUT, "pillar.glb"),
          os.path.join(OUT, "kit_pillar.glb"))


if __name__ == "__main__":
    main()

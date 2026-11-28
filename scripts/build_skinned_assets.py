"""Author a TRUE skinned player GLB for GPU skinning.

    blender -b --python scripts/build_skinned_assets.py

The existing player assets are either a single rigid mesh (`player.glb`) or a
set of static per-frame bakes (`pose_*.glb`).  This generator builds a real
armature, a low-poly palette body whose vertices are rigidly bound (weight 1.0)
to exactly one bone each, and a set of authored Actions, then exports one GLB
with a glTF skin, JOINTS_0 / WEIGHTS_0 and all animation clips embedded.

Rig and motion are NOT re-invented here:
  * joint rest positions and limb lengths are read from
    `assets/animations/player/manifest.json` (`rig.joints_m`, derived by
    `generate_player_final.py` from the verified 1.55 u player mesh);
  * PARTS / CHAIN / MESH_TO_JOINT come from `generate_player_final.py`;
  * clip functions come from the same generator (idle_pose, loco_pose,
    attack_pose, dodge_roll_pose, hit_pose), sampled at 30 fps with LINEAR
    keyframes exactly as in the authored clip set;
  * the low-poly body geometry is authored here (tapered tunic, face, boots
    and a held sword), using the palette from docs/ART_DIRECTION.md.

Outputs (all inside assets/models/skinned/):
  player_skinned.glb    one skinned mesh + 5 animations
  manifest.json         file, clips (name/duration/fps), bone_count, vertex_count

The export is verified by parsing the GLB JSON and by re-importing the file in a
fresh Blender scene; the script fails loudly if the skin, weights or clips are
missing.
"""

import json
import math
import os
import struct
import sys

import bpy
from mathutils import Matrix, Vector

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
SCRIPTS = os.path.join(ROOT, "scripts")
MANIFEST_SRC = os.path.join(ROOT, "assets", "animations", "player", "manifest.json")
OUT_DIR = os.path.join(ROOT, "assets", "models", "skinned")
OUT_GLB = os.path.join(OUT_DIR, "player_skinned.glb")
OUT_MANIFEST = os.path.join(OUT_DIR, "manifest.json")
FPS = 30
SETTLE_FRAMES = 12

sys.path.insert(0, SCRIPTS)
import generate_player_final as gen  # noqa: E402  (rig constants + pose functions)

PARTS = gen.PARTS
CHAIN = gen.CHAIN

# Clip specs: (name, authored frames, loop, pose function).  Non-loop clips get
# the same 12-frame settle tail as generate_player_final.py.  Loops duplicate
# frame 0 after the last authored frame, as the authored clips do.
CLIP_SPECS = [
    ("idle", 120, True, gen.idle_pose),
    ("walk", gen.LOCO["walk"]["cycle"], True,
     lambda f, pf: gen.loco_pose(f, pf, "walk", "f")),
]
_AF, _A = gen.attack_pose("attack_1")
CLIP_SPECS.append(("attack_1", _A + SETTLE_FRAMES, False,
                   gen.with_settle(_AF, _A)))
CLIP_SPECS.append(("dodge_roll", 42 + SETTLE_FRAMES, False,
                   gen.with_settle(gen.dodge_roll_pose, 42)))
_HF, _H = gen.hit_pose(False)
CLIP_SPECS.append(("hit_light", _H + SETTLE_FRAMES, False,
                   gen.with_settle(_HF, _H)))


# ---------------------------------------------------------------------------
# Rest rig from generate_player_final.py's authored manifest
# ---------------------------------------------------------------------------
def authored_joints():
    """(joints in Blender Z-up, limb dims) exactly as the generator derived."""
    with open(MANIFEST_SRC) as fh:
        rig = json.load(fh)["rig"]
    joints = {k: Vector(v) for k, v in rig["joints_m"].items()}
    missing = [n for n in PARTS if n not in joints]
    if missing:
        raise ValueError("manifest missing joints: %s" % missing)
    return joints, dict(rig["derived_dimensions_m"])


def bone_order():
    """Parents before children (PARTS is already close; be explicit)."""
    depth = {}

    def d(name):
        if name not in depth:
            depth[name] = 0 if name == "root" else d(CHAIN[name]) + 1
        return depth[name]

    return sorted(PARTS, key=lambda n: (d(n), PARTS.index(n)))


def children_map():
    out = {}
    for child, parent in CHAIN.items():
        out.setdefault(parent, []).append(child)
    return out


# ---------------------------------------------------------------------------
# Art direction: palette + low-poly geometry for the skinned body
# ---------------------------------------------------------------------------
# The colours are the ART_DIRECTION.md contract.  Blender stores shader colours
# in linear space and the glTF exporter writes them back as linear baseColorFactor
# (matching top-level player.glb), so convert sRGB hex -> linear here.
PALETTE_HEX = {
    "tunic": 0xFF8C26,
    "skin": 0xEAB88C,
    "leather": 0x6B4423,
    "dark_leather": 0x592F1A,
    "steel": 0xC8D0D8,
    "iron": 0x7A7F87,
    "gold": 0xD9A62E,
}
# Higher metals / lower roughness only for blade and accents (art contract).
FINISH = {"steel": (0.70, 0.35), "gold": (0.75, 0.38), "iron": (0.55, 0.48)}


def srgb_to_linear(c):
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def hex_rgb(value):
    return ((value >> 16 & 0xFF) / 255.0, (value >> 8 & 0xFF) / 255.0,
            (value & 0xFF) / 255.0)


def make_materials():
    mats = {}
    for key, value in PALETTE_HEX.items():
        linear = tuple(srgb_to_linear(c) for c in hex_rgb(value))
        mat = bpy.data.materials.new("player_%s" % key)
        mat.use_nodes = True
        mat.diffuse_color = (*linear, 1.0)
        bsdf = next(n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED")
        bsdf.inputs["Base Color"].default_value = (*linear, 1.0)
        metal, rough = FINISH.get(key, (0.0, 0.85))
        bsdf.inputs["Metallic"].default_value = metal
        bsdf.inputs["Roughness"].default_value = rough
        mats[key] = mat
    return mats


def loft(rings, sides=6, caps=True, phase=0.0):
    """Faceted tapered tube through (centre, radius_x, radius_y) rings.

    Rings run from the first to the last centre, so the cap winding follows the
    tube axis.  Used for the tapered torso, limbs, belt, neck and sword blade.
    """
    axis = (rings[-1][0] - rings[0][0]).normalized()
    ref = Vector((0, 0, 1)) if abs(axis.z) < 0.9 else Vector((0, 1, 0))
    u = axis.cross(ref).normalized()
    v = axis.cross(u).normalized()
    verts = []
    for centre, rx, ry in rings:
        for i in range(sides):
            a = phase + 2.0 * math.pi * i / sides
            verts.append(centre + u * (rx * math.cos(a)) + v * (ry * math.sin(a)))
    faces = []
    for j in range(len(rings) - 1):
        for i in range(sides):
            a = j * sides + i
            b = j * sides + (i + 1) % sides
            c = (j + 1) * sides + (i + 1) % sides
            d = (j + 1) * sides + i
            faces.append((a, b, c, d))
    if caps:
        faces.append(tuple(reversed(range(sides))))
        faces.append(tuple(range((len(rings) - 1) * sides, len(rings) * sides)))
    return verts, faces


def tube(p0, p1, r0, r1=0.0, sides=6, caps=True, phase=0.0):
    """Straight tapered segment between two points (limbs, blade, grip)."""
    a, b = Vector(p0), Vector(p1)
    return loft([(a, r0, r0), (b, r0 if r1 == 0.0 else r1,
                              r0 if r1 == 0.0 else r1)], sides, caps, phase)


def ico(centre, radius, scale=(1.0, 1.0, 1.0)):
    """Subdivision-0 icosahedron, axis-aligned scale, outward-facing facets."""
    t = (1.0 + math.sqrt(5.0)) / 2.0
    raw = [(-1, t, 0), (1, t, 0), (-1, -t, 0), (1, -t, 0),
           (0, -1, t), (0, 1, t), (0, -1, -t), (0, 1, -t),
           (t, 0, -1), (t, 0, 1), (-t, 0, -1), (-t, 0, 1)]
    c = Vector(centre)
    verts = []
    for p in raw:
        v = Vector(p).normalized() * radius
        verts.append(c + Vector((v.x * scale[0], v.y * scale[1], v.z * scale[2])))
    faces = [(0, 11, 5), (0, 5, 1), (0, 1, 7), (0, 7, 10), (0, 10, 11),
             (1, 5, 9), (5, 11, 4), (11, 10, 2), (10, 7, 6), (7, 1, 8),
             (3, 9, 4), (3, 4, 2), (3, 2, 6), (3, 6, 8), (3, 8, 9),
             (4, 9, 5), (2, 4, 11), (6, 2, 10), (8, 6, 7), (9, 8, 1)]
    out = []
    for f in faces:
        mid = sum((verts[i] for i in f), Vector()) / 3.0
        n = (verts[f[1]] - verts[f[0]]).cross(verts[f[2]] - verts[f[0]])
        out.append(f if n.dot(mid - c) > 0 else tuple(reversed(f)))
    return verts, out


def box(centre, size):
    """Axis-aligned box, same winding as bake_pose_frames.box()."""
    hx, hy, hz = (s / 2.0 for s in size)
    c = Vector(centre)
    verts = [c + Vector((x * hx, y * hy, z * hz))
             for x, y, z in ((-1, -1, -1), (1, -1, -1), (1, 1, -1), (-1, 1, -1),
                             (-1, -1, 1), (1, -1, 1), (1, 1, 1), (-1, 1, 1))]
    faces = [(0, 3, 2, 1), (4, 5, 6, 7), (0, 1, 5, 4),
             (1, 2, 6, 5), (2, 3, 7, 6), (3, 0, 4, 7)]
    return verts, faces


def refined_body(joints):
    """Articulated diorama body: tapered tunic, face, boots and held sword.

    Each entry is (joint_name, vertices in rest world space, faces, material
    key).  Multiple entries may share a joint; every vertex is rigidly bound to
    exactly one of the 21 authored joints.  The character faces Blender -Y
    (glTF +Z), so the face, belt buckle and boot toes are on -Y.
    """
    J = joints
    parts = []

    def add(joint, geom, mat):
        verts, faces = geom
        parts.append((joint, verts, faces, mat))

    # ---- Torso: layered tunic with a waist pinch and a flared skirt ----------
    add("spine", loft([
        (J["hips"] + Vector((0, 0, 0.02)), 0.118, 0.092),
        (Vector((0, 0, 0.84)), 0.104, 0.084),
        (Vector((0, 0, 1.02)), 0.126, 0.091),
        (J["chest"], 0.152, 0.104),
    ], sides=8), "tunic")
    add("hips", loft([
        (J["hips"] + Vector((0, 0, 0.03)), 0.124, 0.098),
        (Vector((0, 0, 0.55)), 0.156, 0.120),
    ], sides=6), "tunic")
    add("hips", loft([
        (Vector((0, 0, 0.672)), 0.132, 0.106),
        (Vector((0, 0, 0.744)), 0.132, 0.106),
    ], sides=6), "dark_leather")
    add("hips", box((0, -0.108, 0.708), (0.052, 0.018, 0.046)), "gold")

    # ---- Head: faceted face, hair cap, fringe, eyes, nose and mouth ----------
    add("neck", tube((0, 0, J["neck"][2] - 0.005), (0, 0, 1.382),
                     0.046, 0.042, sides=6), "skin")
    add("head", ico((0, 0, 1.470), 0.112, (1.0, 0.92, 1.05)), "skin")
    add("head", ico((0, 0.018, 1.525), 0.105, (1.06, 0.98, 0.62)),
        "dark_leather")
    add("head", box((0, -0.088, 1.517), (0.170, 0.026, 0.024)),
        "dark_leather")
    for side in ("l", "r"):
        x = -0.048 if side == "l" else 0.048
        add("head", box((x, -0.100, 1.471), (0.028, 0.016, 0.018)),
            "dark_leather")
    add("head", box((0, -0.108, 1.449), (0.024, 0.030, 0.034)), "skin")
    add("head", box((0, -0.105, 1.414), (0.044, 0.014, 0.009)),
        "dark_leather")

    # ---- Arms: leather shoulder, orange upper arm, bare forearm and hand ----
    for side in ("l", "r"):
        sgn = -1 if side == "l" else 1
        upper, lower = "upper_arm_" + side, "lower_arm_" + side
        hand = "hand_" + side
        x = J[upper].x
        add(upper, ico((x * 1.06, 0, J[upper][2] + 0.012), 0.074,
                       (1.05, 0.92, 0.62)), "leather")
        add(upper, tube(J[upper], J[lower], 0.058, 0.048), "tunic")
        add(lower, tube(J[lower], J[hand], 0.049, 0.040), "skin")
        add(hand, tube(J[hand] + Vector((0, 0, 0.045)),
                       J[hand] - Vector((0, 0, 0.005)), 0.043, 0.041),
            "dark_leather")
        add(hand, box((x, -0.012, J[hand][2] - 0.030), (0.076, 0.078, 0.090)),
            "skin")
        add(hand, box((x - sgn * 0.046, -0.028, J[hand][2] - 0.020),
                      (0.036, 0.038, 0.052)), "skin")

    # ---- Sword: grip + pommel + crossguard + tapered steel blade -------------
    # Bound to attach_hand_r (a real rig joint) so it follows the swing.
    h = J["attach_hand_r"]
    sword_xy = (h.x, h.y)
    sx, sy = sword_xy
    add("attach_hand_r", tube((sx, sy, 0.825), (sx, sy, 0.960),
                              0.023, 0.021), "dark_leather")
    add("attach_hand_r", ico((sx, sy, 0.818), 0.028), "gold")
    add("attach_hand_r", box((sx, sy, 0.972), (0.156, 0.046, 0.026)), "steel")
    add("attach_hand_r", loft([
        (Vector((sx, sy, 0.987)), 0.030, 0.012),
        (Vector((sx, sy, 1.060)), 0.027, 0.010),
        (Vector((sx, sy, 1.440)), 0.004, 0.004),
    ], sides=4, phase=math.pi / 4), "steel")

    # ---- Legs: tapered trousers, iron knee, boots with sole and cuff ---------
    for side in ("l", "r"):
        upper, lower = "upper_leg_" + side, "lower_leg_" + side
        foot = "foot_" + side
        x = J[upper].x
        add(upper, tube(J[upper], J[lower], 0.085, 0.067), "dark_leather")
        add(lower, box((x, -0.012, J[lower][2]), (0.115, 0.075, 0.052)), "iron")
        add(lower, tube(J[lower], J[foot], 0.064, 0.046), "leather")
        add(foot, box((x, -0.055, 0.058), (0.135, 0.275, 0.116)), "leather")
        add(foot, box((x, -0.055, 0.012), (0.142, 0.283, 0.024)),
            "dark_leather")
        add(foot, tube((x, 0, 0.146), (x, 0, 0.195), 0.055, 0.051),
            "dark_leather")

    tris = sum(sum(len(f) - 2 for f in faces) for _, _, faces, _ in parts)
    if tris >= 800:
        raise ValueError("refined body has %d triangles (budget <800)" % tris)
    return parts, tris


# ---------------------------------------------------------------------------
# Build the armature and the rigidly-bound mesh
# ---------------------------------------------------------------------------
def make_armature(joints):
    arm_data = bpy.data.armatures.new("player_skinned_armature")
    arm = bpy.data.objects.new("player_skinned_armature", arm_data)
    bpy.context.scene.collection.objects.link(arm)
    bpy.ops.object.select_all(action="DESELECT")
    arm.select_set(True)
    bpy.context.view_layer.objects.active = arm
    bpy.ops.object.mode_set(mode="EDIT")

    kids = children_map()
    for name in bone_order():
        eb = arm_data.edit_bones.new(name)
        eb.head = joints[name]
        if kids.get(name):
            # Point the bone at its first child; the exact roll is irrelevant
            # because every vertex is rigidly bound by the full rest matrix.
            eb.tail = joints[kids[name][0]]
        elif name in ("toes_l", "toes_r", "attach_hand_r"):
            eb.tail = joints[name] + Vector((0.0, -0.06, 0.0))
        elif name.startswith("hand_"):
            eb.tail = joints[name] + Vector((0.0, 0.0, -0.06))
        elif name == "head":
            eb.tail = joints[name] + Vector((0.0, 0.0, 0.10))
        else:
            eb.tail = joints[name] + Vector((0.0, 0.0, -0.06))
        if eb.tail == eb.head:
            eb.tail = eb.head + Vector((0.0, 0.0, 0.05))
        if name in CHAIN:
            eb.parent = arm_data.edit_bones[CHAIN[name]]
        eb.use_connect = False

    bpy.ops.object.mode_set(mode="OBJECT")
    for pb in arm.pose.bones:
        pb.rotation_mode = "QUATERNION"
    return arm


def make_bound_mesh(joints, parts, mats, mat_order):
    """One mesh, every vertex in exactly one vertex group with weight 1.0."""
    verts, faces, mat_ids, owners = [], [], [], []
    for joint, rest_verts, part_faces, mat_key in parts:
        if joint not in joints:
            raise ValueError("part bound to unknown joint %r" % joint)
        base = len(verts)
        verts.extend(rest_verts)
        faces.extend(tuple(base + i for i in f) for f in part_faces)
        mat_ids.extend([mat_order.index(mat_key)] * len(part_faces))
        owners.extend([joint] * len(rest_verts))

    mesh = bpy.data.meshes.new("player_skinned_mesh")
    mesh.from_pydata(verts, [], faces)
    mesh.update()
    for mat in mats.values():
        mesh.materials.append(mat)
    for poly, mi in zip(mesh.polygons, mat_ids):
        poly.material_index = mi
        poly.use_smooth = False  # flat-shaded diorama look

    obj = bpy.data.objects.new("player_skinned", mesh)
    bpy.context.scene.collection.objects.link(obj)
    groups = {n: obj.vertex_groups.new(name=n) for n in PARTS}
    for i, joint in enumerate(owners):
        groups[joint].add([i], 1.0, "REPLACE")

    return obj


def normalise(joints, parts):
    """Shift rest joints and body together: min Z = 0, X/Y centre = 0."""
    all_v = [v for _, vs, _, _ in parts for v in vs]
    xs = [v.x for v in all_v]
    ys = [v.y for v in all_v]
    zs = [v.z for v in all_v]
    shift = Vector((-(min(xs) + max(xs)) / 2.0,
                    -(min(ys) + max(ys)) / 2.0,
                    -min(zs)))
    for name in joints:
        joints[name] = joints[name] + shift
    shifted = [(j, [v + shift for v in vs], fs, mat)
               for j, vs, fs, mat in parts]
    return shifted, shift


# ---------------------------------------------------------------------------
# Pose deltas from the authored empty rig
# ---------------------------------------------------------------------------
def make_pose_empties(joints):
    """Mirror generate_player_final.py's object-empty rig for pose sampling."""
    e = {n: bpy.data.objects.new("pose_empty_" + n, None) for n in PARTS}
    for o in e.values():
        bpy.context.scene.collection.objects.link(o)
    for name, parent in CHAIN.items():
        e[name].parent = e[parent]
        e[name].location = tuple(joints[name] - joints[parent])
    bpy.context.view_layer.update()
    return e


def pose_deltas(empties, joints, pose):
    """D[name] = M_world(name) @ inverse(rest_world(name)) for every joint."""
    gen.apply(empties, pose)
    bpy.context.view_layer.update()
    delta = {}
    for name in PARTS:
        delta[name] = (empties[name].matrix_world
                       @ Matrix.Translation(-joints[name]))
    return delta


def key_action(arm, name, fn, frames, loop, empties, joints, delta_check=True):
    """Author one slotted Action with LINEAR location/rotation keys at 30 fps."""
    action = bpy.data.actions.new(name)
    slot = action.slots.new(id_type="OBJECT", name=arm.name)
    ad = arm.animation_data_create()
    ad.action = action
    ad.action_slot = slot

    order = bone_order()
    rest = {n: arm.data.bones[n].matrix_local.copy() for n in order}
    n_keys = frames + 1 if loop else frames
    check_at = n_keys // 2
    max_err = 0.0
    for f in range(n_keys):
        pf = f % frames if loop else f
        delta = pose_deltas(empties, joints, fn(f, pf))
        desired = {}
        for n in order:
            if n == "root":
                basis = rest[n].inverted() @ delta[n] @ rest[n]
            else:
                parent = CHAIN[n]
                basis = (rest[n].inverted() @ delta[parent].inverted()
                         @ delta[n] @ rest[n])
            desired[n] = delta[n] @ rest[n]
            loc, rot, _scale = basis.decompose()
            pb = arm.pose.bones[n]
            pb.location = loc
            pb.rotation_quaternion = rot
            pb.keyframe_insert(data_path="location", frame=f, group=n)
            pb.keyframe_insert(data_path="rotation_quaternion", frame=f, group=n)
        if delta_check and f == check_at:
            bpy.context.view_layer.update()
            for n in order:
                err = max(abs(arm.pose.bones[n].matrix[i][j] - desired[n][i][j])
                          for i in range(4) for j in range(4))
                max_err = max(max_err, err)
    if max_err > 1e-3:
        raise ValueError("bone pose reconstruction error %.6f in %s" % (max_err, name))
    from generate_combat_animations import iter_fcurves
    for fc in iter_fcurves(action):
        for kp in fc.keyframe_points:
            kp.interpolation = "LINEAR"
    action.use_fake_user = True
    return action, n_keys, max_err


# ---------------------------------------------------------------------------
# GLB inspection / verification
# ---------------------------------------------------------------------------
def glb_chunks(path):
    data = open(path, "rb").read()
    magic, version, length = struct.unpack_from("<4sII", data, 0)
    if magic != b"glTF" or version != 2 or length != len(data):
        raise ValueError("not a well-formed GLB: %s" % path)
    out, off = [], 12
    while off + 8 <= len(data):
        clen, ctype = struct.unpack_from("<I4s", data, off)
        out.append((ctype, data[off + 8:off + 8 + clen]))
        off += 8 + clen
    return out


def read_accessor(js, binary, index):
    """Decode one accessor into rows of floats (only the types we export)."""
    sizes = {5120: 1, 5121: 1, 5122: 2, 5123: 2, 5125: 4, 5126: 4}
    formats = {5120: "b", 5121: "B", 5122: "h", 5123: "H", 5125: "I", 5126: "f"}
    widths = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT4": 16}
    acc = js["accessors"][index]
    view = js["bufferViews"][acc["bufferView"]]
    off = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
    stride = view.get("byteStride") or sizes[acc["componentType"]] * widths[acc["type"]]
    size = sizes[acc["componentType"]]
    fmt = formats[acc["componentType"]]
    return [[struct.unpack_from("<" + fmt, binary, off + i * stride + c * size)[0]
             for c in range(widths[acc["type"]])] for i in range(acc["count"])]


def verify_glb(path):
    chunks = glb_chunks(path)
    js = next(json.loads(blob.decode("utf-8").rstrip("\x00 \r\n\t"))
              for ctype, blob in chunks if ctype == b"JSON")
    binary = next(blob for ctype, blob in chunks if ctype == b"BIN\x00")

    skins = len(js.get("skins", []))
    joint_names = [js["nodes"][i].get("name") for i in js["skins"][0]["joints"]] \
        if skins else []
    prims = [p for mesh in js.get("meshes", []) for p in mesh["primitives"]]
    weighted = sum(1 for p in prims
                   if "JOINTS_0" in p["attributes"] and "WEIGHTS_0" in p["attributes"])
    triangles = sum(js["accessors"][p["indices"]]["count"] // 3 for p in prims)

    # Flat shading is carried by per-face NORMALs in glTF; Blender's importer
    # does not set polygon.use_smooth from them, so validate the exported data.
    for p in prims:
        normals = read_accessor(js, binary, p["attributes"]["NORMAL"])
        indices = [row[0] for row in read_accessor(js, binary, p["indices"])]
        for i in range(0, len(indices), 3):
            a, b, c = (normals[indices[i + k]] for k in range(3))
            if any(abs(a[j] - d[j]) > 1e-4 for d in (b, c) for j in range(3)):
                raise ValueError("non-flat (interpolated) normal on face %d" % (i // 3))

    # Every vertex: exactly one non-zero weight summing to 1, joint in range.
    vertices = 0
    for p in prims:
        joints0 = read_accessor(js, binary, p["attributes"]["JOINTS_0"])
        weights0 = read_accessor(js, binary, p["attributes"]["WEIGHTS_0"])
        vertices += len(joints0)
        for jj, ww in zip(joints0, weights0):
            if abs(sum(ww) - 1.0) > 1e-5 or sum(1 for w in ww if w > 1e-6) != 1:
                raise ValueError("vertex has non-one-hot / non-unit weights: %s" % ww)
            if any(j >= len(joint_names) for j in jj):
                raise ValueError("JOINTS_0 index out of range: %s" % jj)

    lo = [min(js["accessors"][p["attributes"]["POSITION"]]["min"][k] for p in prims)
          for k in range(3)]
    hi = [max(js["accessors"][p["attributes"]["POSITION"]]["max"][k] for p in prims)
          for k in range(3)]
    bounds = {"min": [round(v, 4) for v in lo], "max": [round(v, 4) for v in hi]}

    clips = []
    expected = {"idle", "walk", "attack_1", "dodge_roll", "hit_light"}
    for anim in js.get("animations", []):
        inputs = [s["input"] for s in anim["samplers"]]
        if not inputs:
            clips.append({"name": anim.get("name", ""), "duration": 0.0, "fps": 0})
            continue
        counts = {js["accessors"][i]["count"] for i in inputs}
        if len(counts) != 1 or next(iter(counts)) < 2:
            raise ValueError("clip %s has no real keyframes" % anim.get("name"))
        targets = {c["target"]["node"] for c in anim["channels"]}
        if len(targets) != 21:
            raise ValueError("clip %s animates %d joints, expected 21"
                             % (anim.get("name"), len(targets)))
        acc = js["accessors"][inputs[0]]
        t0, t1 = acc.get("min", [0.0])[0], acc.get("max", [0.0])[0]
        count = acc["count"]
        duration = round(t1 - t0, 6)
        fps = round((count - 1) / duration, 4) if duration > 0 else 0
        clips.append({"name": anim.get("name", ""), "duration": duration,
                      "fps": fps, "keys": count})

    if skins != 1 or len(joint_names) != 21 or set(joint_names) != set(PARTS):
        raise ValueError("expected 1 skin with the 21 authored joints, got %s"
                         % joint_names)
    if js.get("images") or js.get("textures"):
        raise ValueError("skinned asset must not contain textures")
    if weighted != len(prims) or not prims:
        raise ValueError("JOINTS_0/WEIGHTS_0 on %d of %d primitives" % (weighted, len(prims)))
    if triangles >= 800:
        raise ValueError("body has %d triangles (budget <800)" % triangles)
    if {c["name"] for c in clips} != expected:
        raise ValueError("clips are %s, expected %s"
                         % ([c["name"] for c in clips], sorted(expected)))
    if abs(lo[1]) > 1e-4 or abs((lo[0] + hi[0]) / 2) > 0.01 \
            or abs((lo[2] + hi[2]) / 2) > 0.01 or not 1.5 <= hi[1] - lo[1] <= 1.65:
        raise ValueError("bind pose not normalised: %s" % bounds)

    # Re-import in a clean scene to prove Blender reads the skin back.  Ignore
    # unrelated helper meshes some add-ons insert into the empty scene.
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=path)
    armatures = [o for o in bpy.data.objects if o.type == "ARMATURE"]
    meshes = [o for o in bpy.data.objects if o.type == "MESH"
              and any(g.name in PARTS for g in o.vertex_groups)]
    if len(armatures) != 1 or len(meshes) != 1:
        raise ValueError("re-import has %d armatures, %d skinned meshes"
                         % (len(armatures), len(meshes)))
    bones = len(armatures[0].data.bones)
    imported_vertices = sum(len(o.data.vertices) for o in meshes)
    if imported_vertices != vertices:
        raise ValueError("re-import has %d vertices, GLB has %d"
                         % (imported_vertices, vertices))
    groups = {g.name for o in meshes for g in o.vertex_groups}
    missing = [n for n in PARTS if n not in groups]
    if missing:
        raise ValueError("re-import missing vertex groups: %s" % missing)
    actions = len(bpy.data.actions)
    if actions != 5:
        raise ValueError("re-import has %d animation actions, expected 5" % actions)

    return {
        "file": "assets/models/skinned/player_skinned.glb",
        "clips": clips,
        "bone_count": bones,
        "vertex_count": vertices,
        "triangles": triangles,
        "materials": len([m for m in js.get("materials", [])
                          if m.get("name", "").startswith("player_")]),
        "bounds": bounds,
    }, {"skins": skins, "primitives": len(prims), "weighted_primitives": weighted,
        "imported_actions": actions, "textures": 0}


# ---------------------------------------------------------------------------
def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.fps = FPS

    joints, dims = authored_joints()
    gen.JOINTS.clear(); gen.JOINTS.update(joints)
    gen.REST.clear()
    gen.REST.update({n: tuple(joints[n] - (joints[CHAIN[n]] if n in CHAIN
                                            else Vector((0.0, 0.0, 0.0))))
                     for n in PARTS})
    gen.DIMS.clear(); gen.DIMS.update(dims)

    parts, tris = refined_body(joints)
    parts, shift = normalise(joints, parts)
    print("[skinned] rest shift (Blender XYZ):", tuple(round(v, 4) for v in shift))
    print("[skinned] refined body: %d triangles, %d parts, %d materials"
          % (tris, len(parts), len(PALETTE_HEX)))

    mats = make_materials()
    mat_order = list(PALETTE_HEX)
    arm = make_armature(joints)
    mesh = make_bound_mesh(joints, parts, mats, mat_order)
    mesh.parent = arm
    mesh.matrix_parent_inverse = arm.matrix_world.inverted()
    modifier = mesh.modifiers.new(name="Skin", type="ARMATURE")
    modifier.object = arm
    modifier.use_vertex_groups = True

    empties = make_pose_empties(joints)
    authored = []
    for name, frames, loop, fn in CLIP_SPECS:
        action, n_keys, err = key_action(arm, name, fn, frames, loop, empties, joints)
        authored.append((name, n_keys, loop, err))
        print("[skinned] action %-11s %3d keys @ %d fps  pose_err=%.2e"
              % (name, n_keys, FPS, err))

    # Empties are authoring aids only: remove them before export.
    for e in empties.values():
        bpy.data.objects.remove(e, do_unlink=True)
    bpy.context.view_layer.update()

    bpy.ops.object.select_all(action="DESELECT")
    arm.select_set(True)
    mesh.select_set(True)
    bpy.context.view_layer.objects.active = arm
    bpy.ops.export_scene.gltf(
        filepath=OUT_GLB, export_format="GLB", export_yup=True,
        export_animations=True, export_animation_mode="ACTIONS",
        export_nla_strips=False, export_skins=True, export_apply=False,
        export_extras=False, export_force_sampling=False,
        export_optimize_animation_size=False, export_anim_slide_to_zero=False,
        use_selection=True)

    manifest, detail = verify_glb(OUT_GLB)
    with open(OUT_MANIFEST, "w") as fh:
        json.dump(manifest, fh, indent=2)
        fh.write("\n")

    tris = sum(sum(len(f) - 2 for f in faces) for _, _, faces, _ in parts)
    print("[skinned] exported %s: %s" % (OUT_GLB, json.dumps(detail)))
    print("[skinned] manifest: %s" % json.dumps(manifest))
    print("[skinned] body %d triangles, %d verts, %d bones, %d clips"
          % (tris, manifest["vertex_count"], manifest["bone_count"],
             len(manifest["clips"])))
    return 0


if __name__ == "__main__":
    sys.exit(main())

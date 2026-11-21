"""Narrow, native-derived support for static special item renderers."""
from __future__ import annotations

import numpy as np

from cuboid_icon_geometry import CORNERS, DIRECTIONS, gui_matrices, transform_normal, transform_position
from cuboid_icon_raster import raster_explicit, raster_explicit_textured
from item_icon_errors import Unsupported


# Captured from vanilla 26.3's ``ModelLayers.SHULKER_BOX`` via
# NativeShulkerGeometryOracle.  Coordinates are ModelPart pixels before the
# renderer's special-item transformation; UVs are fractions of its 64x64
# entity texture in the native polygon order.
_CUBES = (
    ((0, 24, 0), (-8, -16, -8), (8, -4, 8), (
        ((.5, 0), (.25, 0), (.25, .25), (.5, .25)),
        ((.75, .25), (.5, .25), (.5, 0), (.75, 0)),
        ((.25, .25), (0, .25), (0, .4375), (.25, .4375)),
        ((.5, .25), (.25, .25), (.25, .4375), (.5, .4375)),
        ((.75, .25), (.5, .25), (.5, .4375), (.75, .4375)),
        ((1, .25), (.75, .25), (.75, .4375), (1, .4375)),
    )),
    ((0, 24, 0), (-8, -8, -8), (8, 0, 8), (
        ((.5, .4375), (.25, .4375), (.25, .6875), (.5, .6875)),
        ((.75, .6875), (.5, .6875), (.5, .4375), (.75, .4375)),
        ((.25, .6875), (0, .6875), (0, .8125), (.25, .8125)),
        ((.5, .6875), (.25, .6875), (.25, .8125), (.5, .8125)),
        ((.75, .6875), (.5, .6875), (.5, .8125), (.75, .8125)),
        ((1, .6875), (.75, .6875), (.75, .8125), (1, .8125)),
    )),
)
_NORMALS = np.asarray(((0, -1, 0), (0, 1, 0), (-1, 0, 0), (0, 0, -1), (1, 0, 0), (0, 0, 1)), dtype=np.float32)
# ModelPart.Cube stores polygons in this native order, unlike the generic
# baked-model direction order imported above.  Keep its vertices, UVs and
# normals paired while converting the recorded entity geometry.
_ENTITY_DIRECTIONS = ("down", "up", "west", "north", "east", "south")
_SKULL_CUBE = ((0, 0, 0), (-4, -8, -4), (4, 0, 4), (
    ((.125, 0), (.25, 0), (.25, .25), (.125, .25)), ((.25, .25), (.375, .25), (.375, 0), (.25, 0)),
    ((0, .25), (.125, .25), (.125, .5), (0, .5)), ((.125, .25), (.25, .25), (.25, .5), (.125, .5)),
    ((.25, .25), (.375, .25), (.375, .5), (.25, .5)), ((.375, .25), (.5, .25), (.5, .5), (.375, .5)),
))
_ZOMBIE_HAT_CUBE = ((0, 0, 0), (-4.25, -8.25, -4.25), (4.25, .25, 4.25), (
    ((.625, 0), (.75, 0), (.75, .125), (.625, .125)), ((.75, .125), (.875, .125), (.875, 0), (.75, 0)),
    ((.5, .125), (.625, .125), (.625, .25), (.5, .25)), ((.625, .125), (.75, .125), (.75, .25), (.625, .25)),
    ((.75, .125), (.875, .125), (.875, .25), (.75, .25)), ((.875, .125), (1, .125), (1, .25), (.875, .25)),
))
_SKULL_TEXTURES = {
    "skeleton": "minecraft:entity/skeleton/skeleton",
    "wither_skeleton": "minecraft:entity/skeleton/wither_skeleton",
    "creeper": "minecraft:entity/creeper/creeper",
    "zombie": "minecraft:entity/zombie/zombie",
    "dragon": "minecraft:entity/enderdragon/dragon",
}
_EXPECTED_SKULL_TRANSFORM = {
    "left_rotation": [1.0, 0.0, 0.0, 0.0], "right_rotation": [0.0, 0.0, 0.0, 1.0],
    "scale": [1.0, 1.0, 1.0], "translation": [0.5, 0.0, 0.5],
}
# ``ConduitRenderer.createShellLayer`` uses a single 6px cube at (-3,-3,-3)
# with a 32x16 texture.  The polygon UVs are the native ModelPart.Cube layout
# (texOffs(0, 0)), in ``_ENTITY_DIRECTIONS`` order.
_CONDUIT_CUBE = ((0, 0, 0), (-3, -3, -3), (3, 3, 3), (
    ((.1875, 0), (.375, 0), (.375, .375), (.1875, .375)),
    ((.375, .375), (.5625, .375), (.5625, 0), (.375, 0)),
    ((0, .375), (.1875, .375), (.1875, .75), (0, .75)),
    ((.1875, .375), (.375, .375), (.375, .75), (.1875, .75)),
    ((.375, .375), (.5625, .375), (.5625, .75), (.375, .75)),
    ((.5625, .375), (.75, .375), (.75, .75), (.5625, .75)),
))
_EXPECTED_CONDUIT_TRANSFORM = {
    "left_rotation": [0.0, 0.0, 0.0, 1.0], "right_rotation": [0.0, 0.0, 0.0, 1.0],
    "scale": [1.0, 1.0, 1.0], "translation": [0.5, 0.5, 0.5],
}
# ``CopperGolemModel.createBodyLayer`` (standing statue pose) captured from
# vanilla 26.3's ``ModelLayers.COPPER_GOLEM``.  Origins include every parent
# PartPose offset, while the bounds retain each CubeListBuilder's nominal box
# dimensions.  The last field is the native CubeDeformation used only for the
# emitted bounds; ModelPart keeps the nominal dimensions for UV unwrapping.
_COPPER_GOLEM_CUBES = (
    ((0, -5, 0), (0, 0, -2), (4, 5, 2), 16, 27, 0.0),
    ((0, -5, 0), (-4, 0, -2), (0, 5, 2), 0, 27, 0.0),
    ((0, -5, 0), (-4, -6, -3), (4, 0, 3), 0, 15, 0.0),
    ((0, -11, 0), (-4, -5, -5), (4, 0, 5), 0, 0, .015),
    ((0, -11, 0), (-1, -2, -6), (1, 1, -4), 56, 0, 0.0),
    ((0, -11, 0), (-1, -9, -1), (1, -5, 1), 37, 8, -.015),
    ((0, -11, 0), (-2, -13, -2), (2, -9, 2), 37, 0, -.015),
    ((-4, -11, 0), (-3, -1, -2), (0, 9, 2), 36, 16, 0.0),
    ((4, -11, 0), (0, -1, -2), (3, 9, 2), 50, 16, 0.0),
)
_EXPECTED_COPPER_GOLEM_STATUE_TRANSFORM = {
    "left_rotation": [0.0, 0.0, 0.0, 1.0], "right_rotation": [0.0, 0.0, 0.0, 1.0],
    "scale": [1.0, -1.0, -1.0], "translation": [0.5, 1.5, 0.5],
}
_COPPER_GOLEM_TEXTURES = {
    "minecraft:textures/entity/copper_golem/copper_golem.png": "minecraft:entity/copper_golem/copper_golem",
    "minecraft:textures/entity/copper_golem/copper_golem_exposed.png": "minecraft:entity/copper_golem/copper_golem_exposed",
    "minecraft:textures/entity/copper_golem/copper_golem_weathered.png": "minecraft:entity/copper_golem/copper_golem_weathered",
    "minecraft:textures/entity/copper_golem/copper_golem_oxidized.png": "minecraft:entity/copper_golem/copper_golem_oxidized",
}
# ``DragonHeadModel.createHeadLayer`` has a scaled head part and a jaw whose
# zero-animation pose is already open by .2 radians.  Each row is one native
# CubeListBuilder box: (min, max, tex_u, tex_v, mirror, is_jaw).
_DRAGON_CUBES = (
    ((-6, -1, -24), (6, 4, -8), 176, 44, False, False),
    ((-8, -8, -10), (8, 8, 6), 112, 30, False, False),
    ((-5, -12, -4), (-3, -8, 2), 0, 0, True, False),
    ((-5, -3, -22), (-3, -1, -18), 112, 0, True, False),
    ((3, -12, -4), (5, -8, 2), 0, 0, False, False),
    ((3, -3, -22), (5, -1, -18), 112, 0, False, False),
    ((-6, 0, -16), (6, 4, 0), 176, 65, False, True),
)
_CHEST_CUBES = (
    ((0, 0, 0), (1, 0, 1), (15, 10, 15), (
        ((.4375,.296875),(.21875,.296875),(.21875,.515625),(.4375,.515625)),((.65625,.515625),(.4375,.515625),(.4375,.296875),(.65625,.296875)),((.21875,.515625),(0,.515625),(0,.671875),(.21875,.671875)),((.4375,.515625),(.21875,.515625),(.21875,.671875),(.4375,.671875)),((.65625,.515625),(.4375,.515625),(.4375,.671875),(.65625,.671875)),((.875,.515625),(.65625,.515625),(.65625,.671875),(.875,.671875)),
    )),
    ((0, 9, 1), (1, 0, 0), (15, 5, 14), (
        ((.4375,0),(.21875,0),(.21875,.21875),(.4375,.21875)),((.65625,.21875),(.4375,.21875),(.4375,0),(.65625,0)),((.21875,.21875),(0,.21875),(0,.296875),(.21875,.296875)),((.4375,.21875),(.21875,.21875),(.21875,.296875),(.4375,.296875)),((.65625,.21875),(.4375,.21875),(.4375,.296875),(.65625,.296875)),((.875,.21875),(.65625,.21875),(.65625,.296875),(.875,.296875)),
    )),
    ((0, 9, 1), (7, -2, 14), (9, 2, 15), (
        ((.046875,0),(.015625,0),(.015625,.015625),(.046875,.015625)),((.078125,.015625),(.046875,.015625),(.046875,0),(.078125,0)),((.015625,.015625),(0,.015625),(0,.078125),(.015625,.078125)),((.046875,.015625),(.015625,.015625),(.015625,.078125),(.046875,.078125)),((.0625,.015625),(.046875,.015625),(.046875,.078125),(.0625,.078125)),((.09375,.015625),(.0625,.015625),(.0625,.078125),(.09375,.078125)),
    )),
)
_EXPECTED_TRANSFORM = {
    "left_rotation": [1.0, 0.0, 0.0, 0.0], "right_rotation": [0.0, 0.0, 0.0, 1.0],
    "scale": [0.9995, 0.9995, 0.9995], "translation": [0.5, 1.4995, 0.5],
}
# The banner item JSON sets no `attachment`, and BannerSpecialRenderer's codec
# defaults it to AttachmentType.GROUND, so only the standing models are used.
_EXPECTED_BANNER_TRANSFORM = {
    "left_rotation": [0.0, 0.0, 0.0, 1.0], "right_rotation": [0.0, 0.0, 0.0, 1.0],
    "scale": [0.6666667, -0.6666667, -0.6666667], "translation": [0.5, 0.0, 0.5],
}
# Baked from NativeBannerGeometryOracle: (part, part offset, min, max, tex_u, tex_v).
# `ground_banner` emits pole+bar, `ground_flag` emits the flag; all at 64x64.
_BANNER_CUBES = (
    ("bar", (0, 0, 0), (-10, -44, -1), (10, -42, 1), 0, 42),
    ("pole", (0, 0, 0), (-1, -42, -1), (1, 0, 1), 44, 0),
    ("flag", (0, -44, 0), (-10, 0, -2), (10, 40, -1), 0, 0),
)
# DyeColor.getTextureDiffuseColor, recorded by NativeDyeColorOracle.  This is the
# exact ARGB multiplier submitPatternLayer passes for the flag pattern base.
BANNER_DYE_COLORS = {
    "white": 0xFFF9FFFE, "orange": 0xFFF9801D, "magenta": 0xFFC74EBD,
    "light_blue": 0xFF3AB3DA, "yellow": 0xFFFED83D, "lime": 0xFF80C71F,
    "pink": 0xFFF38BAA, "gray": 0xFF474F52, "light_gray": 0xFF9D9D97,
    "cyan": 0xFF169C9C, "purple": 0xFF8932B8, "blue": 0xFF3C44AA,
    "brown": 0xFF835432, "green": 0xFF5E7C16, "red": 0xFFB02E26,
    "black": 0xFF1D1D21,
}


def _same_vector(actual, expected):
    return isinstance(actual, list) and len(actual) == len(expected) and all(abs(float(a) - b) <= 1e-7 for a, b in zip(actual, expected))


def _modelpart_cube_quads(low, high, tex_u, tex_v, texture_size, mirror=False):
    """Yield ModelPart.Cube's native polygon positions, UVs and normals.

    The unwrap is taken from the shipped `ModelPart$Cube` constructor bytecode.
    It builds these u stops (slots 27..32) and v stops (33..35):

        u0=u  u1=u+dz  u2=u+dz+dx  u3=u+dz+2dx  u4=u+dz+dx+dz  u5=u4+dx
        v0=v  v1=v+dz  v2=v+dz+dy

    and passes these (uLow, vLow) pairs to `ModelPart$Polygon`, in the Polygon
    order down, up, west, north, east, south:

        down  u1..u2, v0..v1      up    u2..u3, v0..v1
        west  u0..u1, v1..v2      north u1..u2, v1..v2
        east  u2..u4, v1..v2      south u4..u5, v1..v2

    `u3` and `u5` advance by `dx`, not `dy`.  The difference is invisible only
    when `dx == dy`, which is why the banner and copper-golem cubes exposed a
    wrong older formula here.
    """
    low, high = np.asarray(low, dtype=np.float32), np.asarray(high, dtype=np.float32)
    dx, dy, dz = high - low
    u0 = tex_u
    u1 = u0 + dz
    u2 = u1 + dx
    u3 = u2 + dx
    u4 = u2 + dz
    u5 = u4 + dx
    u = np.asarray((u0, u1, u2, u3, u4, u5), dtype=np.float32)
    v = np.asarray((tex_v, tex_v + dz, tex_v + dz + dy), dtype=np.float32)
    face_uvs = (
        ((u[1], v[0]), (u[2], v[0]), (u[2], v[1]), (u[1], v[1])),
        ((u[2], v[1]), (u[3], v[1]), (u[3], v[0]), (u[2], v[0])),
        ((u[0], v[1]), (u[1], v[1]), (u[1], v[2]), (u[0], v[2])),
        ((u[1], v[1]), (u[2], v[1]), (u[2], v[2]), (u[1], v[2])),
        ((u[2], v[1]), (u[4], v[1]), (u[4], v[2]), (u[2], v[2])),
        ((u[4], v[1]), (u[5], v[1]), (u[5], v[2]), (u[4], v[2])),
    )
    width, height = texture_size
    for direction, normal, uv in zip(_ENTITY_DIRECTIONS, _NORMALS, face_uvs):
        raw = np.asarray([[high[i] if corner[i] else low[i] for i in range(3)] for corner in CORNERS[direction]], dtype=np.float32)
        uv = np.asarray(uv, dtype=np.float32) / np.asarray((width, height), dtype=np.float32)
        if mirror:
            raw[:, 0] = low[0] + high[0] - raw[:, 0]
            raw, uv = raw[::-1], uv[::-1]
            normal = normal * np.asarray((-1, 1, 1), dtype=np.float32)
        yield raw, uv, normal


def _rotate_x(values, radians):
    result = np.asarray(values, dtype=np.float32).copy()
    sine, cosine = np.float32(np.sin(radians)), np.float32(np.cos(radians))
    result[..., 1], result[..., 2] = cosine * values[..., 1] - sine * values[..., 2], sine * values[..., 1] + cosine * values[..., 2]
    return result


def _dragon_head_quads():
    """Rebuild the static ``animation=0`` DragonHeadModel polygon stream."""
    quads = []
    for low, high, tex_u, tex_v, mirror, is_jaw in _DRAGON_CUBES:
        for raw, uv, normal in _modelpart_cube_quads(low, high, tex_u, tex_v, (256, 256), mirror):
            raw /= np.float32(16)
            if is_jaw:
                raw = _rotate_x(raw, np.float32(.2)) + np.asarray((0, .25, -.5), dtype=np.float32)
                normal = _rotate_x(normal, np.float32(.2))
            # DragonHeadModel head: PartPose.offset(0, -7.986666, 0).scaled(.75).
            raw = raw * np.float32(.75) + np.asarray((0, -7.986666 / 16, 0), dtype=np.float32)
            raw[:, 1:] *= -np.float32(1)
            raw += np.asarray((.5, 0, .5), dtype=np.float32)
            normal = normal * np.asarray((1, -1, -1), dtype=np.float32)
            quads.append((raw, uv, normal))
    return quads


def shulker_special_layers(pack, definition):
    """Return one static GUI layer for the unanimated vanilla shulker special."""
    if definition.get("oversized_in_gui", False):
        raise Unsupported("oversized item requires direct GUI renderer")
    node = definition.get("model")
    if not isinstance(node, dict) or set(node) != {"type", "base", "model", "transformation"} or node.get("type") != "minecraft:special":
        raise Unsupported("shulker special requires exact root wrapper")
    special = node["model"]
    if not isinstance(special, dict) or set(special) - {"type", "texture", "openness"} or special.get("type") != "minecraft:shulker_box":
        raise Unsupported("unsupported special renderer")
    if special.get("openness", 0) != 0:
        raise Unsupported("animated shulker special requires tick-aware model pose")
    texture = special.get("texture")
    suffix = texture.removeprefix("minecraft:shulker") if isinstance(texture, str) else None
    if not isinstance(texture, str) or not texture.startswith("minecraft:shulker") or (suffix and (not suffix.startswith("_") or not suffix[1:].replace("_", "").isalpha())):
        raise Unsupported("invalid shulker special texture")
    transform = node["transformation"]
    if not isinstance(transform, dict) or set(transform) != set(_EXPECTED_TRANSFORM) or not all(_same_vector(transform[field], expected) for field, expected in _EXPECTED_TRANSFORM.items()):
        raise Unsupported("shulker special transformation differs from native static model")
    base = node["base"]
    if not isinstance(base, str) or not base.startswith("minecraft:item/") or not base.endswith("shulker_box"):
        raise Unsupported("invalid shulker special base model")
    model = pack.model(base)
    texture_name = suffix or ""
    source, image = pack.texture("minecraft:entity/shulker/shulker" + texture_name, {})
    matrix, normal_matrix, trusted = gui_matrices(model)
    quads = []
    for origin, low, high, face_uvs in _CUBES:
        low, high, origin = np.asarray(low, dtype=np.float32), np.asarray(high, dtype=np.float32), np.asarray(origin, dtype=np.float32)
        for direction, normal, uv in zip(_ENTITY_DIRECTIONS, _NORMALS, face_uvs):
            # The special transformation is exactly T(.5,1.4995,.5) *
            # S(.9995) * Rx(180deg), applied to entity pixels / 16.
            raw = np.asarray([[high[i] if corner[i] else low[i] for i in range(3)] for corner in CORNERS[direction]], dtype=np.float32) + origin
            position = raw / np.float32(16)
            position[:, 1:] *= -np.float32(.9995)
            position[:, 0] *= np.float32(.9995)
            position += np.asarray((.5, 1.4995, .5), dtype=np.float32)
            local_normal = normal * np.asarray((1, -1, -1), dtype=np.float32)
            quads.append({"gui_position": [transform_position(matrix, point) for point in position], "uv": uv,
                          "gui_normal": transform_normal(normal_matrix, local_normal, trusted)})
    return [("special_shulker:" + texture, raster_explicit(image, quads, model.get("gui_light", "side")))]


def copper_chest_special_layers(pack, definition):
    """Return static closed single-chest layers for the admitted native roots.

    `chest` and `trapped_chest` are listed twice: their ordinary item model and
    their `minecraft:local_time` christmas branch select the same static chest
    special with a different texture.  Both entries are the exact (base,
    texture) pairs present in the local 26.3 pack, so a base that the native pack
    never pairs with that texture is rejected instead of being rendered with a
    guessed texture.
    """
    node = definition.get("model")
    if definition.get("oversized_in_gui", False) or not isinstance(node, dict) or set(node) != {"type", "base", "model"} or node.get("type") != "minecraft:special":
        raise Unsupported("static chest special requires exact root wrapper")
    special = node["model"]
    permitted = {
        ("minecraft:item/copper_chest", "minecraft:copper"),
        ("minecraft:item/exposed_copper_chest", "minecraft:copper_exposed"),
        ("minecraft:item/weathered_copper_chest", "minecraft:copper_weathered"),
        ("minecraft:item/oxidized_copper_chest", "minecraft:copper_oxidized"),
        ("minecraft:item/ender_chest", "minecraft:ender"),
        ("minecraft:item/chest", "minecraft:normal"),
        ("minecraft:item/trapped_chest", "minecraft:trapped"),
        ("minecraft:item/chest", "minecraft:christmas"),
        ("minecraft:item/trapped_chest", "minecraft:christmas"),
    }
    if not isinstance(special, dict) or set(special) != {"type", "texture"} or special.get("type") != "minecraft:chest":
        raise Unsupported("unsupported chest special renderer")
    base = node["base"]
    if not isinstance(base, str) or (base, special.get("texture")) not in permitted:
        raise Unsupported("invalid static chest special base or texture")
    model = pack.model(base)
    texture = special["texture"]
    _, image = pack.texture("minecraft:entity/chest/" + texture.removeprefix("minecraft:"), {})
    matrix, normal_matrix, trusted = gui_matrices(model)
    quads = []
    for origin, low, high, face_uvs in _CHEST_CUBES:
        low, high, origin = np.asarray(low, dtype=np.float32), np.asarray(high, dtype=np.float32), np.asarray(origin, dtype=np.float32)
        for direction, normal, uv in zip(_ENTITY_DIRECTIONS, _NORMALS, face_uvs):
            raw = np.asarray([[high[i] if corner[i] else low[i] for i in range(3)] for corner in CORNERS[direction]], dtype=np.float32) + origin
            position = raw / np.float32(16)
            quads.append({"gui_position": [transform_position(matrix, point) for point in position], "uv": uv,
                          "gui_normal": transform_normal(normal_matrix, normal, trusted)})
    return [("special_chest:" + texture, raster_explicit(image, quads, model.get("gui_light", "side")))]


def skull_special_layers(pack, definition):
    """Return the fixed-skin, zero-animation SkullModel item specials only."""
    node = definition.get("model")
    if definition.get("oversized_in_gui", False) or not isinstance(node, dict) or set(node) != {"type", "base", "model", "transformation"} or node.get("type") != "minecraft:special":
        raise Unsupported("skull special requires exact root wrapper")
    special = node["model"]
    if not isinstance(special, dict) or set(special) != {"type", "kind"} or special.get("type") != "minecraft:head" or special.get("kind") not in _SKULL_TEXTURES:
        raise Unsupported("unsupported skull special renderer")
    kind = special["kind"]
    expected_base = "minecraft:item/dragon_head" if kind == "dragon" else "minecraft:item/template_skull"
    if node.get("base") != expected_base:
        raise Unsupported("invalid skull special base model")
    transform = node["transformation"]
    if not isinstance(transform, dict) or set(transform) != set(_EXPECTED_SKULL_TRANSFORM) or not all(_same_vector(transform[field], expected) for field, expected in _EXPECTED_SKULL_TRANSFORM.items()):
        raise Unsupported("skull special transformation differs from native static model")
    model = pack.model(node["base"])
    _, image = pack.texture(_SKULL_TEXTURES[kind], {}, allow_nonsquare=True)
    matrix, normal_matrix, trusted = gui_matrices(model)
    quads = []
    if kind == "dragon":
        for position, uv, normal in _dragon_head_quads():
            quads.append({"gui_position": [transform_position(matrix, point) for point in position], "uv": uv,
                          "gui_normal": transform_normal(normal_matrix, normal, trusted)})
        return [("special_skull:dragon", raster_explicit(image, quads, model.get("gui_light", "side")))]
    cubes = (_SKULL_CUBE, _ZOMBIE_HAT_CUBE) if kind == "zombie" else (_SKULL_CUBE,)
    for origin, low, high, face_uvs in cubes:
        low, high, origin = np.asarray(low, dtype=np.float32), np.asarray(high, dtype=np.float32), np.asarray(origin, dtype=np.float32)
        for direction, normal, uv in zip(_ENTITY_DIRECTIONS, _NORMALS, face_uvs):
            raw = np.asarray([[high[i] if corner[i] else low[i] for i in range(3)] for corner in CORNERS[direction]], dtype=np.float32) + origin
            position = raw / np.float32(16)
            position[:, 1:] *= -np.float32(1)
            position += np.asarray((.5, 0, .5), dtype=np.float32)
            local_normal = normal * np.asarray((1, -1, -1), dtype=np.float32)
            quads.append({"gui_position": [transform_position(matrix, point) for point in position], "uv": uv,
                          "gui_normal": transform_normal(normal_matrix, local_normal, trusted)})
    return [("special_skull:" + kind, raster_explicit(image, quads, model.get("gui_light", "side")))]


def conduit_special_layers(pack, definition):
    """Return the no-data, inactive conduit shell used by the item renderer."""
    node = definition.get("model")
    if definition.get("oversized_in_gui", False) or not isinstance(node, dict) or set(node) != {"type", "base", "model", "transformation"} or node.get("type") != "minecraft:special":
        raise Unsupported("conduit special requires exact root wrapper")
    if node.get("base") != "minecraft:item/conduit":
        raise Unsupported("invalid conduit special base model")
    special = node["model"]
    if not isinstance(special, dict) or special != {"type": "minecraft:conduit"}:
        raise Unsupported("unsupported conduit special renderer")
    transform = node["transformation"]
    if not isinstance(transform, dict) or set(transform) != set(_EXPECTED_CONDUIT_TRANSFORM) or not all(_same_vector(transform[field], expected) for field, expected in _EXPECTED_CONDUIT_TRANSFORM.items()):
        raise Unsupported("conduit special transformation differs from native static model")
    model = pack.model(node["base"])
    _, image = pack.texture("minecraft:entity/conduit/base", {}, allow_nonsquare=True)
    matrix, normal_matrix, trusted = gui_matrices(model)
    origin, low, high, face_uvs = _CONDUIT_CUBE
    low, high, origin = np.asarray(low, dtype=np.float32), np.asarray(high, dtype=np.float32), np.asarray(origin, dtype=np.float32)
    quads = []
    for direction, normal, uv in zip(_ENTITY_DIRECTIONS, _NORMALS, face_uvs):
        raw = np.asarray([[high[i] if corner[i] else low[i] for i in range(3)] for corner in CORNERS[direction]], dtype=np.float32) + origin
        position = raw / np.float32(16) + np.asarray((.5, .5, .5), dtype=np.float32)
        quads.append({"gui_position": [transform_position(matrix, point) for point in position], "uv": uv,
                      "gui_normal": transform_normal(normal_matrix, normal, trusted)})
    return [("special_conduit:inactive_shell", raster_explicit(image, quads, model.get("gui_light", "side")))]


def copper_golem_statue_special_layers(pack, definition):
    """Bake exactly the no-BLOCK_STATE standing copper-golem statue pose.

    ``ItemBlockState`` returns null when component 78 is absent, selecting the
    item's explicit fallback.  Other poses require decoded block-state data and
    are rejected by the caller before this static adapter is reached.
    """
    node = definition.get("model")
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) != {"type", "base", "model"} or node.get("type") != "minecraft:special"
            or node.get("base") != "minecraft:item/template_copper_golem_statue"):
        raise Unsupported("copper golem statue special requires exact native fallback")
    special = node["model"]
    if (not isinstance(special, dict) or set(special) != {"type", "pose", "texture"}
            or special.get("type") != "minecraft:copper_golem_statue" or special.get("pose") != "standing"
            or special.get("texture") not in _COPPER_GOLEM_TEXTURES):
        raise Unsupported("unsupported copper golem statue pose or texture")
    transform = definition.get("selector_transformation")
    if (not isinstance(transform, dict) or set(transform) != set(_EXPECTED_COPPER_GOLEM_STATUE_TRANSFORM)
            or not all(_same_vector(transform[field], expected)
                       for field, expected in _EXPECTED_COPPER_GOLEM_STATUE_TRANSFORM.items())):
        raise Unsupported("copper golem statue transformation differs from native standing model")
    model = pack.model(node["base"])
    texture = special["texture"]
    _, image = pack.texture(_COPPER_GOLEM_TEXTURES[texture], {})
    matrix, normal_matrix, trusted = gui_matrices(model)
    quads = []
    for origin, low, high, tex_u, tex_v, deformation in _COPPER_GOLEM_CUBES:
        cube_quads = (_deformed_modelpart_cube_quads(low, high, tex_u, tex_v, (64, 64), np.float32(deformation))
                      if deformation else _modelpart_cube_quads(low, high, tex_u, tex_v, (64, 64)))
        for raw, uv, normal in cube_quads:
            # CopperGolemStatueModel.setupAnim resets root.y then applies
            # root.zRot=PI.  The item's select-root transformation follows:
            # T(.5,1.5,.5) * S(1,-1,-1), yielding (-x, y, -z) here.
            position = (raw + np.asarray(origin, dtype=np.float32)) / np.float32(16)
            position[:, 0] *= -np.float32(1)
            position[:, 2] *= -np.float32(1)
            position += np.asarray((.5, 1.5, .5), dtype=np.float32)
            local_normal = normal * np.asarray((-1, 1, -1), dtype=np.float32)
            quads.append({"gui_position": [transform_position(matrix, point) for point in position], "uv": uv,
                          "gui_normal": transform_normal(normal_matrix, local_normal, trusted)})
    return [("special_copper_golem_statue:standing:" + texture,
             raster_explicit(image, quads, model.get("gui_light", "side")))]


def banner_special_layers(pack, definition):
    """Bake the exact no-BANNER_PATTERNS GUI banner the native special submits.

    Native contract, all read from the local 26.3 client jar:

    * ``BannerSpecialRenderer$Unbaked``'s codec takes ``color`` (required) and
      ``attachment`` defaulting to ``AttachmentType.GROUND``; the item JSON never
      sets ``attachment``, so GROUND (the standing model) is the only branch here.
    * ``BannerSpecialRenderer.extractArgument`` reads component 74
      (``BANNER_PATTERNS``); ``submit`` substitutes ``BannerPatternLayers.EMPTY``
      when that is null, so a plain banner draws zero pattern layers.
    * ``BannerRenderer.submitBanner`` submits ``BannerModel`` (``pole`` + ``bar``)
      with ``Sheets.BANNER_BASE``, then ``BannerFlagModel`` (``flag``) with the
      same sheet, then ``submitPatterns`` -> ``submitPatternLayer`` with
      ``Sheets.BANNER_PATTERN_BASE`` tinted by
      ``DyeColor.getTextureDiffuseColor``.

    ``entity/banner/banner_base.png`` carries the pole and bar pixels but its flag
    region is fully opaque light grey, while ``entity/banner/base.png`` carries
    the flag pixels and leaves the pole/bar region fully transparent.  Even with
    an empty pattern list ``submitPatterns`` calls ``submitPatternLayer`` once for
    ``BANNER_PATTERN_BASE`` tinted by the dye colour, and that layer covers the
    opaque grey ``BANNER_BASE`` flag.  So the visible GUI result is exactly
    pole/bar + dye-tinted flag, which this adapter bakes into one sprite.

    The colour is fixed by the *item model JSON*, not by a data component, so each
    root's tint is known at generation time.  Pre-multiplying the flag sprite by
    the recorded dye colour is equivalent to the native `submitModel` colour
    argument because the flag is an opaque cutout drawn over the grey base.
    """
    node = definition.get("model")
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) != {"type", "base", "model", "transformation"}
            or node.get("type") != "minecraft:special"
            or node.get("base") != "minecraft:item/template_banner"):
        raise Unsupported("banner special requires exact native root wrapper")
    special = node["model"]
    if (not isinstance(special, dict) or set(special) != {"type", "color"}
            or special.get("type") != "minecraft:banner"
            or special.get("color") not in BANNER_DYE_COLORS):
        raise Unsupported("unsupported banner special color")
    transform = node["transformation"]
    if (not isinstance(transform, dict) or set(transform) != set(_EXPECTED_BANNER_TRANSFORM)
            or not all(_same_vector(transform[field], expected)
                       for field, expected in _EXPECTED_BANNER_TRANSFORM.items())):
        raise Unsupported("banner special transformation differs from native model")
    model = pack.model(node["base"])
    _, pole_bar_image = pack.texture("minecraft:entity/banner/banner_base", {})
    _, flag_image = pack.texture("minecraft:entity/banner/base", {})
    color = special["color"]
    argb = BANNER_DYE_COLORS[color]
    tint = np.asarray(((argb >> 16) & 0xFF, (argb >> 8) & 0xFF, argb & 0xFF), dtype=np.float64) / 255.0
    pole_bar_pixels = np.asarray(pole_bar_image, dtype=np.uint8)
    flag_pixels = np.asarray(flag_image, dtype=np.float64).copy()
    flag_pixels[:, :, :3] = np.rint(flag_pixels[:, :, :3] * tint).clip(0, 255)
    flag_pixels = flag_pixels.astype(np.uint8)
    matrix, normal_matrix, trusted = gui_matrices(model)
    textured = []
    for name, offset, low, high, tex_u, tex_v in _BANNER_CUBES:
        # ground_banner emits pole+bar at the root; ground_flag's flag part sits at
        # offset (0,-44,0).  Both bake at 64x64 and then take the select-root
        # special transform T(.5,0,.5) * S(.6666667,-.6666667,-.6666667).
        source = flag_pixels if name == "flag" else pole_bar_pixels
        part_offset = np.asarray(offset, dtype=np.float32)
        for raw, uv, normal in _modelpart_cube_quads(low, high, tex_u, tex_v, (64, 64)):
            position = (raw + part_offset) / np.float32(16)
            position[:, 0] *= np.float32(.6666667)
            position[:, 1] *= np.float32(-.6666667)
            position[:, 2] *= np.float32(-.6666667)
            position += np.asarray((.5, 0, .5), dtype=np.float32)
            local_normal = normal * np.asarray((.6666667, -.6666667, -.6666667), dtype=np.float32)
            textured.append((source, {
                "gui_position": [transform_position(matrix, point) for point in position],
                "uv": uv,
                "gui_normal": transform_normal(normal_matrix, local_normal, trusted)}))
    if not textured:
        raise Unsupported("banner special geometry is incomplete")
    return [("special_banner:" + color, raster_explicit_textured(textured, model.get("gui_light", "side")))]


def _deformed_modelpart_cube_quads(low, high, tex_u, tex_v, texture_size, deformation):
    """Preserve ModelPart's nominal UV unwrap while expanding its box bounds."""
    low = np.asarray(low, dtype=np.float32)
    high = np.asarray(high, dtype=np.float32)
    for raw, uv, normal in _modelpart_cube_quads(low, high, tex_u, tex_v, texture_size):
        raw = np.where(raw == low, low - deformation, high + deformation)
        yield raw, uv, normal


def decorated_pot_special_layers(pack, definition):
    """Bake only the native no-component decorated-pot renderer pose.

    ``DecoratedPotSpecialRenderer`` supplies ``PotDecorations.EMPTY`` when the
    stack has no POT_DECORATIONS component.  The caller marks this image as a
    component conditional so a decorated stack never silently uses it.
    """
    node = definition.get("model")
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) != {"type", "base", "model"} or node.get("type") != "minecraft:special"
            or node.get("base") != "minecraft:item/decorated_pot"
            or node.get("model") != {"type": "minecraft:decorated_pot"}):
        raise Unsupported("decorated pot special requires exact native root")
    model = pack.model(node["base"])
    _, base = pack.texture("minecraft:entity/decorated_pot/decorated_pot_base", {}, allow_nonsquare=True)
    _, side = pack.texture("minecraft:entity/decorated_pot/decorated_pot_side", {}, allow_nonsquare=True)
    matrix, normal_matrix, trusted = gui_matrices(model)
    textured = []

    def add(texture, positions, uv, normal):
        textured.append((texture, {"gui_position": [transform_position(matrix, point) for point in positions],
                                   "uv": uv, "gui_normal": transform_normal(normal_matrix, normal, trusted)}))

    # DecoratedPotRenderer.createBaseLayer: two neck boxes on a ModelPart at
    # offset(0, 37, 16), xRot=PI.  UVs use the nominal dimensions even where
    # CubeDeformation changes the emitted bounds.
    for low, high, tex_u, tex_v, deformation in (
            ((4, 17, 4), (12, 20, 12), 0, 0, np.float32(-.1)),
            ((5, 20, 5), (11, 21, 11), 0, 5, np.float32(.2))):
        for raw, uv, normal in _deformed_modelpart_cube_quads(low, high, tex_u, tex_v, (32, 32), deformation):
            position = raw / np.float32(16)
            position[:, 1] = np.float32(37 / 16) - position[:, 1]
            position[:, 2] = np.float32(1) - position[:, 2]
            add(base, position, uv, normal * np.asarray((1, -1, -1), dtype=np.float32))

    # The base layer's zero-height top/bottom planes retain only their visible
    # native-facing polygons, avoiding a duplicate coplanar raster tie.
    for origin, expected_normal in (((1, 16, 1), np.asarray((0, 1, 0), dtype=np.float32)),
                                    ((1, 0, 1), np.asarray((0, -1, 0), dtype=np.float32))):
        for raw, uv, normal in _modelpart_cube_quads((0, 0, 0), (14, 0, 14), -14, 13, (32, 32)):
            if np.array_equal(normal, expected_normal):
                add(base, (raw + np.asarray(origin, dtype=np.float32)) / np.float32(16), uv, normal)

    # DecoratedPotRenderer.createSidesLayer emits one north-facing 14x16 plane
    # per cardinal side.  Every empty decoration resolves to the same blank
    # side sprite; retain each transformed polygon in the shared depth stream.
    plane = next((entry for entry in _modelpart_cube_quads((0, 0, 0), (14, 16, 0), 1, 0, (16, 16))
                  if np.array_equal(entry[2], np.asarray((0, 0, -1), dtype=np.float32))))
    raw, uv, _ = plane
    for position, normal in (
            (np.column_stack((raw[:, 0] + 1, 16 - raw[:, 1], np.full(4, 15))), (0, 0, 1)),
            (np.column_stack((15 - raw[:, 0], 16 - raw[:, 1], np.full(4, 1))), (0, 0, -1)),
            (np.column_stack((np.full(4, 1), 16 - raw[:, 1], raw[:, 0] + 1)), (-1, 0, 0)),
            (np.column_stack((np.full(4, 15), 16 - raw[:, 1], 15 - raw[:, 0])), (1, 0, 0))):
        add(side, position.astype(np.float32) / np.float32(16), uv, np.asarray(normal, dtype=np.float32))
    return [("special_decorated_pot:empty", raster_explicit_textured(textured, model.get("gui_light", "side")))]


def static_special_layers(pack, definition):
    """Dispatch native special renderers with fully static GUI poses only."""
    node = definition.get("model")
    special = node.get("model") if isinstance(node, dict) else None
    renderer = special.get("type") if isinstance(special, dict) else None
    if renderer == "minecraft:shulker_box":
        return shulker_special_layers(pack, definition)
    if renderer == "minecraft:chest":
        return copper_chest_special_layers(pack, definition)
    if renderer == "minecraft:head":
        return skull_special_layers(pack, definition)
    if renderer == "minecraft:conduit":
        return conduit_special_layers(pack, definition)
    if renderer == "minecraft:copper_golem_statue":
        return copper_golem_statue_special_layers(pack, definition)
    if renderer == "minecraft:decorated_pot":
        return decorated_pot_special_layers(pack, definition)
    if renderer == "minecraft:banner":
        return banner_special_layers(pack, definition)
    raise Unsupported("unsupported special renderer")

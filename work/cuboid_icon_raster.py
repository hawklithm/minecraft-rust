"""Bounded static cutout GUI rasterizer; dynamic/translucent paths stay explicit.

Geometry follows the independently checked 26.3 FaceBakery/GUI pose port.
This CPU raster is not an original-game GPU pixel oracle.
"""
from __future__ import annotations

import numpy as np
from PIL import Image

from cuboid_icon_geometry import bake_geometry
from item_icon_errors import Unsupported
from item_icon_tints import rgb_multiplier

SIDE = 32
# Actual Lighting private vectors transformed by its ITEMS_3D/ITEMS_FLAT poses.
LIGHTS = {
    "side": np.array(((-.9334392, -.26269472, -.24430016), (-.10357137, -.9766068, .18844642)), dtype=np.float32),
    "front": np.array(((-.222519, -.17149863, .9597257), (-.21501213, -.97182524, .0965678)), dtype=np.float32),
}


def raster(pack, model):
    return raster_parts(pack, [(model, None)])


def raster_explicit(texture, quads, lighting="side"):
    """Raster native-derived GUI quads that share one opaque/cutout texture.

    Special item renderers use entity-model geometry rather than JSON cuboids.
    Keeping their already-transformed quad stream separate prevents us from
    pretending that it is an ordinary block model while reusing the exact same
    depth, lighting, scissor, and alpha rules as ``raster_parts``.
    """
    return raster_explicit_textured([(texture, quad) for quad in quads], lighting)


def _require_cutout(alpha):
    """Reject a sampled texel the native cutout path would blend rather than cut.

    `assets/minecraft/shaders/core/position_tex.fsh` (local 26.3) discards only
    `color.a == 0.0` and otherwise writes the texel unchanged, so the entity
    cutout render type used by the skull specials is a pure 0/255 test.  A
    partially transparent sampled texel would need the native blend/sort path,
    which this CPU cache cannot claim.
    """
    if alpha not in (0, 255):
        raise Unsupported("translucent explicit quad texture requires native blend/sort path")


def raster_explicit_textured(textured_quads, lighting="side"):
    """Raster explicit GUI quads with a per-quad opaque/cutout source texture.

    Entity-style special renderers such as decorated pots submit several model
    parts through distinct native sprites.  They still share one depth stream,
    so composing already-rasterized layers would give the wrong occlusion.
    """
    lights = LIGHTS.get(lighting)
    if lights is None:
        raise Unsupported("unknown cuboid GUI lighting")
    if not textured_quads or len(textured_quads) > 4096:
        raise Unsupported("missing or oversized explicit GUI quad stream")
    pixels = np.zeros((SIDE, SIDE, 4), dtype=np.uint8)
    depth = np.full((SIDE, SIDE), -np.inf)
    for texture, quad in textured_quads:
        raw = np.asarray(texture)
        if raw.ndim != 3 or raw.shape[2] != 4 or not raw.shape[0] or not raw.shape[1]:
            raise Unsupported("invalid explicit quad texture")
        points = np.asarray(quad["gui_position"], dtype=np.float64)
        uv = np.asarray(quad["uv"], dtype=np.float64)
        normal = np.asarray(quad["gui_normal"], dtype=np.float64)
        if points.shape != (4, 3) or uv.shape != (4, 2) or normal.shape != (3,):
            raise Unsupported("invalid explicit GUI quad")
        if not np.isfinite(points).all() or not np.isfinite(uv).all() or not np.isfinite(normal).all() or np.any(uv < 0) or np.any(uv > 1):
            raise Unsupported("explicit GUI quad values outside bounds")
        points[:, :2] = (points[:, :2] + .5) * SIDE
        light = min(1., .4 + .6 * sum(max(0., float(np.dot(direction, normal))) for direction in lights))
        for indices in ((0, 1, 2), (0, 2, 3)):
            triangle = points[list(indices)]
            a, b, c = triangle[:, :2]
            edge0, edge1 = b - a, c - a
            area = edge0[0] * edge1[1] - edge0[1] * edge1[0]
            if area >= -1e-12:
                continue
            low = np.maximum(0, np.ceil(triangle[:, :2].min(axis=0) - .5).astype(int))
            high = np.minimum(SIDE - 1, np.floor(triangle[:, :2].max(axis=0) - .5).astype(int))
            for y in range(low[1], high[1] + 1):
                for x in range(low[0], high[0] + 1):
                    point = np.array((x + .5, y + .5)) - a
                    v = (point[0] * edge1[1] - point[1] * edge1[0]) / area
                    w = (edge0[0] * point[1] - edge0[1] * point[0]) / area
                    weights = np.array((1 - v - w, v, w))
                    if np.any(weights < -1e-10):
                        continue
                    z = float(weights @ triangle[:, 2])
                    if z < depth[y, x]:
                        continue
                    texcoord = weights @ uv[list(indices)]
                    tx = min(raw.shape[1] - 1, max(0, int(texcoord[0] * raw.shape[1])))
                    ty = min(raw.shape[0] - 1, max(0, int(texcoord[1] * raw.shape[0])))
                    color = raw[ty, tx]
                    if color[3] == 0:
                        continue
                    _require_cutout(int(color[3]))
                    pixels[y, x, :3] = np.rint(color[:3].astype(float) * light).clip(0, 255).astype(np.uint8)
                    pixels[y, x, 3] = 255
                    depth[y, x] = z
    if not np.any(pixels[:, :, 3]):
        raise Unsupported("explicit GUI quad raster is empty")
    return Image.fromarray(pixels, "RGBA")


def raster_parts(pack, parts, tick=None):
    if not parts:
        raise Unsupported("cuboid model has no renderable parts")
    lighting = parts[0][0].get("gui_light", "side")
    lights = LIGHTS.get(lighting)
    if lights is None:
        raise Unsupported("unknown cuboid GUI lighting")
    records = []
    for part in parts:
        model, translation = part[:2]
        colors = part[2] if len(part) == 3 else []
        if model.get("gui_light", "side") != lighting:
            raise Unsupported("mixed composite GUI lighting requires native first-layer lighting")
        _, quads = bake_geometry(model, translation)
        textures = {}
        records.extend((quad, model, textures, colors) for quad in quads)
        if len(records) > 4096:
            raise Unsupported("composite quad count exceeds cache bound")
    if not records:
        raise Unsupported("cuboid model has no renderable faces")
    pixels = np.zeros((SIDE, SIDE, 4), dtype=np.uint8)
    depth = np.full((SIDE, SIDE), -np.inf)
    for quad, model, textures, colors in records:
        reference = quad["texture_reference"]
        if reference not in textures:
            # CuboidFace.texture is a slot name; Native TextureSlots accepts
            # both bare slot names and names prefixed by '#'.
            path, image = pack.texture("#" + reference.removeprefix("#"), model.get("textures", {}), tick=tick)
            raw = np.asarray(image)
            if np.any((raw[:, :, 3] != 0) & (raw[:, :, 3] != 255)):
                raise Unsupported("translucent cuboid sprite requires native blend/sort path")
            textures[reference] = (path, raw)
        _, texture = textures[reference]
        points = np.array([v["gui_position"] for v in quad["vertices"]], dtype=np.float64)
        # The native ordinary GuiItemAtlas uses a slot-sized scissor. Keep
        # the original projection and clip raster coverage to that viewport.
        points[:, :2] = (points[:, :2] + .5) * SIDE
        uv = np.array([v["uv"] for v in quad["vertices"]], dtype=np.float64)
        if np.any(uv < 0) or np.any(uv > 1):
            raise Unsupported("cuboid UV outside single sprite bounds")
        light = min(1., .4 + .6 * sum(max(0., float(np.dot(direction, quad["gui_normal"]))) for direction in lights))
        tint = rgb_multiplier(colors, quad["tint_index"])
        for indices in ((0, 1, 2), (0, 2, 3)):
            triangle = points[list(indices)]
            a, b, c = triangle[:, :2]
            edge0, edge1 = b - a, c - a
            area = edge0[0] * edge1[1] - edge0[1] * edge1[0]
            # GUI has downward-positive Y after the native pose's Y flip.
            if area >= -1e-12:
                continue
            low = np.maximum(0, np.ceil(triangle[:, :2].min(axis=0) - .5).astype(int))
            high = np.minimum(SIDE - 1, np.floor(triangle[:, :2].max(axis=0) - .5).astype(int))
            for y in range(low[1], high[1] + 1):
                for x in range(low[0], high[0] + 1):
                    point = np.array((x + .5, y + .5)) - a
                    v = (point[0] * edge1[1] - point[1] * edge1[0]) / area
                    w = (edge0[0] * point[1] - edge0[1] * point[0]) / area
                    weights = np.array((1 - v - w, v, w))
                    if np.any(weights < -1e-10):
                        continue
                    z = float(weights @ triangle[:, 2])
                    if z < depth[y, x]:
                        continue
                    texcoord = weights @ uv[list(indices)]
                    tx = min(texture.shape[1] - 1, max(0, int(texcoord[0] * texture.shape[1])))
                    ty = min(texture.shape[0] - 1, max(0, int(texcoord[1] * texture.shape[0])))
                    color = texture[ty, tx]
                    if color[3] == 0:
                        continue
                    pixels[y, x, :3] = np.rint(color[:3].astype(float) * tint * light).clip(0, 255).astype(np.uint8)
                    pixels[y, x, 3] = 255
                    depth[y, x] = z
    if not np.any(pixels[:, :, 3]):
        raise Unsupported("cuboid GUI raster is empty")
    return Image.fromarray(pixels, "RGBA")

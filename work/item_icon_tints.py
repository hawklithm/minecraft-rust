"""Only constant and fixed-climate grass colors are safe to bake into this cache."""
import io
import math

import numpy as np
from PIL import Image

from item_icon_errors import Unsupported


def grass_coordinates(temperature=.5, downfall=1):
    # The native record stores floats, then ColorMapColorUtil promotes to
    # double before multiplying climate values and truncating coordinates.
    temperature, downfall = float(np.float32(temperature)), float(np.float32(downfall))
    if not all(math.isfinite(value) and 0 <= value <= 1 for value in (temperature, downfall)):
        raise Unsupported("grass tint climate outside native codec range")
    return int((1 - temperature) * 255), int((1 - downfall * temperature) * 255)


def static_tints(pack, sources):
    if not isinstance(sources, list) or len(sources) > 64:
        raise Unsupported("invalid or oversized item tint sources")
    colors = []
    for source in sources:
        if not isinstance(source, dict):
            raise Unsupported("item tint source must be an object")
        kind = source.get("type")
        if kind == "minecraft:constant":
            value = source.get("value")
            if not isinstance(value, int) or not -(1 << 31) <= value < (1 << 31):
                raise Unsupported("constant tint must be a native signed integer")
            color = value | 0xFF000000  # Native Constant constructor ARGB.opaque.
        elif kind == "minecraft:grass":
            path = "assets/minecraft/textures/colormap/grass.png"
            if not hasattr(pack, "grass_colormap"):
                with Image.open(io.BytesIO(pack.read(path))) as image:
                    if image.size != (256, 256):
                        raise Unsupported("grass colormap must match native256 dimensions")
                    pack.grass_colormap = image.convert("RGBA")
            x, y = grass_coordinates(source.get("temperature", .5), source.get("downfall", 1))
            red, green, blue, alpha = pack.grass_colormap.getpixel((x, y))
            color = (alpha << 24) | (red << 16) | (green << 8) | blue
        else:
            raise Unsupported("runtime item tint source " + str(kind))
        color &= 0xFFFFFFFF
        if color >> 24 != 255:
            raise Unsupported("nonopaque colormap tint requires native alpha path")
        colors.append(color)
    return colors


def rgb_multiplier(colors, index):
    color = colors[index] if 0 <= index < len(colors) else 0xFFFFFFFF
    return np.array(((color >> 16) & 255, (color >> 8) & 255, color & 255), dtype=float) / 255


def tinted_generated_layers(layers, colors):
    result = []
    for index, (source, image) in enumerate(layers):
        color = colors[index] if index < len(colors) else 0xFFFFFFFF
        if color != 0xFFFFFFFF:
            pixels = np.array(image, copy=True)
            pixels[:, :, :3] = np.rint(pixels[:, :, :3].astype(float) * rgb_multiplier(colors, index)).clip(0, 255).astype(np.uint8)
            image = Image.fromarray(pixels, "RGBA")
            source = "static_tint:" + source + ":" + f"{color:08x}"
        result.append((source, image))
    return result

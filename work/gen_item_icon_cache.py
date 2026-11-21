"""Build a bounded GUI sprite cache from the user's local 26.3 client pack.

Generated layers, bounded static cutout cuboid models, and verified potion
runtime-tint recipes are admitted here. Other dynamic tints, animation and
translucent cuboids keep an
explicit reason in the manifest; no block face or arbitrary hue substitutes
for an unimplemented item model. Original resources stay in the ignored cache.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import tempfile
import zipfile

from PIL import Image
from item_icon_errors import Unsupported

ROOT = Path(__file__).resolve().parent.parent
SCHEMA = 10
SIDE = 1024
MAX_PAGES = 8
MAX_RESOURCE = 2 * 1024 * 1024


def crc32c(data: bytes) -> int:
    table = []
    for value in range(256):
        for _ in range(8):
            value = (value >> 1) ^ (0x82F63B78 if value & 1 else 0)
        table.append(value)
    value = 0xFFFFFFFF
    for byte in data:
        value = table[(value ^ byte) & 255] ^ (value >> 8)
    return value ^ 0xFFFFFFFF


def canonical(value: str) -> str:
    if not isinstance(value, str):
        raise Unsupported("resource key must be a string")
    namespace, path = value.split(":", 1) if ":" in value else ("minecraft", value)
    if not re.fullmatch(r"[a-z0-9_.-]+", namespace) or not re.fullmatch(r"[a-z0-9/._-]+", path):
        raise Unsupported("invalid resource key")
    if any(part in ("", ".", "..") for part in path.split("/")):
        raise Unsupported("noncanonical resource path")
    return namespace + ":" + path


def resource(key: str, kind: str, suffix: str) -> str:
    namespace, path = canonical(key).split(":", 1)
    return f"assets/{namespace}/{kind}/{path}{suffix}"


def registered_keys() -> list[str]:
    text = (ROOT / "component_core/src/item_prototypes_data.rs").read_text(encoding="utf8")
    array = text.split("pub const ITEM_KEYS:", 1)[1].split("=", 1)[1].split("];", 1)[0]
    keys = re.findall(r'"(minecraft:[a-z0-9_/.-]+)"', array)
    if not keys or keys[0] != "minecraft:air" or len(keys) != len(set(keys)):
        raise ValueError("invalid owning item key table")
    return keys


class Pack:
    def __init__(self, archive: zipfile.ZipFile):
        self.archive = archive
        self.sources: dict[str, str] = {}
        self.models: dict[str, dict] = {}

    def read(self, path: str) -> bytes:
        try:
            info = self.archive.getinfo(path)
        except KeyError as error:
            raise Unsupported("missing resource " + path) from error
        if info.file_size > MAX_RESOURCE:
            raise Unsupported("resource exceeds cache input bound: " + path)
        data = self.archive.read(info)
        self.sources[path] = hashlib.sha256(data).hexdigest()
        return data

    def json(self, path: str) -> dict:
        value = json.loads(self.read(path))
        if not isinstance(value, dict):
            raise Unsupported("resource must be a JSON object: " + path)
        return value

    def model(self, name: str, seen: frozenset[str] = frozenset()) -> dict:
        name = canonical(name)
        if name in seen or len(seen) >= 64:
            raise Unsupported("model inheritance cycle/depth")
        if name == "minecraft:builtin/generated":
            return {"generated": True, "textures": {}, "display": {}}
        if name in self.models:
            return self.models[name]
        raw = self.json(resource(name, "models", ".json"))
        parent = self.model(raw["parent"], seen | {name}) if "parent" in raw else {}
        merged = dict(parent)
        merged.update(raw)
        for field in ("textures", "display"):
            merged[field] = dict(parent.get(field, {})) | dict(raw.get(field, {}))
        # An explicit element definition replaces generated geometry.
        if "elements" in raw:
            merged["generated"] = False
        self.models[name] = merged
        return merged

    def material(self, value, textures: dict) -> tuple[str, bool]:
        seen = set()
        while isinstance(value, str) and value.startswith("#"):
            if value in seen or len(seen) >= 64:
                raise Unsupported("texture reference cycle/depth")
            seen.add(value)
            value = textures.get(value[1:])
            if not isinstance(value, (str, dict)):
                raise Unsupported("missing texture reference")
        force_translucent = False
        if isinstance(value, dict):
            force_translucent = value.get("force_translucent", False)
            value = value.get("sprite")
        return canonical(value), force_translucent

    def animation(self, path: str, image: Image.Image):
        """Parse the bounded vanilla sprite-animation contract without guessing frames."""
        metadata_path = path + ".mcmeta"
        if metadata_path not in self.archive.namelist():
            return None
        metadata = self.json(metadata_path)
        animation = metadata.get("animation")
        if animation is None:
            return None
        if not isinstance(animation, dict):
            raise Unsupported("invalid sprite animation metadata")
        width = animation.get("width", image.width)
        height = animation.get("height", image.width)
        if not isinstance(width, int) or not isinstance(height, int) or not 1 <= width <= 512 or not 1 <= height <= 512 or image.width != width or image.height % height:
            raise Unsupported("invalid animated sprite frame dimensions")
        available = image.height // height
        if not 1 <= available <= 256:
            raise Unsupported("animated sprite frame count exceeds bound")
        default_time = animation.get("frametime", 1)
        if not isinstance(default_time, int) or not 1 <= default_time <= 12000:
            raise Unsupported("invalid animated sprite frame time")
        raw_frames = animation.get("frames", list(range(available)))
        if not isinstance(raw_frames, list) or not raw_frames or len(raw_frames) > 512:
            raise Unsupported("invalid animated sprite frame list")
        frames = []
        for frame in raw_frames:
            if isinstance(frame, int):
                index, duration = frame, default_time
            elif isinstance(frame, dict) and set(frame) <= {"index", "time"}:
                index, duration = frame.get("index"), frame.get("time", default_time)
            else:
                raise Unsupported("invalid animated sprite frame")
            if not isinstance(index, int) or not isinstance(duration, int) or not 0 <= index < available or not 1 <= duration <= 12000:
                raise Unsupported("animated sprite frame outside bounds")
            frames.append((index, duration))
        interpolate = animation.get("interpolate", False)
        if not isinstance(interpolate, bool):
            raise Unsupported("invalid animated sprite interpolation")
        return {"width": width, "height": height, "frames": frames, "interpolate": interpolate}

    @staticmethod
    def animation_frame(animation, tick: int):
        """Return native-frame indices and the optional next-frame blend weight."""
        if not isinstance(tick, int) or tick < 0:
            raise Unsupported("animated sprite tick outside bounds")
        frames = animation["frames"]
        cycle = sum(duration for _, duration in frames)
        if not cycle:
            raise Unsupported("animated sprite has empty duration cycle")
        remaining = tick % cycle
        for offset, (index, duration) in enumerate(frames):
            if remaining < duration:
                next_index = frames[(offset + 1) % len(frames)][0]
                blend = remaining / duration if animation["interpolate"] else 0.0
                return index, next_index, blend
            remaining -= duration
        raise AssertionError("animation cycle selection escaped bounds")

    def animation_image(self, path: str, image: Image.Image, tick: int):
        """Return the exact current source frame; interpolation remains explicit to callers."""
        animation = self.animation(path, image)
        if animation is None:
            return image, None
        index, next_index, blend = self.animation_frame(animation, tick)
        height = animation["height"]
        frame = image.crop((0, index * height, animation["width"], (index + 1) * height))
        next_frame = image.crop((0, next_index * height, animation["width"], (next_index + 1) * height))
        return frame, {"next": next_frame, "blend": blend, "animation": animation}

    def texture(self, value: str, textures: dict, allow_nonsquare: bool = False, tick: int | None = None) -> tuple[str, Image.Image]:
        value, force_translucent = self.material(value, textures)
        if force_translucent:
            raise Unsupported("forced translucent sprite requires native blend/sort path")
        path = resource(value, "textures", ".png")
        try:
            raw = self.read(path)
            with Image.open(io.BytesIO(raw)) as image:
                rgba = image.convert("RGBA")
        except Unsupported:
            rgba = self.paletted_trim_sprite(value, path)
        animation = self.animation(path, rgba)
        if animation is not None:
            if tick is None:
                raise Unsupported("animated sprite requires tick-aware frame selection")
            rgba, interpolation = self.animation_image(path, rgba, tick)
            if interpolation is not None and animation["interpolate"] and interpolation["blend"]:
                # `animate_sprite_interpolate.fsh`: mix(CurrentSprite,
                # NextSprite, subFrame / frameTime), sampled nearest at the
                # original texel coordinates. Pillow's channel blend performs
                # the same bounded normalized channel interpolation before the
                # rasterizer's cutout/translucency contract is applied.
                rgba = Image.blend(rgba, interpolation["next"], interpolation["blend"])
        if not 1 <= rgba.width <= 512 or not 1 <= rgba.height <= 512:
            raise Unsupported("sprite dimensions exceed bound")
        if not allow_nonsquare and rgba.width != rgba.height:
            raise Unsupported("non-square generated sprite requires explicit frame geometry")
        return path, rgba

    def animated_texture(self, value: str, textures: dict) -> tuple[str, Image.Image, dict | None]:
        """Load a source sprite with its native animation metadata, if present."""
        value, force_translucent = self.material(value, textures)
        if force_translucent:
            raise Unsupported("forced translucent sprite requires native blend/sort path")
        path = resource(value, "textures", ".png")
        try:
            raw = self.read(path)
            with Image.open(io.BytesIO(raw)) as image:
                rgba = image.convert("RGBA")
        except Unsupported:
            rgba = self.paletted_trim_sprite(value, path)
        animation = self.animation(path, rgba)
        if animation is None and (not 1 <= rgba.width <= 512 or not 1 <= rgba.height <= 512):
            raise Unsupported("sprite dimensions exceed bound")
        return path, rgba, animation

    def paletted_trim_sprite(self, value: str, path: str) -> Image.Image:
        """Mirror items.json's bounded `paletted_permutations` trim sprites."""
        prefix = "minecraft:trims/items/"
        name = value.removeprefix(prefix) if value.startswith(prefix) else ""
        if not name.endswith("_trim") and "_trim_" not in name:
            raise Unsupported("missing resource " + path)
        kind, marker, material = name.partition("_trim_")
        if not marker or kind not in {"helmet", "chestplate", "leggings", "boots"}:
            raise Unsupported("missing resource " + path)
        permitted = {"amethyst", "copper", "copper_darker", "diamond", "diamond_darker", "emerald", "gold", "gold_darker", "iron", "iron_darker", "lapis", "netherite", "netherite_darker", "quartz", "redstone", "resin"}
        if material not in permitted:
            raise Unsupported("missing resource " + path)
        base_path = resource(f"minecraft:trims/items/{kind}_trim", "textures", ".png")
        palette_path = resource("minecraft:palettes/trim_base", "textures", ".png")
        target_path = resource(f"minecraft:palettes/trim/{material}", "textures", ".png")
        with Image.open(io.BytesIO(self.read(base_path))) as image:
            base = image.convert("RGBA")
        with Image.open(io.BytesIO(self.read(palette_path))) as image:
            palette = image.convert("RGBA")
        with Image.open(io.BytesIO(self.read(target_path))) as image:
            target = image.convert("RGBA")
        if palette.size != target.size or palette.width * palette.height > 256:
            raise Unsupported("trim palette dimensions are invalid")
        mapping = dict(zip(palette.getdata(), target.getdata()))
        output = Image.new("RGBA", base.size)
        output.putdata([mapping.get(pixel, pixel) for pixel in base.getdata()])
        self.sources[path] = hashlib.sha256((self.sources[base_path] + self.sources[palette_path] + self.sources[target_path]).encode()).hexdigest()
        return output

    def generated_layers(self, definition: dict) -> list[tuple[str, Image.Image]]:
        node = definition.get("model", {})
        if node.get("type") != "minecraft:model":
            raise Unsupported("item node " + str(node.get("type")))
        if node.get("tints"):
            raise Unsupported("tinted model requires stack/context tint source")
        model = self.model(node["model"])
        if not model.get("generated"):
            raise Unsupported("cuboid or special model requires GUI model geometry")
        gui = model.get("display", {}).get("gui", {})
        for field, expected in (("rotation", [0, 0, 0]), ("translation", [0, 0, 0]), ("scale", [1, 1, 1])):
            if gui.get(field, expected) != expected:
                raise Unsupported("generated model has nonidentity GUI transform")
        return self.generated_model_layers(model)

    def generated_model_layers(self, model):
        layers = []
        textures = model.get("textures", {})
        # Native ItemModelGenerator.LAYERS, verified from the local client jar.
        for index in range(5):
            key = f"layer{index}"
            if key not in textures:
                break
            layers.append(self.texture(textures[key], textures))
        if not layers:
            raise Unsupported("generated model has no renderable layers")
        return layers

    def static_layers(self, definition: dict):
        if definition.get("oversized_in_gui", False):
            raise Unsupported("oversized item requires direct GUI renderer")
        if definition.get("model", {}).get("type") == "minecraft:special":
            from item_icon_specials import static_special_layers
            status = "CUBOID_POT_CONDITIONAL" if definition.get("model", {}).get("model", {}).get("type") == "minecraft:decorated_pot" else "CUBOID_STATIC"
            return status, static_special_layers(self, definition)
        from item_icon_poses import flatten_gui_models, is_identity_pose, translated_generated_layers
        from item_icon_tints import static_tints, tinted_generated_layers
        parts = [(node, translation, self.model(node["model"]), static_tints(self, node.get("tints", []))) for node, translation in flatten_gui_models(definition.get("model", {}))]
        if len(parts) == 1 and parts[0][2].get("generated"):
            node, translation, model, colors = parts[0]
            gui = model.get("display", {}).get("gui", {})
            identity = all(gui.get(field, default) == default for field, default in (("rotation", [0, 0, 0]), ("translation", [0, 0, 0]), ("scale", [1, 1, 1])))
            if identity and is_identity_pose(translation):
                return "GENERATED_STATIC", tinted_generated_layers(self.generated_model_layers(model), colors)
            return "GENERATED_STATIC", translated_generated_layers(self, node, model, translation, colors)
        if any(model.get("generated") for _, _, model, _ in parts):
            raise Unsupported("mixed generated/composite models require shared sprite mesh depth")
        from cuboid_icon_raster import raster_parts
        image = raster_parts(self, [(model, translation, colors) for _, translation, model, colors in parts])
        if len(parts) == 1 and is_identity_pose(parts[0][1]):
            source = "cuboid:" + canonical(parts[0][0]["model"])
            if parts[0][3]:
                source += ":static_tints:" + hashlib.sha256(json.dumps(parts[0][3]).encode()).hexdigest()
        else:
            source = "posed_cuboid:" + hashlib.sha256(json.dumps(definition["model"], sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        return "CUBOID_STATIC", [(source, image)]

    def animated_cuboid_layers(self, definition: dict):
        """Bake bounded native cuboid sprite timelines, including interpolation."""
        if definition.get("oversized_in_gui", False) or definition.get("model", {}).get("type") == "minecraft:special":
            raise Unsupported("animated special or oversized item requires direct GUI renderer")
        from cuboid_icon_geometry import bake_geometry
        from item_icon_poses import flatten_gui_models
        from item_icon_tints import static_tints
        parts = [(self.model(node["model"]), translation, static_tints(self, node.get("tints", [])))
                 for node, translation in flatten_gui_models(definition.get("model", {}))]
        if not parts or any(model.get("generated") for model, _, _ in parts):
            raise Unsupported("animated generated or mixed model requires shared sprite mesh depth")
        animations = {}
        for model, translation, _ in parts:
            _, quads = bake_geometry(model, translation)
            for quad in quads:
                path, image, animation = self.animated_texture(
                    "#" + quad["texture_reference"].removeprefix("#"), model.get("textures", {}))
                if animation is not None:
                    animations[path] = animation
        if not animations:
            raise Unsupported("cuboid model has no animated sprites")
        schedules = {(tuple(animation["frames"]), animation["interpolate"]) for animation in animations.values()}
        if len(schedules) != 1:
            raise Unsupported("multiple animated cuboid sprite schedules require a shared tick compositor")
        animation = next(iter(animations.values()))
        frames = animation["frames"]
        cycle = sum(duration for _, duration in frames)
        output_frames = cycle if animation["interpolate"] else len(frames)
        if output_frames > 256 or cycle > 12000:
            raise Unsupported("animated cuboid cycle exceeds cache bound")
        from cuboid_icon_raster import raster_parts
        layers = []
        elapsed = 0
        ticks = range(cycle) if animation["interpolate"] else range(len(frames))
        for frame_index in ticks:
            image = raster_parts(self, parts, tick=frame_index if animation["interpolate"] else elapsed)
            layers.append((f"animated_cuboid:{frame_index}:{hashlib.sha256(json.dumps(definition['model'], sort_keys=True, separators=(',', ':')).encode()).hexdigest()}", image))
            if not animation["interpolate"]:
                elapsed += frames[frame_index][1]
        return "CUBOID_ANIMATED", layers, ([1] * cycle if animation["interpolate"] else [duration for _, duration in frames])

    def animated_generated_layers(self, definition: dict):
        """Bake the recorded interpolated flat sculk-vein item timeline only."""
        node = definition.get("model", {})
        if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
                or set(node) != {"type", "model"} or node.get("type") != "minecraft:model"
                or node.get("model") != "minecraft:item/sculk_vein"):
            raise Unsupported("animated generated model requires recorded sculk-vein root")
        model = self.model(node["model"])
        gui = model.get("display", {}).get("gui", {})
        if (not model.get("generated") or set(model.get("textures", {})) != {"layer0"}
                or any(gui.get(field, default) != default for field, default in
                       (("rotation", [0, 0, 0]), ("translation", [0, 0, 0]), ("scale", [1, 1, 1])))):
            raise Unsupported("animated generated model differs from recorded sculk-vein shape")
        texture = model["textures"]["layer0"]
        path, _rgba, animation = self.animated_texture(texture, model["textures"])
        if animation is None or not animation["interpolate"]:
            raise Unsupported("sculk-vein requires interpolated native animation")
        cycle = sum(duration for _, duration in animation["frames"])
        if not (1 <= cycle <= 256):
            raise Unsupported("animated generated cycle exceeds cache bound")
        digest = hashlib.sha256(json.dumps(node, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        layers = []
        for tick in range(cycle):
            _source, image = self.texture(texture, model["textures"], tick=tick)
            layers.append((f"animated_generated:{path}:{tick}:{digest}", image))
        return "CUBOID_ANIMATED", layers, [1] * cycle


def block_state_absent_cuboid_layers(pack: Pack, definition: dict):
    """Admit an ItemBlockState selector only for its native null fallback.

    Local 26.3 `ItemBlockState.get` returns null when BLOCK_STATE is absent;
    `SelectItemModel` then selects its explicit fallback.  A present component
    needs decoded property routing and must remain visibly unsupported.
    """
    node = definition.get("model", {})
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) - {"type", "property", "block_state_property", "cases", "fallback", "transformation"}
            or node.get("type") != "minecraft:select" or node.get("property") != "minecraft:block_state"
            or not isinstance(node.get("block_state_property"), str) or not isinstance(node.get("fallback"), dict)
            or not isinstance(node.get("cases"), list) or not (1 <= len(node["cases"]) <= 64)):
        raise Unsupported("block-state fallback requires exact bounded select root")
    for case in node["cases"]:
        if not isinstance(case, dict) or set(case) != {"when", "model"} or not isinstance(case["when"], str) or not isinstance(case["model"], dict):
            raise Unsupported("block-state selector case is malformed")
    fallback_definition = {"model": node["fallback"]}
    if "transformation" in node:
        # Only the native copper-golem-statue select supplies a select-root
        # special transform.  Preserve it for the strict adapter instead of
        # silently dropping an otherwise semantic field.
        fallback = node["fallback"]
        special = fallback.get("model") if isinstance(fallback, dict) else None
        if not isinstance(special, dict) or special.get("type") != "minecraft:copper_golem_statue":
            raise Unsupported("block-state fallback transformation is unsupported")
        fallback_definition["selector_transformation"] = node["transformation"]
    status, layers = pack.static_layers(fallback_definition)
    if status not in ("CUBOID_STATIC", "GENERATED_STATIC") or len(layers) != 1:
        raise Unsupported("block-state selector fallback is not one static cache sprite")
    return layers


LOCAL_TIME_PATTERN = "MM-dd"
LOCAL_TIME_CHRISTMAS = ["12-24", "12-25", "12-26"]


def local_time_chest_layers(pack: Pack, definition: dict):
    """Admit the exact normal/christmas local-date selectors for two chests.

    Native `LocalTime` (verified from the local 26.3 client jar) formats
    `new Date()` with an ICU `SimpleDateFormat("MM-dd")` on the ICU default
    calendar, so the selector value is the *system local* month-day and case
    matching is plain string equality.  Both branches must therefore be cached
    with an explicit date predicate instead of one of them becoming permanent.
    """
    node = definition.get("model", {})
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) != {"type", "cases", "fallback", "pattern", "property"}
            or node.get("type") != "minecraft:select" or node.get("property") != "minecraft:local_time"
            or node.get("pattern") != LOCAL_TIME_PATTERN or not isinstance(node.get("cases"), list)
            or len(node["cases"]) != 1 or not isinstance(node.get("fallback"), dict)):
        raise Unsupported("local-time chest requires exact native selector")
    case = node["cases"][0]
    if not isinstance(case, dict) or set(case) != {"when", "model"} or case.get("when") != LOCAL_TIME_CHRISTMAS:
        raise Unsupported("local-time chest requires exact christmas dates")
    variants = []
    for when, model in ((list(LOCAL_TIME_CHRISTMAS), case.get("model")), (None, node["fallback"])):
        if not isinstance(model, dict):
            raise Unsupported("local-time chest branch is malformed")
        status, layers = pack.static_layers({"model": model})
        if status != "CUBOID_STATIC" or len(layers) != 1:
            raise Unsupported("local-time chest branch is not static")
        variants.append((when, layers))
    return variants


def bundle_empty_gui_layers(pack: Pack, definition: dict):
    """Admit only the closed GUI branch of a local bundle item model.

    `BundleHasSelectedItem` asks `BundleItem.getSelectedItem`; an untouched
    built-in BundleContents.EMPTY has no selected item.  The open composite has
    a direct selected-item special renderer, so it is deliberately not cached.
    """
    node = definition.get("model", {})
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) != {"type", "property", "cases", "fallback"}
            or node.get("type") != "minecraft:select" or node.get("property") != "minecraft:display_context"
            or not isinstance(node.get("fallback"), dict) or not isinstance(node.get("cases"), list)
            or len(node["cases"]) != 1):
        raise Unsupported("bundle default requires exact GUI select root")
    case = node["cases"][0]
    if not isinstance(case, dict) or set(case) != {"when", "model"} or case.get("when") != "gui" or not isinstance(case.get("model"), dict):
        raise Unsupported("bundle default requires one GUI case")
    gui = case["model"]
    if (set(gui) != {"type", "property", "on_false", "on_true"}
            or gui.get("type") != "minecraft:condition" or gui.get("property") != "minecraft:bundle/has_selected_item"
            or not isinstance(gui.get("on_false"), dict) or gui["on_false"] != node["fallback"]
            or not isinstance(gui.get("on_true"), dict)):
        raise Unsupported("bundle default requires selected-item false branch")
    opened = gui["on_true"]
    if (set(opened) != {"type", "models"} or opened.get("type") != "minecraft:composite"
            or not isinstance(opened.get("models"), list) or len(opened["models"]) != 3
            or not isinstance(opened["models"][1], dict) or opened["models"][1] != {"type": "minecraft:bundle/selected_item"}):
        raise Unsupported("bundle default requires native selected-item composite")
    status, layers = pack.static_layers({"model": gui["on_false"]})
    if status != "GENERATED_STATIC" or len(layers) != 1:
        raise Unsupported("bundle default is not one static generated sprite")
    return layers


def build(jar: Path, keys: list[str]) -> tuple[dict, bytes]:
    page_bytes = SIDE * SIDE * 4
    pixels = bytearray(page_bytes)
    missing = {"x": 1, "y": 1, "width": 16, "height": 16, "layer": 0}
    for y in range(16):
        for x in range(16):
            color = bytes((248, 0, 248, 255) if (x // 8 + y // 8) % 2 == 0 else (0, 0, 0, 255))
            offset = ((y + 1) * SIDE + x + 1) * 4
            pixels[offset:offset + 4] = color
    x, y, row_height, page = 19, 1, 16, 0
    sprites: dict[str, dict] = {}
    entries = []
    with zipfile.ZipFile(jar) as archive:
        pack = Pack(archive)
        for item_id, key in enumerate(keys):
            entry = {"key": key, "id": item_id, "status": "UNSUPPORTED", "layers": []}
            try:
                definition = pack.json(resource(key, "items", ".json"))
                entry["node"] = definition.get("model", {}).get("type")
                if item_id == 0:
                    entry["status"] = "EMPTY"
                else:
                    batches = None
                    try:
                        status, layers = pack.static_layers(definition)
                    except Unsupported:
                        try:
                            status, layers, durations = pack.animated_cuboid_layers(definition)
                            entry["animation"] = {"frames": [{"duration": duration} for duration in durations]}
                        except Unsupported as animated_cuboid_error:
                            try:
                                status, layers, durations = pack.animated_generated_layers(definition)
                                entry["animation"] = {"frames": [{"duration": duration} for duration in durations]}
                            except Unsupported:
                                node = definition.get("model", {})
                                known_dynamic = (node.get("type") == "minecraft:model" and any(isinstance(source, dict) and source.get("type") in ("minecraft:potion", "minecraft:dye", "minecraft:firework") for source in node.get("tints", []))) or (node.get("type") == "minecraft:condition" and ((node.get("property") == "minecraft:has_component" and node.get("component") == "minecraft:dyed_color") or node.get("property") == "minecraft:broken")) or (node.get("type") == "minecraft:select" and node.get("property") in ("minecraft:trim_material", "minecraft:block_state", "minecraft:display_context", "minecraft:local_time"))
                                if not known_dynamic:
                                    raise animated_cuboid_error
                                if node.get("type") == "minecraft:model" and any(isinstance(source, dict) and source.get("type") in ("minecraft:potion", "minecraft:dye", "minecraft:firework") for source in node.get("tints", [])):
                                    from item_icon_runtime_tints import generated_runtime_layers
                                    layers, entry["tints"] = generated_runtime_layers(pack, definition)
                                    status = "GENERATED_TINTED"
                                else:
                                    from item_icon_runtime_tints import broken_conditional_generated_layers,dyed_conditional_generated_layers,trim_select_generated_layers
                                    if node.get("type") == "minecraft:condition" and node.get("property") == "minecraft:has_component" and node.get("component") == "minecraft:dyed_color":
                                        variants = dyed_conditional_generated_layers(pack, definition)
                                        conditional_kind = "dyed"
                                    elif node.get("type") == "minecraft:condition" and node.get("property") == "minecraft:broken":
                                        variants = broken_conditional_generated_layers(pack, definition)
                                        conditional_kind = "broken"
                                    elif node.get("type") == "minecraft:select" and node.get("property") == "minecraft:trim_material":
                                        variants = trim_select_generated_layers(pack, definition)
                                        conditional_kind = "trim"
                                    elif node.get("type") == "minecraft:select" and node.get("property") == "minecraft:block_state":
                                        layers = block_state_absent_cuboid_layers(pack, definition)
                                        status = "CUBOID_BLOCK_STATE_ABSENT_CONDITIONAL"
                                        conditional_kind = None
                                    elif node.get("type") == "minecraft:select" and node.get("property") == "minecraft:display_context":
                                        layers = bundle_empty_gui_layers(pack, definition)
                                        status = "GENERATED_BUNDLE_EMPTY_CONDITIONAL"
                                        conditional_kind = None
                                    elif node.get("type") == "minecraft:select" and node.get("property") == "minecraft:local_time":
                                        variants = local_time_chest_layers(pack, definition)
                                        conditional_kind = "local_time"
                                    else:
                                        raise
                                    if conditional_kind is None:
                                        pass
                                    else:
                                        entry["variants"] = []
                                        batches = []
                                        for predicate, variant_layers, *tints in variants:
                                            variant = {"layers": [], "tints": tints[0] if tints else []}
                                            if conditional_kind == "dyed" and predicate is not None:
                                                variant["has_component"] = predicate
                                            if conditional_kind == "broken" and predicate is not None:
                                                variant["broken"] = predicate
                                            if conditional_kind == "trim" and predicate is not None:
                                                variant["trim_material"] = predicate
                                            if conditional_kind == "local_time" and predicate is not None:
                                                # Only the native `when` case carries a
                                                # date list; the fallback must omit the key
                                                # rather than serialize an explicit null.
                                                variant["local_date_in"] = predicate
                                            entry["variants"].append(variant)
                                            batches.append((variant, variant_layers))
                                        status = {"dyed": "GENERATED_DYED_CONDITIONAL", "broken": "GENERATED_BROKEN_CONDITIONAL", "trim": "GENERATED_TRIM_SELECT", "local_time": "GENERATED_LOCAL_DATE_SELECT"}[conditional_kind]
                    if batches is None:
                        if status == "CUBOID_ANIMATED":
                            entry["animation"]["frames"] = [{"duration": duration, "layers": []} for duration in durations]
                            batches = [(frame, [layers[index]]) for index, frame in enumerate(entry["animation"]["frames"])]
                        else:
                            batches = [(entry, layers)]
                    for target, target_layers in batches:
                        for path, image in target_layers:
                            if path not in sprites:
                                width, height = image.size
                                if x + width + 1 > SIDE:
                                    x, y, row_height = 1, y + row_height + 1, 0
                                if y + height + 1 > SIDE:
                                    page += 1
                                    if page >= MAX_PAGES:
                                        raise ValueError("item atlas page budget exhausted")
                                    pixels.extend(bytes(page_bytes))
                                    x, y, row_height = 1, 1, 0
                                rect = {"x": x, "y": y, "width": width, "height": height, "layer": page}
                                raw = image.tobytes()
                                for row in range(height):
                                    offset = page * page_bytes + ((y + row) * SIDE + x) * 4
                                    pixels[offset:offset + width * 4] = raw[row * width * 4:(row + 1) * width * 4]
                                sprites[path] = rect
                                x += width + 1
                                row_height = max(row_height, height)
                            target["layers"].append({"source": path, **sprites[path]})
                    entry["status"] = status
            except (Unsupported, KeyError) as error:
                entry["reason"] = str(error)
                entry["layers"] = []
            entries.append(entry)
    raw = bytes(pixels)
    manifest = {"schema": SCHEMA, "display_context": "gui", "side": SIDE, "pages": page + 1, "format": "RGBA8",
                "source_jar_sha256": hashlib.sha256(jar.read_bytes()).hexdigest(),
                "item_keys_crc32c": crc32c("\n".join(keys).encode()),
                "pixel_bytes": len(raw), "pixels_crc32c": crc32c(raw),
                "pixels_sha256": hashlib.sha256(raw).hexdigest(), "missing": missing,
                "sources": dict(sorted(pack.sources.items())), "items": entries}
    return manifest, raw


def atomic(path: Path, data: bytes) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".E250_", delete=False) as file:
        temp = Path(file.name)
        file.write(data)
        file.flush()
        os.fsync(file.fileno())
    try:
        os.replace(temp, path)
    finally:
        if temp.exists():
            temp.unlink()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", type=Path, default=ROOT / "work/client-26.3.jar")
    parser.add_argument("--output", type=Path, default=ROOT / "work/mc-assets")
    args = parser.parse_args()
    manifest, raw = build(args.jar, registered_keys())
    args.output.mkdir(parents=True, exist_ok=True)
    atomic(args.output / "item_icons.rgba", raw)
    atomic(args.output / "item_icons.json", (json.dumps(manifest, ensure_ascii=False, separators=(",", ":")) + "\n").encode())
    counts = {status: sum(item["status"] == status for item in manifest["items"]) for status in ("GENERATED_STATIC", "CUBOID_STATIC", "CUBOID_POT_CONDITIONAL", "CUBOID_BLOCK_STATE_ABSENT_CONDITIONAL", "GENERATED_BUNDLE_EMPTY_CONDITIONAL", "CUBOID_ANIMATED", "GENERATED_TINTED", "GENERATED_DYED_CONDITIONAL", "GENERATED_BROKEN_CONDITIONAL", "GENERATED_TRIM_SELECT", "GENERATED_LOCAL_DATE_SELECT", "EMPTY", "UNSUPPORTED")}
    print(json.dumps({"items": len(manifest["items"]), "counts": counts, "sprites": len({layer["source"] for item in manifest["items"] for layer in item["layers"]}), "pages": manifest["pages"], "bytes": len(raw), "crc32c": manifest["pixels_crc32c"]}))


if __name__ == "__main__":
    main()

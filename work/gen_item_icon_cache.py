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
SCHEMA = 4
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

    def texture(self, value: str, textures: dict) -> tuple[str, Image.Image]:
        value, force_translucent = self.material(value, textures)
        if force_translucent:
            raise Unsupported("forced translucent sprite requires native blend/sort path")
        path = resource(value, "textures", ".png")
        if path + ".mcmeta" in self.archive.namelist():
            metadata = self.json(path + ".mcmeta")
            if "animation" in metadata:
                raise Unsupported("animated sprite requires tick-aware frame selection")
        with Image.open(io.BytesIO(self.read(path))) as image:
            if not 1 <= image.width <= 512 or not 1 <= image.height <= 512:
                raise Unsupported("sprite dimensions exceed bound")
            rgba = image.convert("RGBA")
        if rgba.width != rgba.height:
            raise Unsupported("non-square generated sprite requires explicit frame geometry")
        return path, rgba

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
                        node = definition.get("model", {})
                        if node.get("type") == "minecraft:model" and any(isinstance(source, dict) and source.get("type") in ("minecraft:potion", "minecraft:dye", "minecraft:firework") for source in node.get("tints", [])):
                            from item_icon_runtime_tints import generated_runtime_layers
                            layers, entry["tints"] = generated_runtime_layers(pack, definition)
                            status = "GENERATED_TINTED"
                        else:
                            from item_icon_runtime_tints import broken_conditional_generated_layers,dyed_conditional_generated_layers
                            if node.get("type") == "minecraft:condition" and node.get("property") == "minecraft:has_component" and node.get("component") == "minecraft:dyed_color":
                                variants = dyed_conditional_generated_layers(pack, definition)
                                conditional_kind = "dyed"
                            elif node.get("type") == "minecraft:condition" and node.get("property") == "minecraft:broken":
                                variants = broken_conditional_generated_layers(pack, definition)
                                conditional_kind = "broken"
                            else:
                                raise
                            entry["variants"] = []
                            batches = []
                            for predicate, variant_layers, *tints in variants:
                                variant = {"layers": [], "tints": tints[0] if tints else []}
                                if conditional_kind == "dyed" and predicate is not None:
                                    variant["has_component"] = predicate
                                if conditional_kind == "broken" and predicate is not None:
                                    variant["broken"] = predicate
                                entry["variants"].append(variant)
                                batches.append((variant, variant_layers))
                            status = "GENERATED_DYED_CONDITIONAL" if conditional_kind == "dyed" else "GENERATED_BROKEN_CONDITIONAL"
                    if batches is None:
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
    counts = {status: sum(item["status"] == status for item in manifest["items"]) for status in ("GENERATED_STATIC", "CUBOID_STATIC", "GENERATED_TINTED", "GENERATED_DYED_CONDITIONAL", "GENERATED_BROKEN_CONDITIONAL", "EMPTY", "UNSUPPORTED")}
    print(json.dumps({"items": len(manifest["items"]), "counts": counts, "sprites": len({layer["source"] for item in manifest["items"] for layer in item["layers"]}), "pages": manifest["pages"], "bytes": len(raw), "crc32c": manifest["pixels_crc32c"]}))


if __name__ == "__main__":
    main()

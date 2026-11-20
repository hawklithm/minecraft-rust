"""Static GUI groups with admitted translation and cardinal half-turn poses."""
import hashlib
import json

import numpy as np
from PIL import Image

from cuboid_icon_geometry import F, compose_gui_pose, gui_matrices, transform_position, vec3
from item_icon_errors import Unsupported
from item_icon_nodes import select_display_context


IDENTITY = np.eye(4, dtype=np.float32)


def is_identity_pose(value):
    return np.array_equal(value, IDENTITY)


def node_pose(value):
    if value is None:
        return IDENTITY.copy()
    if not isinstance(value, dict) or set(value) - {"translation", "scale", "left_rotation", "right_rotation"}:
        raise Unsupported("item node transform requires supported translation pose")
    signs = np.ones(3, dtype=np.float32)
    for field in ("left_rotation", "right_rotation"):
        rotation = np.asarray(value.get(field, [0, 0, 0, 1]), dtype=np.float32)
        if rotation.shape != (4,) or np.count_nonzero(rotation) != 1 or not np.any(np.abs(rotation) == 1):
            raise Unsupported("item node rotation requires composed rotation poses")
        axis = int(np.argmax(np.abs(rotation)))
        if axis != 3:
            half_turn = -np.ones(3, dtype=np.float32);half_turn[axis] = 1
            signs *= half_turn
    if not np.array_equal(vec3(value.get("scale", [1, 1, 1]), "node scale"), [1, 1, 1]):
        raise Unsupported("item node scale requires composed scale poses")
    translation = vec3(value.get("translation", [0, 0, 0]), "node translation")
    if np.any(np.abs(translation) > 32):
        raise Unsupported("item node translation exceeds cache bound")
    result = IDENTITY.copy();result[:3, :3] = np.diag(signs);result[:3, 3] = translation
    return result


def flatten_gui_models(root):
    result = []
    def visit(node, parent, depth):
        if depth >= 64 or not isinstance(node, dict):
            raise Unsupported("item model depth/object exceeds bound")
        own = node_pose(node.get("transformation"))
        local = IDENTITY.copy()
        local[:3, :3] = parent[:3, :3] * np.diag(own)[:3]
        local[:3, 3] = np.diag(parent)[:3] * own[:3, 3] + parent[:3, 3]
        if not np.isfinite(local).all() or np.any(np.abs(local[:3, 3]) > 32):
            raise Unsupported("composed item translation exceeds bound")
        kind = node.get("type")
        if kind == "minecraft:select" and node.get("property") == "minecraft:display_context":
            _, selected = select_display_context(node)
            visit(selected, local, depth + 1)
        elif kind == "minecraft:composite":
            children = node.get("models")
            if not isinstance(children, list) or not children or len(children) > 64:
                raise Unsupported("empty/oversized composite requires unsupported no-render path")
            for child in children:
                visit(child, local, depth + 1)
        elif kind == "minecraft:model":
            if node.get("tints"):
                raise Unsupported("tinted model requires stack/context tint source")
            if len(result) >= 64:
                raise Unsupported("composite model part count exceeds bound")
            result.append((node, local))
        else:
            raise Unsupported("item node " + str(kind))
    visit(root, IDENTITY, 0)
    return result


def translated_generated_layers(pack, node, model, local):
    matrix, normal, _ = gui_matrices(model)
    matrix, _ = compose_gui_pose(matrix, normal, local)
    if not np.array_equal(matrix[:3, :3], np.diag(np.array([1, -1, 1], dtype=np.float32))):
        raise Unsupported("generated model has nontranslation GUI transform")
    corner = transform_position(matrix, np.array([0, 1, 0], dtype=np.float32))
    offsets = (corner[:2] + F(.5)) * F(32)
    if not all(float(v).is_integer() for v in offsets):
        raise Unsupported("fractional generated GUI translation requires sprite mesh raster")
    dx, dy = (int(v) for v in offsets)
    layers = []
    for source, image in pack.generated_model_layers(model):
        scaled = image.resize((32, 32), Image.Resampling.NEAREST)
        canvas = Image.new("RGBA", (32, 32))
        # Native ordinary GUI items render through a slot-sized scissor;
        # preserve their scale and translation while clipping to the slot.
        canvas.paste(scaled, (dx, dy))
        digest = hashlib.sha256(json.dumps({"node": node, "source": source, "offset": [dx, dy]}, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        layers.append(("gui_pose:" + digest, canvas))
    return layers

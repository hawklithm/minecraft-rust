"""Cuboid GUI geometry in the 26.3 model coordinate and float conventions.

The independent NativeCuboidOracle checks this port against CuboidModel,
ResolvedModel, FaceBakery and ItemTransform/PoseStack. This module never calls
the native game and does not read oracle results while building resources.
"""
from __future__ import annotations

import math
import numpy as np

from item_icon_errors import Unsupported

F = np.float32
RADIANS = F(0.017453292)
DIRECTIONS = ("down", "up", "north", "south", "west", "east")
NORMALS = np.array(((0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)), dtype=np.float32)
# Native FaceInfo corner order, indexed by from/to bounds for each coordinate.
CORNERS = {
    "down": ((0, 0, 1), (0, 0, 0), (1, 0, 0), (1, 0, 1)),
    "up": ((0, 1, 0), (0, 1, 1), (1, 1, 1), (1, 1, 0)),
    "north": ((1, 1, 0), (1, 0, 0), (0, 0, 0), (0, 1, 0)),
    "south": ((0, 1, 1), (0, 0, 1), (1, 0, 1), (1, 1, 1)),
    "west": ((0, 1, 0), (0, 0, 0), (0, 0, 1), (0, 1, 1)),
    "east": ((1, 1, 1), (1, 0, 1), (1, 0, 0), (1, 1, 0)),
}


def fma(a, b, c):
    # The pinned native JOML Runtime.HAS_Math_fma is false (FmaProfile).
    # Its Math.fma therefore rounds multiplication and addition separately.
    return F(F(a * b) + c)


def cosine_from_sine(sine, angle):
    cosine = F(math.sqrt(float(F(F(1) - F(sine * sine)))))
    a = F(angle + F(1.5707964))
    b = F(a - F(F(int(F(a / F(6.2831855)))) * F(6.2831855)))
    if b < 0:
        b = F(F(6.2831855) + b)
    return -cosine if b >= F(3.1415927) else cosine


def quaternion_xyz(degrees):
    angles = np.asarray(degrees, dtype=np.float32) * RADIANS
    halves = angles * F(0.5)
    sx, sy, sz = (F(math.sin(float(a))) for a in halves)
    cx, cy, cz = (cosine_from_sine(s, a) for s, a in zip((sx, sy, sz), halves))
    cycz, sysz, sycz, cysz = F(cy * cz), F(sy * sz), F(sy * cz), F(cy * sz)
    return np.array((F(F(sx * cycz) + F(cx * sysz)), F(F(cx * sycz) - F(sx * cysz)),
                     F(F(cx * cysz) + F(sx * sycz)), F(F(cx * cycz) - F(sx * sysz))), dtype=np.float32)


def quaternion_matrix(q):
    x, y, z, w = q
    w2, x2, y2, z2 = F(w * w), F(x * x), F(y * y), F(z * z)
    zw, xy, xz, yw, yz, xw = (F(F(a * b) + F(a * b)) for a, b in ((z, w), (x, y), (x, z), (y, w), (y, z), (x, w)))
    return np.array(((F(F(F(w2 + x2) - z2) - y2), F(-zw + xy), F(yw + xz)),
                     (F(xy + zw), F(F(F(y2 - z2) + w2) - x2), F(yz - xw)),
                     (F(xz - yw), F(yz + xw), F(F(F(z2 - y2) - x2) + w2))), dtype=np.float32)


def vec3(value, label):
    result = np.asarray(value, dtype=np.float32)
    if result.shape != (3,) or not np.isfinite(result).all():
        raise Unsupported("invalid finite model " + label)
    return result


def gui_matrices(model):
    transform = model.get("display", {}).get("gui", {})
    rotation = quaternion_matrix(quaternion_xyz(vec3(transform.get("rotation", (0, 0, 0)), "rotation")))
    rotation[1, :] = -rotation[1, :]  # GuiItemAtlas scales (size, -size, size).
    translation = np.clip(vec3(transform.get("translation", (0, 0, 0)), "translation") / F(16), F(-5), F(5))
    translation[1] = -translation[1]
    scale = np.clip(vec3(transform.get("scale", (1, 1, 1)), "scale"), F(-4), F(4))
    matrix = np.eye(4, dtype=np.float32)
    matrix[:3, :3] = rotation * scale
    for i in range(3):
        matrix[i, 3] = fma(matrix[i, 0], F(-0.5), fma(matrix[i, 1], F(-0.5), fma(matrix[i, 2], F(-0.5), translation[i])))
    if np.all(np.abs(scale) == abs(scale[0])):
        normal = rotation * np.sign(scale)
        trusted = True
    else:
        if np.any(scale == 0):
            raise Unsupported("singular GUI normal transform")
        normal = rotation * (F(1) / scale)
        trusted = False
    return matrix, normal, trusted


def transform_position(matrix, v):
    return np.array([fma(matrix[i, 0], v[0], fma(matrix[i, 1], v[1], fma(matrix[i, 2], v[2], matrix[i, 3]))) for i in range(3)], dtype=np.float32)


def transform_normal(matrix, v, trusted):
    result = np.array([fma(matrix[i, 0], v[0], fma(matrix[i, 1], v[1], F(matrix[i, 2] * v[2]))) for i in range(3)], dtype=np.float32)
    if not trusted:
        length = F(math.sqrt(float(F(F(result[0] * result[0]) + F(F(result[1] * result[1]) + F(result[2] * result[2]))))))
        if length == 0:
            raise Unsupported("singular GUI normal")
        result *= F(1) / length
    return result


def default_uv(a, b, direction):
    if direction == "down": return (a[0], F(16) - b[2], b[0], F(16) - a[2])
    if direction == "up": return (a[0], a[2], b[0], b[2])
    if direction == "north": return (F(16) - b[0], F(16) - b[1], F(16) - a[0], F(16) - a[1])
    if direction == "south": return (a[0], F(16) - b[1], b[0], F(16) - a[1])
    if direction == "west": return (a[2], F(16) - b[1], b[2], F(16) - a[1])
    return (F(16) - b[2], F(16) - b[1], F(16) - a[2], F(16) - a[1])


def rotate_element(positions, value):
    if value is None:
        return positions
    if value.get("axis") not in ("x", "y", "z"):
        raise Unsupported("cuboid rotation requires supported axis")
    axis = "xyz".index(value["axis"])
    angle = F(value.get("angle", 0))
    if angle not in (F(-45), F(-22.5), F(0), F(22.5), F(45)):
        raise Unsupported("unsupported cuboid rotation angle")
    origin = vec3(value.get("origin", (8, 8, 8)), "rotation origin") / F(16)
    radians = F(angle * RADIANS)
    sine = F(math.sin(float(radians)))
    cosine = cosine_from_sine(sine, radians)
    if axis == 0:
        rotation = np.array(((1, 0, 0), (0, cosine, -sine), (0, sine, cosine)), dtype=np.float32)
    elif axis == 1:
        rotation = np.array(((cosine, 0, sine), (0, 1, 0), (-sine, 0, cosine)), dtype=np.float32)
    else:
        rotation = np.array(((cosine, -sine, 0), (sine, cosine, 0), (0, 0, 1)), dtype=np.float32)
    if value.get("rescale", False):
        # CuboidRotation scales each transformed unit axis by the reciprocal
        # of its greatest absolute component, rather than assuming cos(angle).
        rotation *= F(1) / np.max(np.abs(rotation), axis=0)
    out = []
    for p in positions:
        local = p - origin
        transformed = transform_normal(rotation, local, True)
        out.append(transformed + origin)
    return np.asarray(out, dtype=np.float32)


def facing(positions):
    a, b = positions[1] - positions[0], positions[2] - positions[0]
    cross = np.cross(a, b)
    if not np.isfinite(cross).all() or not np.any(cross):
        return "up"
    # Native GeometryUtils normalizes before selecting a cardinal direction.
    # The f32 rounding can turn a near tie into an exact first-direction tie.
    squared = fma(cross[0], cross[0], fma(cross[1], cross[1], F(cross[2] * cross[2])))
    cross *= F(F(1) / F(math.sqrt(float(squared))))
    return DIRECTIONS[int(np.argmax(NORMALS @ cross))]


def compose_gui_pose(matrix, normal, local):
    if local is None or np.array_equal(local, np.eye(4, dtype=np.float32)):
        return matrix, normal
    local = np.asarray(local, dtype=np.float32)
    if local.shape != (4, 4) or not np.isfinite(local).all():
        raise Unsupported("invalid local GUI pose")
    signs = np.diag(local)[:3]
    expected = np.eye(4, dtype=np.float32)
    expected[:3, :3] = np.diag(signs)
    expected[:3, 3] = local[:3, 3]
    if not np.array_equal(local, expected) or not np.all(np.abs(signs) == 1):
        raise Unsupported("local GUI pose requires admitted cardinal rotation")
    translation = local[:3, 3]
    result = matrix.copy()
    result[:3, :3] *= signs
    for i in range(3):
        result[i, 3] = fma(matrix[i, 0], translation[0], fma(matrix[i, 1], translation[1], fma(matrix[i, 2], translation[2], matrix[i, 3])))
    return result, normal * signs


def bake_geometry(model, local_transform=None):
    elements = model.get("elements")
    if not isinstance(elements, list) or len(elements) > 4096:
        raise Unsupported("missing or oversized cuboid element list")
    matrix, normal_matrix, trusted = gui_matrices(model)
    matrix, normal_matrix = compose_gui_pose(matrix, normal_matrix, local_transform)
    result = []
    for index, element in enumerate(elements):
        a, b = vec3(element["from"], "from"), vec3(element["to"], "to")
        for direction in DIRECTIONS:
            face = element.get("faces", {}).get(direction)
            if face is None:
                continue
            coordinates = np.array([[b[i] if corner[i] else a[i] for i in range(3)] for corner in CORNERS[direction]], dtype=np.float32) / F(16)
            coordinates = rotate_element(coordinates, element.get("rotation"))
            actual_direction = facing(coordinates)
            uv = np.asarray(face.get("uv", default_uv(a, b, direction)), dtype=np.float32) / F(16)
            if uv.shape != (4,) or not np.isfinite(uv).all():
                raise Unsupported("invalid cuboid UV rectangle")
            turns = face.get("rotation", 0)
            if turns not in (0, 90, 180, 270):
                raise Unsupported("invalid cuboid UV rotation")
            corners = ((uv[0], uv[1]), (uv[0], uv[3]), (uv[2], uv[3]), (uv[2], uv[1]))
            vertices = [{"position": p, "gui_position": transform_position(matrix, p), "uv": np.asarray(corners[(i + turns // 90) % 4], dtype=np.float32)} for i, p in enumerate(coordinates)]
            if element.get("rotation") is None and np.any(np.cross(coordinates[1] - coordinates[0], coordinates[2] - coordinates[0])):
                lo, hi = coordinates.min(axis=0), coordinates.max(axis=0)
                for i, corner in enumerate(CORNERS[actual_direction]):
                    target = np.array([hi[j] if corner[j] else lo[j] for j in range(3)], dtype=np.float32)
                    found = next((j for j in range(i, 4) if np.array_equal(vertices[j]["position"], target)), None)
                    if found is None:
                        raise Unsupported("cannot reconstruct cuboid winding")
                    vertices[i], vertices[found] = vertices[found], vertices[i]
            result.append({"element": index, "face": direction, "direction": actual_direction,
                           "texture_reference": face["texture"], "tint_index": face.get("tintindex", -1), "vertices": vertices,
                           "gui_normal": transform_normal(normal_matrix, NORMALS[DIRECTIONS.index(actual_direction)], trusted)})
    return matrix, result

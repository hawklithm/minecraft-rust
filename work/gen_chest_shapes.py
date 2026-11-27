#!/usr/bin/env python3
"""Append official closed single-chest quads to an isolated BSH2 asset profile.

This is intentionally a post-bake asset repair. It consumes a frozen 13-file
MCX profile plus the independent official 26.3 native chest oracle, writes a
new profile, and never edits the shared work/mc-assets directory.
"""
import argparse
import hashlib
import io
import json
import math
from pathlib import Path
import shutil
import struct
import zipfile

from PIL import Image

PINNED_CLIENT_SHA256 = "4508d006323f24fa02876310c192d739af56516eb259000ac50f0909a68c9a2d"
TARGET_BLOCKS = {"minecraft:chest": "normal", "minecraft:trapped_chest": "trapped"}
FACING_ORDER = ("north", "south", "west", "east")
FACE_CODE = {
    (-1, 0, 0): 1, (1, 0, 0): 2, (0, -1, 0): 3,
    (0, 1, 0): 4, (0, 0, -1): 5, (0, 0, 1): 6,
}
TILE_PX = 16
ATLAS_GRID = 64
ATLAS_SIDE = TILE_PX * ATLAS_GRID
BSH_QUAD_BYTES = 48
BSH_HEADER_BYTES = 20
FIXED = 256
EPS = 1e-6


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def hash_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def profile_rows(directory: Path, names: list[str]) -> list[dict]:
    return [
        {"path": f"work/mc-assets/{name}", "bytes": (directory / name).stat().st_size,
         "sha256": hash_file(directory / name)}
        for name in sorted(names)
    ]


def profile_sha256(rows: list[dict]) -> str:
    canonical = "".join(
        row["sha256"] + "  " + row["path"] + "\n"
        for row in sorted(rows, key=lambda row: row["path"])
    ).encode("utf-8")
    return sha256(canonical)


def parse_bsh2(data: bytes) -> dict:
    if len(data) < BSH_HEADER_BYTES or data[:4] != b"BSH2":
        raise ValueError("base block_shapes.bin is not BSH2")
    state_count, grid, shape_count, quad_count = struct.unpack_from("<IIII", data, 4)
    state_bytes = state_count * 4
    starts_bytes = (shape_count + 1) * 4
    quad_bytes = quad_count * BSH_QUAD_BYTES
    quad_offset = BSH_HEADER_BYTES + state_bytes + starts_bytes
    if len(data) != quad_offset + quad_bytes:
        raise ValueError("BSH2 dimensions do not match the byte length")
    state_shape = list(struct.unpack_from(f"<{state_count}I", data, BSH_HEADER_BYTES))
    starts_offset = BSH_HEADER_BYTES + state_bytes
    quad_starts = list(struct.unpack_from(f"<{shape_count + 1}I", data, starts_offset))
    if not quad_starts or quad_starts[0] != 0 or quad_starts[-1] != quad_count:
        raise ValueError("BSH2 quad offsets do not cover the quad table")
    if any(a > b for a, b in zip(quad_starts, quad_starts[1:])):
        raise ValueError("BSH2 quad offsets are not monotonic")
    return {
        "state_count": state_count, "grid": grid, "shape_count": shape_count,
        "quad_count": quad_count, "state_shape": state_shape,
        "quad_starts": quad_starts, "quad_offset": quad_offset,
        "quad_records": data[quad_offset:],
    }


def old_tile_references(profile: Path, bsh: dict) -> set[int]:
    refs = {struct.unpack_from("<H", bsh["quad_records"], i * BSH_QUAD_BYTES + 44)[0]
            for i in range(bsh["quad_count"])}

    face = (profile / "face_sprites.bin").read_bytes()
    if len(face) < 12 or face[:4] != b"FSB1":
        raise ValueError("base face_sprites.bin is not FSB1")
    face_states, face_grid = struct.unpack_from("<II", face, 4)
    if face_states != bsh["state_count"] or face_grid != bsh["grid"]:
        raise ValueError("face-sprite profile disagrees with BSH2")
    face_count = face_states * 6
    if len(face) != 12 + face_count * 2 + face_states * 6:
        raise ValueError("face-sprite byte length is invalid")
    refs.update(struct.unpack_from(f"<{face_count}H", face, 12))

    by_state = (profile / "sprites_by_state.bin").read_bytes()
    if len(by_state) % 2:
        raise ValueError("sprites_by_state.bin has an odd byte count")
    refs.update(struct.unpack_from(f"<{len(by_state) // 2}H", by_state))

    # sprites.json indexes the same atlas; including its nonempty buckets is a
    # conservative check in addition to the three explicit binary tables.
    sprites = json.loads((profile / "sprites.json").read_text(encoding="utf-8"))["sprites"]
    refs.update(index for index, bucket in enumerate(sprites) if bucket)
    refs.add(0)  # missing texture is reserved even when no old table references it.
    return refs


def validate_native_oracle(oracle: dict) -> tuple[dict[int, dict], dict[str, list[list[float]]]]:
    if oracle.get("minecraft_version") != "26.3" or oracle.get("protocol") != 777:
        raise ValueError("native chest oracle is not official 26.3 / protocol 777")
    if oracle.get("client_jar_sha256") != PINNED_CLIENT_SHA256:
        raise ValueError("native state/geometry oracle uses a different client jar")
    states = oracle.get("states")
    if not isinstance(states, list) or len(states) != 16:
        raise ValueError("native oracle must contain exactly sixteen single-chest states")
    state_by_id: dict[int, dict] = {}
    seen = set()
    for row in states:
        block = row.get("block_key")
        facing = row.get("facing")
        waterlogged = row.get("waterlogged")
        if block not in TARGET_BLOCKS or row.get("type") != "single" or facing not in FACING_ORDER:
            raise ValueError(f"unexpected native chest state row: {row}")
        if not isinstance(waterlogged, bool):
            raise ValueError(f"native waterlogged value is not boolean: {row}")
        state_id = row.get("state_id")
        if not isinstance(state_id, int) or state_id < 0 or state_id in state_by_id:
            raise ValueError(f"invalid or duplicate native block-state id: {row}")
        key = (block, facing, waterlogged)
        if key in seen:
            raise ValueError(f"duplicate native state properties: {row}")
        seen.add(key)
        state_by_id[state_id] = row
    expected = {
        (block, facing, waterlogged)
        for block in TARGET_BLOCKS for facing in FACING_ORDER for waterlogged in (True, False)
    }
    if seen != expected:
        raise ValueError(f"native chest state coverage differs: missing={expected - seen}, extra={seen - expected}")
    if oracle.get("states_for_consumers") != [
        {"name": f"{r['block_key']}[facing={r['facing']},type=single,waterlogged={str(r['waterlogged']).lower()}]",
         "state": r["state_id"]}
        for r in states
    ]:
        raise ValueError("native consumer state projection disagrees with authoritative states")

    transforms = oracle.get("facing_transforms")
    if not isinstance(transforms, list) or len(transforms) != 4:
        raise ValueError("native oracle must provide four facing transforms")
    matrices = {}
    expected_lock = {
        "north": (0.5, 0.5625, 0.0), "south": (0.5, 0.5625, 1.0),
        "west": (0.0, 0.5625, 0.5), "east": (1.0, 0.5625, 0.5),
    }
    for row in transforms:
        facing = row.get("facing")
        matrix = row.get("matrix", {}).get("row_major")
        if facing not in FACING_ORDER or not isinstance(matrix, list) or len(matrix) != 4:
            raise ValueError(f"invalid native facing transform: {row}")
        if any(not isinstance(line, list) or len(line) != 4 for line in matrix):
            raise ValueError(f"invalid native facing matrix: {row}")
        lock = row.get("transformed_lock_front_xyz")
        if not isinstance(lock, list) or len(lock) != 3 or any(abs(lock[i] - expected_lock[facing][i]) > 1e-5 for i in range(3)):
            raise ValueError(f"native lock-front sample mismatch for {facing}: {lock}")
        if facing in matrices:
            raise ValueError(f"duplicate native facing transform: {facing}")
        matrices[facing] = matrix
    if set(matrices) != set(FACING_ORDER):
        raise ValueError("native facing transform set is incomplete")

    layer = oracle.get("closed_model_layer")
    if not isinstance(layer, dict) or layer.get("texture_width") != 64 or layer.get("texture_height") != 64:
        raise ValueError("native single chest model must use a 64x64 texture layer")
    parts = layer.get("parts")
    if not isinstance(parts, list) or {part.get("name") for part in parts} != {"root", "root/bottom", "root/lid", "root/lock"}:
        raise ValueError("native single chest model parts differ from closed bottom/lid/lock layer")
    if oracle.get("geometry_semantics") != "native ModelPart polygons in source vertex order; vertex record [x,y,z,u,v], xyz and part offsets are pixel units; UVs normalized to 64x64 sheet; normals are native polygon normals; closed pose has zero lid rotation":
        raise ValueError("native model coordinate/UV semantics are not the expected contract")
    return state_by_id, matrices


def transform_point(matrix: list[list[float]], point: tuple[float, float, float]) -> tuple[float, float, float]:
    v = (point[0], point[1], point[2], 1.0)
    return tuple(sum(matrix[row][col] * v[col] for col in range(4)) for row in range(3))


def transform_normal(matrix: list[list[float]], normal: tuple[float, float, float]) -> tuple[float, float, float]:
    result = tuple(sum(matrix[row][col] * normal[col] for col in range(3)) for row in range(3))
    length = math.sqrt(sum(v * v for v in result))
    if length < EPS:
        raise ValueError("native transformed face normal has zero length")
    return tuple(v / length for v in result)


def axis_code(normal: tuple[float, float, float]) -> int:
    rounded = tuple(int(round(v)) for v in normal)
    if any(abs(normal[i] - rounded[i]) > 1e-5 for i in range(3)):
        raise ValueError(f"chest model face normal is not cardinal: {normal}")
    try:
        return FACE_CODE[rounded]
    except KeyError as error:
        raise ValueError(f"invalid chest face normal: {normal}") from error


def param_cuts(start: float, deltas: list[float]) -> list[float]:
    cuts = {0.0, 1.0}
    for delta in deltas:
        if abs(delta) < EPS:
            continue
        end = start + delta
        low, high = sorted((start, end))
        first = math.floor(low / TILE_PX) + 1
        last = math.ceil(high / TILE_PX) - 1
        for index in range(first, last + 1):
            boundary = index * TILE_PX
            t = (boundary - start) / delta
            if EPS < t < 1.0 - EPS:
                cuts.add(t)
    return sorted(cuts)


def split_native_polygon(vertices: list[list[float]]) -> list[dict]:
    if len(vertices) != 4 or any(len(vertex) != 5 for vertex in vertices):
        raise ValueError("expected four native ModelPart vertices [x,y,z,u,v]")
    p = [tuple(float(c) for c in vertex[:3]) for vertex in vertices]
    uv = [tuple(float(c) * 64.0 for c in vertex[3:5]) for vertex in vertices]
    if any(u < -EPS or v < -EPS or u > 64.0 + EPS or v > 64.0 + EPS for u, v in uv):
        raise ValueError(f"native chest UV is outside the 64x64 sheet: {uv}")
    uv2_expected = (uv[1][0] + uv[3][0] - uv[0][0], uv[1][1] + uv[3][1] - uv[0][1])
    if any(abs(uv[2][i] - uv2_expected[i]) > EPS for i in range(2)):
        raise ValueError(f"native chest face UV is not affine: {uv}")
    p2_expected = tuple(p[1][i] + p[3][i] - p[0][i] for i in range(3))
    if any(abs(p[2][i] - p2_expected[i]) > EPS for i in range(3)):
        raise ValueError(f"native chest face is not a planar rectangle: {p}")

    du = (uv[1][0] - uv[0][0], uv[3][0] - uv[0][0])
    dv = (uv[1][1] - uv[0][1], uv[3][1] - uv[0][1])
    # Native cube faces have a rectangular UV mapping (possibly rotated or
    # mirrored), so each texture axis varies on only one polygon parameter.
    if (abs(du[0]) > EPS and abs(du[1]) > EPS) or (abs(dv[0]) > EPS and abs(dv[1]) > EPS):
        raise ValueError(f"native chest face UV is sheared; cannot split as exact quads: {uv}")
    det = du[0] * dv[1] - du[1] * dv[0]
    if abs(det) < EPS:
        raise ValueError(f"native chest face UV rectangle is degenerate: {uv}")

    s_cuts = param_cuts(uv[0][0], [du[0], dv[0]])
    t_cuts = param_cuts(uv[0][1], [du[1], dv[1]])
    output = []
    for s0, s1 in zip(s_cuts, s_cuts[1:]):
        for t0, t1 in zip(t_cuts, t_cuts[1:]):
            params = ((s0, t0), (s1, t0), (s1, t1), (s0, t1))
            points = []
            texels = []
            for s, t in params:
                points.append(tuple(p[0][i] + s * (p[1][i] - p[0][i]) + t * (p[3][i] - p[0][i]) for i in range(3)))
                texels.append((uv[0][0] + s * du[0] + t * du[1], uv[0][1] + s * dv[0] + t * dv[1]))
            center_u = sum(value[0] for value in texels) / 4.0
            center_v = sum(value[1] for value in texels) / 4.0
            tile_x = min(3, max(0, int(math.floor(center_u / TILE_PX))))
            tile_y = min(3, max(0, int(math.floor(center_v / TILE_PX))))
            local_uv = []
            for u, v in texels:
                lu = min(float(TILE_PX), max(0.0, u - tile_x * TILE_PX))
                lv = min(float(TILE_PX), max(0.0, v - tile_y * TILE_PX))
                local_uv.append((lu, lv))
            if any(not (-EPS <= u <= TILE_PX + EPS and -EPS <= v <= TILE_PX + EPS) for u, v in local_uv):
                raise ValueError("UV-cell split emitted coordinates outside its 16x16 tile")
            output.append({"points": points, "uv_pixels_in_tile": local_uv,
                           "tile_cell": (tile_x, tile_y), "param_area": (s1 - s0) * (t1 - t0)})
    if abs(sum(row["param_area"] for row in output) - 1.0) > 1e-6:
        raise ValueError("UV-cell split did not cover the complete native face")
    return output


def fixed_i16(value: float) -> bytes:
    encoded = int(round(value * FIXED))
    if encoded < -32768 or encoded > 32767:
        raise ValueError(f"fixed point value exceeds BSH2 i16: {value}")
    return struct.pack("<h", encoded)


def pack_quad(corners: list[tuple[float, float, float]], uv: list[tuple[float, float]],
              direction: int, tile: int) -> bytes:
    out = bytearray()
    for corner in corners:
        for value in corner:
            out += fixed_i16(value)
    for u, v in uv:
        if not (-EPS <= u <= TILE_PX + EPS and -EPS <= v <= TILE_PX + EPS):
            raise ValueError(f"tile-local model UV outside 0..16: {(u, v)}")
        out += fixed_i16(min(TILE_PX, max(0.0, u)))
        out += fixed_i16(min(TILE_PX, max(0.0, v)))
    out += struct.pack("<BBBBHH", direction, 0xFF, 0, 0, tile, 0)
    if len(out) != BSH_QUAD_BYTES:
        raise AssertionError("internal BSH2 quad size mismatch")
    return bytes(out)


def build_native_shapes(oracle: dict, matrices: dict[str, list[list[float]]],
                        tile_ids: dict[tuple[str, int, int], int]) -> tuple[dict[tuple[str, str], list[bytes]], dict]:
    parts = oracle["closed_model_layer"]["parts"]
    shape_quads: dict[tuple[str, str], list[bytes]] = {}
    detail = {}
    for block_key, material in TARGET_BLOCKS.items():
        for facing in FACING_ORDER:
            matrix = matrices[facing]
            quads = []
            face_count = 0
            part_ranges = []
            for part in parts:
                if part["name"] == "root":
                    if part["cubes"]:
                        raise ValueError("unexpected geometry in native root part")
                    continue
                if part["name"] not in {"root/bottom", "root/lid", "root/lock"}:
                    raise ValueError(f"unsupported native chest model part: {part['name']}")
                position = tuple(float(v) for v in part["position"])
                if any(abs(float(v)) > EPS for v in part["rotation"]):
                    raise ValueError(f"closed single chest part has an unexpected rotation: {part['name']}")
                part_start = len(quads)
                part_faces = 0
                for cube in part["cubes"]:
                    for polygon in cube["polygons"]:
                        face_count += 1
                        part_faces += 1
                        normal = tuple(float(v) for v in polygon["normal"])
                        world_normal = transform_normal(matrix, normal)
                        direction = axis_code(world_normal)
                        for patch in split_native_polygon(polygon["vertices"]):
                            cell_x, cell_y = patch["tile_cell"]
                            tile = tile_ids[(material, cell_x, cell_y)]
                            corners = []
                            for x, y, z in patch["points"]:
                                local = ((x + position[0]) / 16.0,
                                         (y + position[1]) / 16.0,
                                         (z + position[2]) / 16.0)
                                world = transform_point(matrix, local)
                                corners.append(tuple(value * 16.0 for value in world))
                            uv = patch["uv_pixels_in_tile"]
                            # Keep official ModelPart polygon order. The mesher
                            # validates/reverses index winding against direction.
                            a = tuple(corners[1][i] - corners[0][i] for i in range(3))
                            b = tuple(corners[2][i] - corners[0][i] for i in range(3))
                            cross = (a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0])
                            direction_normal = next(n for n, code in FACE_CODE.items() if code == direction)
                            if sum(cross[i] * direction_normal[i] for i in range(3)) <= EPS:
                                raise ValueError(f"native face winding disagrees with normal: {part['name']} {facing}")
                            quads.append(pack_quad(corners, uv, direction, tile))
                part_ranges.append({"part": part["name"].removeprefix("root/"),
                                    "native_faces": part_faces,
                                    "quad_range_in_shape": [part_start, len(quads)]})
            if face_count != 18:
                raise ValueError(f"expected 18 native closed single-chest faces, got {face_count}")
            shape_quads[(block_key, facing)] = quads
            detail[f"{block_key}|{facing}"] = {"native_faces": face_count, "split_quads": len(quads),
                                                "part_quad_ranges": part_ranges}
    return shape_quads, detail


def encode_bsh2(base: bytes, bsh: dict, native_states: dict[int, dict],
                shape_quads: dict[tuple[str, str], list[bytes]]) -> tuple[bytes, dict]:
    if bsh["grid"] != ATLAS_GRID:
        raise ValueError(f"BSH2 atlas grid {bsh['grid']} differs from the 64x64 runtime atlas")
    state_shape = list(bsh["state_shape"])
    target_ids = set(native_states)
    if any(state_id >= bsh["state_count"] for state_id in target_ids):
        raise ValueError("native target state id is outside the frozen BSH2 state table")
    if any(state_shape[state_id] != 0xFFFFFFFF for state_id in target_ids):
        raise ValueError("base chest state already has a nonempty BSH2 mapping; refusing replacement")
    shapes = []
    id_for: dict[tuple[str, str], int] = {}
    for block in TARGET_BLOCKS:
        for facing in FACING_ORDER:
            shape_id = bsh["shape_count"] + len(shapes)
            id_for[(block, facing)] = shape_id
            shapes.append(shape_quads[(block, facing)])
    for state_id, row in native_states.items():
        state_shape[state_id] = id_for[(row["block_key"], row["facing"])]

    new_records = b"".join(record for shape in shapes for record in shape)
    new_quad_count = bsh["quad_count"] + len(new_records) // BSH_QUAD_BYTES
    new_starts = list(bsh["quad_starts"])
    cursor = bsh["quad_count"]
    for shape in shapes:
        cursor += len(shape)
        new_starts.append(cursor)
    if cursor != new_quad_count:
        raise AssertionError("new quad offset count mismatch")
    output = bytearray()
    output += b"BSH2"
    output += struct.pack("<IIII", bsh["state_count"], bsh["grid"],
                          bsh["shape_count"] + len(shapes), new_quad_count)
    output += struct.pack(f"<{len(state_shape)}I", *state_shape)
    output += struct.pack(f"<{len(new_starts)}I", *new_starts)
    output += bsh["quad_records"]
    output += new_records
    decoded = parse_bsh2(bytes(output))
    if decoded["state_count"] != bsh["state_count"] or decoded["grid"] != bsh["grid"]:
        raise AssertionError("rebuilt BSH2 header mismatch")
    if decoded["state_shape"] != state_shape or decoded["quad_records"][:len(bsh["quad_records"])] != bsh["quad_records"]:
        raise AssertionError("rebuilt BSH2 did not preserve all old mappings/quads")
    if decoded["quad_starts"][:len(bsh["quad_starts"])] != bsh["quad_starts"]:
        raise AssertionError("rebuilt BSH2 did not preserve old shape offsets")
    if any(decoded["state_shape"][sid] != bsh["state_shape"][sid]
           for sid in range(bsh["state_count"]) if sid not in target_ids):
        raise AssertionError("a non-target state mapping changed")
    for state_id, row in native_states.items():
        if decoded["state_shape"][state_id] != id_for[(row["block_key"], row["facing"])]:
            raise AssertionError(f"wrong native state→shape mapping at {state_id}")
    return bytes(output), {"shape_ids": {f"{block}|{facing}": sid for (block, facing), sid in id_for.items()},
                         "target_states": sorted(target_ids), "new_shape_count": len(shapes),
                         "new_quad_count": len(new_records) // BSH_QUAD_BYTES}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", type=Path, required=True)
    parser.add_argument("--base-manifest", type=Path, required=True)
    parser.add_argument("--oracle", type=Path, required=True)
    parser.add_argument("--jar", type=Path, default=Path("work/client-26.3.jar"))
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()

    base = args.base.resolve()
    out = args.out.resolve()
    report = args.report.resolve()
    if out.exists():
        raise FileExistsError(f"candidate output already exists; refusing overwrite: {out}")
    if report.exists():
        raise FileExistsError(f"candidate report already exists; refusing overwrite: {report}")
    frozen = json.loads(args.base_manifest.read_text(encoding="utf-8"))
    names = [Path(row["path"]).name for row in frozen["files"]]
    if len(names) != 13 or len(set(names)) != 13:
        raise ValueError("frozen base manifest must list exactly thirteen unique runtime files")
    if set(p.name for p in base.iterdir() if p.is_file()) != set(names):
        raise ValueError("frozen base directory does not exactly match its thirteen-file manifest")
    base_rows = profile_rows(base, names)
    if profile_sha256(base_rows) != frozen["profile_sha256"]:
        raise ValueError("frozen base profile hash differs from the accepted manifest")
    by_name = {Path(row["path"]).name: row for row in base_rows}
    for row in frozen["files"]:
        actual = by_name[Path(row["path"]).name]
        if actual["sha256"] != row["sha256"] or actual["bytes"] != row["bytes"]:
            raise ValueError(f"frozen base input changed: {row['path']}")
    jar_sha = hash_file(args.jar)
    if jar_sha != PINNED_CLIENT_SHA256:
        raise ValueError("client jar is not the pinned official 26.3 input")

    oracle_bytes = args.oracle.read_bytes()
    oracle = json.loads(oracle_bytes)
    native_states, matrices = validate_native_oracle(oracle)
    if set(native_states) != {5543, 5544, 5549, 5550, 5555, 5556, 5561, 5562,
                              12974, 12975, 12980, 12981, 12986, 12987, 12992, 12993}:
        raise ValueError("native oracle chest state IDs differ from the checked 26.3 registry export")

    bsh_bytes = (base / "block_shapes.bin").read_bytes()
    bsh = parse_bsh2(bsh_bytes)
    refs = old_tile_references(base, bsh)
    free_tiles = [tile for tile in range(1, ATLAS_GRID * ATLAS_GRID) if tile not in refs]
    if len(free_tiles) < 32:
        raise ValueError(f"only {len(free_tiles)} unreferenced atlas tiles; need 32")
    allocation = {}
    cursor = 0
    for block, texture in TARGET_BLOCKS.items():
        for cell_y in range(4):
            for cell_x in range(4):
                allocation[(texture, cell_x, cell_y)] = free_tiles[cursor]
                cursor += 1

    with zipfile.ZipFile(args.jar) as jar:
        texture_images = {}
        texture_hashes = {}
        for texture in sorted(set(TARGET_BLOCKS.values())):
            path = f"assets/minecraft/textures/entity/chest/{texture}.png"
            raw = jar.read(path)
            image = Image.open(io.BytesIO(raw)).convert("RGBA")
            if image.size != (64, 64):
                raise ValueError(f"native chest sheet is not 64x64: {path} {image.size}")
            texture_images[texture] = image
            texture_hashes[texture] = {"path": path, "sha256": sha256(raw)}

    shape_quads, split_details = build_native_shapes(oracle, matrices, allocation)
    candidate_bsh, shape_mapping = encode_bsh2(bsh_bytes, bsh, native_states, shape_quads)
    shape_cursor = bsh["quad_count"]
    shape_mapping["shape_part_quad_ranges"] = {}
    for block in TARGET_BLOCKS:
        for facing in FACING_ORDER:
            key = f"{block}|{facing}"
            detail = split_details[key]
            shape_mapping["shape_part_quad_ranges"][key] = [
                {"part": part["part"], "native_faces": part["native_faces"],
                 "quad_range": [shape_cursor + part["quad_range_in_shape"][0],
                                shape_cursor + part["quad_range_in_shape"][1]]}
                for part in detail["part_quad_ranges"]
            ]
            shape_cursor += detail["split_quads"]
    base_atlas = Image.open(base / "atlas_blocks.png").convert("RGBA")
    if base_atlas.size != (ATLAS_SIDE, ATLAS_SIDE):
        raise ValueError(f"base atlas is not {ATLAS_SIDE}x{ATLAS_SIDE}")
    candidate_atlas = base_atlas.copy()
    tile_pixel_hashes = {}
    for (texture, cell_x, cell_y), tile in allocation.items():
        cell = texture_images[texture].crop((cell_x * 16, cell_y * 16, (cell_x + 1) * 16, (cell_y + 1) * 16))
        if cell.size != (16, 16):
            raise AssertionError("native chest texture cell crop has wrong size")
        candidate_atlas.paste(cell, ((tile % ATLAS_GRID) * 16, (tile // ATLAS_GRID) * 16))
        tile_pixel_hashes[str(tile)] = sha256(cell.tobytes())
    allocated = set(allocation.values())
    for tile in range(ATLAS_GRID * ATLAS_GRID):
        if tile in allocated:
            continue
        box = ((tile % ATLAS_GRID) * 16, (tile // ATLAS_GRID) * 16,
               (tile % ATLAS_GRID + 1) * 16, (tile // ATLAS_GRID + 1) * 16)
        if candidate_atlas.crop(box).tobytes() != base_atlas.crop(box).tobytes():
            raise AssertionError(f"unallocated atlas tile pixels changed: {tile}")
    candidate_bsh_obj = parse_bsh2(candidate_bsh)
    written_tiles = {struct.unpack_from("<H", candidate_bsh_obj["quad_records"], i * BSH_QUAD_BYTES + 44)[0]
                     for i in range(candidate_bsh_obj["quad_count"])}
    if (written_tiles - allocated) != ({struct.unpack_from("<H", bsh["quad_records"], i * BSH_QUAD_BYTES + 44)[0]
                                       for i in range(bsh["quad_count"])} - allocated):
        raise AssertionError("old BSH2 tile references changed")
    if set(tile for tile in refs if tile != 0) & allocated:
        raise AssertionError("new chest texture tile allocation collides with an old reference")

    # All checks above are in-memory. Create the unique output directory only
    # after the complete candidate has passed validation.
    out.mkdir(parents=True, exist_ok=False)
    for name in names:
        shutil.copyfile(base / name, out / name)
    candidate_atlas.save(out / "atlas_blocks.png", format="PNG")
    (out / "block_shapes.bin").write_bytes(candidate_bsh)
    output_names = sorted(p.name for p in out.iterdir() if p.is_file())
    if output_names != sorted(names):
        raise AssertionError("candidate profile does not contain exactly the frozen thirteen runtime files")
    candidate_rows = profile_rows(out, names)
    changed_files = [row["path"] for row in candidate_rows
                     if row["sha256"] != by_name[Path(row["path"]).name]["sha256"]]
    if set(changed_files) != {"work/mc-assets/atlas_blocks.png", "work/mc-assets/block_shapes.bin"}:
        raise AssertionError(f"candidate changed an unexpected profile file set: {changed_files}")
    result = {
        "schema": 1,
        "status": "CPU_ASSET_CANDIDATE_READY",
        "scope": "official closed single chest and trapped chest only; no double chest or opening animation",
        "client_jar_sha256": jar_sha,
        "native_oracle_sha256": sha256(oracle_bytes),
        "native_model_source": oracle["geometry_semantics"],
        "native_states": [native_states[sid] for sid in sorted(native_states)],
        "frozen_base_profile_sha256": frozen["profile_sha256"],
        "candidate_profile_sha256": profile_sha256(candidate_rows),
        "base_path": str(base), "candidate_path": str(out),
        "base_files": base_rows, "candidate_files": candidate_rows,
        "changed_files": changed_files,
        "old_tile_reference_union_count": len(refs),
        "old_tile_reference_sources": ["BSH2", "FaceSprites", "SpritesByState", "sprites.json buckets"],
        "tile_allocation": {f"{material}/{cell_x},{cell_y}": tile
                            for (material, cell_x, cell_y), tile in allocation.items()},
        "tile_cell_pixel_sha256": tile_pixel_hashes,
        "source_textures": texture_hashes,
        "native_geometry_split": split_details,
        "shape_mapping": shape_mapping,
        "preservation_checks": {
            "all_non_target_state_shape_ids_unchanged": True,
            "all_old_quad_records_byte_identical": True,
            "all_old_shape_offsets_byte_identical": True,
            "all_old_referenced_atlas_tile_pixels_unchanged": True,
            "all_nonallocated_atlas_pixels_unchanged": True,
            "all_other_eleven_profile_files_byte_identical": True,
        },
    }
    report.parent.mkdir(parents=True, exist_ok=True)
    report.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(json.dumps({"status": result["status"],
                      "base_profile_sha256": frozen["profile_sha256"],
                      "candidate_profile_sha256": result["candidate_profile_sha256"],
                      "changed_files": result["changed_files"],
                      "allocated_tiles": len(allocation),
                      "new_shapes": shape_mapping["new_shape_count"],
                      "new_quads": shape_mapping["new_quad_count"],
                      "report": str(report)}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""E127: 带 `element.rotation` 的斜置几何（3×3 变换）+ per-corner UV。

E126 的 BSH1 只支持 AABB 盒子，遇到 `element.rotation` 直接 `return None`
（2996 个 state 被当成整块）。本版按 26.3 客户端源码重做烘焙：

取证（`work/tmp_rot_jadx/`，由 `jadx --single-class` 从 client-26.3.jar 得到）：
  * `CuboidModelElement.java:145-167` —— rotation 两种形式：
    `{origin,axis,angle,rescale}` 与 `{origin,x,y,z,rescale}`（EulerXYZ）。
    origin × 0.0625，from/to 仍是 0..16 模型单位，角度任意 float。
  * `CuboidRotation.java:64-93,129-137,180-182` —— 单轴 JOML 右手旋转；
    `rescale` = 对原坐标轴逐列乘 `1/max(|R·e_axis|)`（45° → √2）；
    EulerXYZ = `rotationZYX(z,y,x)`。
  * `FaceBakery.java:81-104` —— 顶点 = `FaceInfo.VertexInfo.select(from,to)/16`
    → **先 element 旋转（绕 origin）** → 再 model-state 旋转（绕 0.5,0.5,0.5）；
    UV 与角 index 绑定，**不按旋转后的位置重算、不翻转**。
  * `FaceBakery.java:74-78,120-140` —— `calculateFacing` 用
    `(p1-p0)×(p2-p0)` 找六向最大点积；有 element rotation 时**不做**
    recalculateWinding，即保留 FaceInfo 原角序。
  * `FaceInfo.java:15-20` —— 每面 4 角的精确顺序（见 FACE_VERTICES）。
  * `CuboidFace.java:71-77,124-130` + `Quadrant.java:82-83` ——
    4 角 UV = `[(u0,v0),(u0,v1),(u1,v1),(u1,v0)]`，face `rotation` 只把
    index 循环位移 `(i + shift) % 4`。
  * `FaceBakery.java:27-44` —— 未写 `uv` 时的默认六面矩形（含 16-x/16-y 翻转）。
  * `UnbakedCuboidGeometry.java:51-100` —— 零厚度元素剔除垂直方向面。

产物 `work/mc-assets/block_shapes.bin`（BSH2，全部面显式角，不再有 AABB 盒子）：

```
magic "BSH2"
u32 state_count | u32 grid | u32 shape_count | u32 quad_count
state_count × u32          state → shape（0xFFFFFFFF = 整块 / 无形状）
(shape_count+1) × u32      shape → quad 起始下标
quad_count × 48 bytes:
    corners : 4 × 3 × i16   (0..16 模型单位，定点 1/256)
    uv      : 4 × 2 × i16   (0..16 纹理像素，定点 1/256；允许反矩形/小数)
    dir     : u8            1..6，与 mesher::Face::code() 一致（closestDirection）
    tint    : i8            tintindex，-1 = 不染色
    shade   : u8            shade_direction_override（0 = 用 dir）
    light   : u8            light_emission 0..15
    tile    : u16           图集 tile
    pad     : u16           E129: 低字节 cullface dir 1..6（0=无），高字节 0
```

⚠ E128 已收口的两条边界（本版不再是缺口）：
  1. **模型级 x/y/z 旋转改为 vanilla 的负 90°**（`Quadrant.fromXYZAngles`
     = `Rz(-z)·Ry(-y)·Rx(-x)`，jshell 实测 y=90: north→east）。
     `gen_face_sprites.py::rotate_dir` 同步改符号；实测贴图名集合与 tile
     分配顺序不变（1152 个 tile 零差异），只需重写 face_sprites.bin。
  2. **`uvlock` UV 反变换**：`WithUvLock.inverseFaceTransformation` 的 96 行
     实测矩阵（16 组 (x,y) × 6 面）固化成 `UVLOCK_CODE`，按
     `FaceBakery.bakeVertex` 在 (u-8,v-8) 上做纯 2D 旋转。
     全 jar 无 z≠0 的 variant，z 分支如实保留为未实现。
  3. multipart 仍只取 `refs[0]`（E126 语义），因此火/栅栏的多模型合并未做。
  4. `cullface` 仍不做邻块剔除；`shade`/`light` 已落盘但当前 mesher 只用 shade。
  5. `pipeline::quantize_coord` 对 >16 模型坐标 clamp（fire/rail 越界）。
"""
import io
import json
import math
import os
import struct
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
JAR = os.path.join(HERE, "client-26.3.jar")
ASSETS = os.path.join(HERE, "mc-assets")
BLOCK_STATES_TSV = os.path.join(HERE, "block_states.tsv")
STATE_PROPS_TSV = os.path.join(HERE, "state_props.tsv")

DIR_CODE = {"west": 1, "east": 2, "down": 3, "up": 4, "north": 5, "south": 6}
CODE_NAME = {v: k for k, v in DIR_CODE.items()}
FACE_ORDER = ("down", "up", "north", "south", "west", "east")
# Direction.values() 顺序（findClosestDirection 平手时先到先得）
DIRECTION_ORDER = ("down", "up", "north", "south", "west", "east")
UNIT = {
    "down": (0.0, -1.0, 0.0), "up": (0.0, 1.0, 0.0),
    "north": (0.0, 0.0, -1.0), "south": (0.0, 0.0, 1.0),
    "west": (-1.0, 0.0, 0.0), "east": (1.0, 0.0, 0.0),
}
# FaceInfo.java:15-20 —— 每角取 (from=0 / to=1) 的 (x,y,z) 位。
FACE_VERTICES = {
    "down":  [(0, 0, 1), (0, 0, 0), (1, 0, 0), (1, 0, 1)],
    "up":    [(0, 1, 0), (0, 1, 1), (1, 1, 1), (1, 1, 0)],
    "north": [(1, 1, 0), (1, 0, 0), (0, 0, 0), (0, 1, 0)],
    "south": [(0, 1, 1), (0, 0, 1), (1, 0, 1), (1, 1, 1)],
    "west":  [(0, 1, 0), (0, 0, 0), (0, 0, 1), (0, 1, 1)],
    "east":  [(1, 1, 1), (1, 0, 1), (1, 0, 0), (1, 1, 0)],
}
# FaceBakery.java:27-44 默认 UV（输入 0..16 模型单位）
def default_uv(frm, to, face):
    x0, y0, z0 = frm
    x1, y1, z1 = to
    return {
        "down":  (x0, 16.0 - z1, x1, 16.0 - z0),
        "up":    (x0, z0, x1, z1),
        "north": (16.0 - x1, 16.0 - y1, 16.0 - x0, 16.0 - y0),
        "south": (x0, 16.0 - y1, x1, 16.0 - y0),
        "west":  (z0, 16.0 - y1, z1, 16.0 - y0),
        "east":  (16.0 - z1, 16.0 - y1, 16.0 - z0, 16.0 - y0),
    }[face]

SKIP_BLOCKS = {"air", "cave_air", "void_air"}
FLUID_FALLBACK = {"water", "lava", "bubble_column"}
FULL_LO = (0.0, 0.0, 0.0)
FULL_HI = (16.0, 16.0, 16.0)
FIXED = 256.0  # 定点缩放

# ---------------------------------------------------------------------------
# 3×3 矩阵
# ---------------------------------------------------------------------------

def mat_mul(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(3)) for j in range(3)]
            for i in range(3)]


def mat_vec(m, v):
    return [sum(m[i][j] * v[j] for j in range(3)) for i in range(3)]


def rotate_axis(axis, angle_deg):
    a = math.radians(angle_deg)
    c, s = math.cos(a), math.sin(a)
    if axis == "x":
        return [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
    if axis == "y":
        return [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
    if axis == "z":
        return [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
    raise ValueError("bad rotation axis %r" % axis)


def rotation_zyx(x_deg, y_deg, z_deg):
    """JOML Matrix4f.rotationZYX(z,y,x) 的 3×3 部分（EulerXYZRotation）。"""
    sx, cx = math.sin(math.radians(x_deg)), math.cos(math.radians(x_deg))
    sy, cy = math.sin(math.radians(y_deg)), math.cos(math.radians(y_deg))
    sz, cz = math.sin(math.radians(z_deg)), math.cos(math.radians(z_deg))
    return [
        [cy * cz, sx * sy * cz - cx * sz, cx * sy * cz + sx * sz],
        [cy * sz, sx * sy * sz + cx * cz, cx * sy * sz - sx * cz],
        [-sy, sx * cy, cx * cy],
    ]


def element_transform(rot):
    """CuboidRotation.computeTransform：旋转矩阵 + 可选逐列 rescale。"""
    if "axis" in rot or "angle" in rot:
        m = rotate_axis(str(rot.get("axis", "x")).lower(), float(rot.get("angle", 0.0)))
    else:
        m = rotation_zyx(float(rot.get("x", 0.0)), float(rot.get("y", 0.0)),
                         float(rot.get("z", 0.0)))
    if rot.get("rescale", False):
        identity = all(abs(m[i][j] - (1.0 if i == j else 0.0)) < 1e-9
                       for i in range(3) for j in range(3))
        if not identity:
            scales = []
            for j in range(3):
                col = [m[i][j] for i in range(3)]
                biggest = max(abs(v) for v in col)
                scales.append(1.0 / biggest if biggest > 1e-9 else 1.0)
            m = [[m[i][j] * scales[j] for j in range(3)] for i in range(3)]
    return m


def model_transform(rx, ry, rz=0):
    """E128：vanilla 26.3 的模型级旋转（**负** 90°，绕 8,8,8）。

    `Quadrant.fromXYZAngles(x,y,z)` = `Rz(-z)·Ry(-y)·Rx(-x)`，即先 x
    后 y 后 z（矩阵左乘列向量）；jshell 实跑 16 组矩阵见
    `work/tmp_rot_matrix/` 与 `FINDINGS_LEDGER.md` E128。E126/E127 误用
    正 90°（y=90 north→west），vanilla 实为 north→east。
    """
    m = [[1.0 if i == j else 0.0 for j in range(3)] for i in range(3)]
    for axis, deg in (("x", rx), ("y", ry), ("z", rz)):
        if deg:
            m = mat_mul(rotate_axis(axis, -float(deg)), m)
    return m


# jshell 实测（`work/tmp_uvlock_matrices.tsv`，96 行 = 16 组 (x,y) × 6 面）：
# 每格是 0=I / 1=R90 / 2=R180 / 3=R270，面序 down,up,north,south,west,east。
# 只有纯 2D 旋转（det=+1，无翻转/平移），与 `BlockMath.java:33-41` 一致。
UVLOCK_CODE = {
    (0, 0):   (0, 0, 0, 0, 0, 0),
    (0, 90):  (1, 3, 0, 0, 0, 0),
    (0, 180): (2, 2, 0, 0, 0, 0),
    (0, 270): (3, 1, 0, 0, 0, 0),
    (90, 0):  (0, 2, 2, 0, 1, 3),
    (90, 90): (0, 2, 3, 3, 1, 3),
    (90, 180):(0, 2, 0, 2, 1, 3),
    (90, 270):(0, 2, 1, 1, 1, 3),
    (180, 0): (0, 0, 2, 2, 2, 2),
    (180, 90):(3, 1, 2, 2, 2, 2),
    (180, 180):(2, 2, 2, 2, 2, 2),
    (180, 270):(1, 3, 2, 2, 2, 2),
    (270, 0): (2, 0, 2, 0, 3, 1),
    (270, 90):(2, 0, 1, 1, 3, 1),
    (270, 180):(2, 0, 0, 2, 3, 1),
    (270, 270):(2, 0, 3, 3, 3, 1),
}
UVLOCK_FACE_INDEX = {"down": 0, "up": 1, "north": 2, "south": 3,
                     "west": 4, "east": 5}
UVLOCK_MATRIX = {
    0: ((1.0, 0.0), (0.0, 1.0)),
    1: ((0.0, -1.0), (1.0, 0.0)),
    2: ((-1.0, 0.0), (0.0, -1.0)),
    3: ((0.0, 1.0), (-1.0, 0.0)),
}


def apply_uvlock(uvs, rx, ry, rz, face):
    """`FaceBakery.java:92-103`：把 (u-8,v-8) 经 inverseFaceTransformation
    旋转后再 +8。全 jar 无 z≠0 的 variant，故按 (x%360, y%360) 查表。
    """
    if rz:
        # 尚未出现 z 旋转；如实保留边界而不是猜。
        return uvs
    code = UVLOCK_CODE.get((rx % 360, ry % 360), (0, 0, 0, 0, 0, 0))[
        UVLOCK_FACE_INDEX[face]]
    if code == 0:
        return uvs
    m = UVLOCK_MATRIX[code]
    out = []
    for u, v in uvs:
        du, dv = u - 8.0, v - 8.0
        out.append((8.0 + m[0][0] * du + m[0][1] * dv,
                    8.0 + m[1][0] * du + m[1][1] * dv))
    return out


def apply_rotation(point, matrix, origin):
    v = [point[i] - origin[i] for i in range(3)]
    v = mat_vec(matrix, v)
    return [v[i] + origin[i] for i in range(3)]


def cross(a, b):
    return [a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0]]


def dot(a, b):
    return sum(a[i] * b[i] for i in range(3))


def closest_direction(corners):
    """FaceBakery.calculateFacing / findClosestDirection（平手按 Direction.values()）。"""
    p0, p1, p2 = corners[:3]
    n = cross([p1[i] - p0[i] for i in range(3)],
              [p2[i] - p0[i] for i in range(3)])
    best, best_dot = None, 0.0
    for name in DIRECTION_ORDER:
        d = dot(n, UNIT[name])
        if d > 0.0 and d > best_dot:  # 原文是严格 >
            best, best_dot = name, d
    return best or "up"


def zero_thickness(frm, to):
    """UnbakedCuboidGeometry.java:56-72 —— 返回 {轴: 是否允许该轴的面}。"""
    draw = {0: True, 1: True, 2: True}
    if frm[0] == to[0]:
        draw[1] = draw[2] = False
    if frm[1] == to[1]:
        draw[0] = draw[2] = False
    if frm[2] == to[2]:
        draw[0] = draw[1] = False
    return draw


def face_axis(name):
    return {"west": 0, "east": 0, "down": 1, "up": 1,
            "north": 2, "south": 2}[name]


def rotate_cullface(face, mat):
    """`UnbakedCuboidGeometry.java:97` —— `Direction.rotate(modelState
    .transformation().getMatrix(), face.cullForDirection())`。

    注意：① 用**模型级**旋转矩阵（E128 的 vanilla 负 90°），与 element
    rotation 无关；② 与 `closest_direction`（光照/绕序用的 quad 法线）
    是两套方向，不要混。返回值是 1..6 的 dir code，0 = 无 cullface。
    """
    if not face:
        return 0
    v = UNIT[face]
    w = mat_vec(mat, list(v))
    best, best_dot = None, 0.0
    for name in DIRECTION_ORDER:
        d = dot(w, UNIT[name])
        if d > best_dot:
            best, best_dot = name, d
    return DIR_CODE[best] if best else 0


# ---------------------------------------------------------------------------
# 资源包 / 状态表（沿用 E126）
# ---------------------------------------------------------------------------

class Pack:
    def __init__(self, path):
        self.z = zipfile.ZipFile(path)
        self._m = {}

    def model(self, ref):
        ref = ref.replace("minecraft:", "")
        if ref in self._m:
            return self._m[ref]
        try:
            data = json.loads(
                self.z.read("assets/minecraft/models/%s.json" % ref).decode("utf-8"))
        except (KeyError, ValueError):
            data = None
        self._m[ref] = data
        return data

    def blockstate(self, name):
        try:
            return json.loads(
                self.z.read("assets/minecraft/blockstates/%s.json" % name).decode("utf-8"))
        except (KeyError, ValueError):
            return None

    def elements(self, ref, seen=None):
        seen = seen or set()
        if ref in seen:
            return []
        seen.add(ref)
        m = self.model(ref)
        if not m:
            return []
        if m.get("elements"):
            return m["elements"]
        p = m.get("parent")
        return self.elements(p, seen) if p else []

    def textures(self, ref, seen=None):
        seen = seen or set()
        if ref in seen:
            return {}
        seen.add(ref)
        m = self.model(ref)
        if not m:
            return {}
        out = {}
        if m.get("parent"):
            out.update(self.textures(m["parent"], seen))
        out.update(m.get("textures") or {})
        return out


def read_block_states():
    out = []
    with io.open(BLOCK_STATES_TSV, encoding="utf-8") as fh:
        for line in fh:
            p = line.rstrip("\n").split("\t")
            if len(p) >= 4:
                out.append((int(p[0]), p[1].split(":")[-1], int(p[2]), int(p[3])))
    out.sort()
    return out


def read_state_props():
    out = {}
    with io.open(STATE_PROPS_TSV, encoding="utf-8") as fh:
        for line in fh:
            if not line.startswith("PROPS\t"):
                continue
            cells = line.rstrip("\n").split("\t")[1:]
            name = cells[0].split(":")[-1]
            props = []
            for c in cells[1:]:
                if "=" in c:
                    k, v = c.split("=", 1)
                    props.append((k, v.split(",")))
            out[name] = props
    return out


def props_at(block_props, index):
    out = {}
    idx = index
    for name, values in reversed(block_props):
        out[name] = values[idx % len(values)]
        idx //= len(values)
    return out


def variant_matches(key, props):
    if not key:
        return True
    for part in key.split(","):
        if not part:
            continue
        if "=" not in part:
            return False
        k, v = part.split("=", 1)
        if props.get(k) != v:
            return False
    return True


def when_matches(cond, props):
    if not cond:
        return True
    if "OR" in cond:
        return any(when_matches(c, props) for c in cond["OR"])
    if "AND" in cond:
        return all(when_matches(c, props) for c in cond["AND"])
    for k, want in cond.items():
        got = props.get(k)
        if isinstance(want, list):
            if got not in want:
                return False
        elif got != want:
            return False
    return True


def is_multipart(bs):
    """True when the blockstate uses `multipart` (entries stack) rather than
    `variants` (entries are random alternatives)."""
    return bool(bs) and bool(bs.get("multipart"))



def model_refs(bs, props):
    """返回 `(model, x, y, z, uvlock)`；E128 起读取 `uvlock` 标志。"""
    if not bs:
        return []
    variants = bs.get("variants")
    if variants:
        for key, val in variants.items():
            if not variant_matches(key, props):
                continue
            entries = val if isinstance(val, list) else [val]
            return [(e["model"], int(e.get("x", 0)), int(e.get("y", 0)),
                     int(e.get("z", 0)), bool(e.get("uvlock", False)))
                    for e in entries if isinstance(e, dict) and e.get("model")]
        return []
    out = []
    for entry in bs.get("multipart") or []:
        if not when_matches(entry.get("when"), props):
            continue
        apply = entry.get("apply")
        for e in (apply if isinstance(apply, list) else [apply]):
            if isinstance(e, dict) and e.get("model"):
                out.append((e["model"], int(e.get("x", 0)), int(e.get("y", 0)),
                            int(e.get("z", 0)), bool(e.get("uvlock", False))))
    return out


def resolve_var(textures, val, depth=0):
    """`#side` → 具体贴图名；26.3 的纹理槽也允许对象字面量。"""
    if depth > 8:
        return None
    if isinstance(val, dict):
        return val.get("sprite")
    if not isinstance(val, str):
        return None
    if val.startswith("#"):
        k = val[1:]
        return resolve_var(textures, textures[k], depth + 1) if k in textures else None
    return val


def tile_of_texture(tex, tile_map):
    tex = tex.replace("minecraft:", "")
    return tile_map.get(tex, 0)


def load_tile_map():
    """贴图名 → 图集 tile：必须与 gen_face_sprites.py 的分配顺序完全一致。"""
    import gen_face_sprites as G
    pack = G.Pack(G.JAR)
    blocks = G.read_block_states()
    props_by = G.read_state_props()
    tile_of = {}
    for _bid, name, _default, count in blocks:
        if name in G.SKIP_BLOCKS:
            continue
        bs = pack.blockstate(name)
        bprops = props_by.get(name, [])
        for index in range(count):
            props = G.state_props_list(bprops, index)
            refs = G.collect_model_refs(bs, props)
            faces = {}
            if refs:
                faces = G.faces_of(pack, refs[0][0], refs[0][1], refs[0][2])
            if not faces and name in G.FLUID_FALLBACK:
                tex = G.FLUID_FALLBACK[name]
                faces = {d: (tex, 0 if G.TINT_SOURCES.get(name) else -1)
                         for d in G.FACE_ORDER}
            for tex, _ti in faces.values():
                if tex not in tile_of:
                    tile_of[tex] = len(tile_of) + 1
    return tile_of


# ---------------------------------------------------------------------------
# 烘焙
# ---------------------------------------------------------------------------

def quad_uvs(face_def, frm, to, fname):
    """返回 FaceInfo 4 角各自的 (u,v)，0..16 纹理像素（可小数/反矩形）。"""
    uv = face_def.get("uv")
    if uv:
        u0, v0, u1, v1 = [float(v) for v in uv]
    else:
        u0, v0, u1, v1 = default_uv(frm, to, fname)
    base = [(u0, v0), (u0, v1), (u1, v1), (u1, v0)]
    shift = (int(face_def.get("rotation", 0)) // 90) % 4
    return [base[(i + shift) % 4] for i in range(4)]


def build_quads(pack, ref, rx, ry, rz, tile_map, uvlock=False):
    """把 model 的 elements 烘焙成显式四边形；None = 无 elements / 解析失败。

    E128：`uvlock=true` 时对每面 4 角 UV 应用
    `BlockModelRotation.WithUvLock.inverseFaceTransformation`（只影响 UV，
    顶点仍走同一个 vanilla 负 90° 模型旋转）。
    """
    texs = pack.textures(ref)
    els = pack.elements(ref)
    if not els:
        return None
    mt = model_transform(rx, ry, rz)
    center = (8.0, 8.0, 8.0)
    quads = []
    for el in els:
        frm = [float(v) for v in (el.get("from") or [0, 0, 0])]
        to = [float(v) for v in (el.get("to") or [16, 16, 16])]
        rot = el.get("rotation")
        et = element_transform(rot) if rot else None
        origin = [float(v) for v in (rot.get("origin") or [8, 8, 8])] if rot else center
        draw = zero_thickness(frm, to)
        shade = DIR_CODE.get(str(el.get("shade_direction_override") or ""), 0)
        light = int(el.get("light_emission", 0) or 0)
        for fname, fdef in (el.get("faces") or {}).items():
            if fname not in FACE_ORDER or not isinstance(fdef, dict):
                continue
            if not draw[face_axis(fname)]:
                continue  # UnbakedCuboidGeometry.java:73-90
            tex = resolve_var(texs, fdef.get("texture"))
            if isinstance(tex, dict):
                tex = tex.get("sprite")
            if isinstance(tex, str) and tex:
                tile = tile_of_texture(tex, tile_map)
            else:
                # 26.3 的 `#line` / `#edge` 等纹理变量值是
                # `{"sprite": "...", "force_translucent": true}`（对象而不是字符串）。
                # E125 的 face_sprites 生成器同样解不出来，这些 state 在那里
                # 落到 tile 0；**不要因此把几何丢掉**（红石线/玻璃板，
                # 共 1600 个 state）。贴图仍是既有缺失贴图语义。
                tile = 0
            tint = int(fdef.get("tintindex", -1))
            corners = []
            for bits in FACE_VERTICES[fname]:
                p = [to[i] if bits[i] else frm[i] for i in range(3)]
                if et is not None:
                    p = apply_rotation(p, et, origin)
                if rx or ry or rz:
                    p = apply_rotation(p, mt, center)
                corners.append(p)
            uvs = quad_uvs(fdef, frm, to, fname)
            if uvlock:
                uvs = apply_uvlock(uvs, rx, ry, rz, fname)
            direction = closest_direction(corners)
            quads.append({
                "corners": corners, "uv": uvs, "dir": DIR_CODE[direction],
                "tint": max(-1, min(127, tint)), "tile": tile,
                "shade": shade, "light": max(0, min(15, light)),
                # E129: `cullface` 经模型级旋转后的世界方向（1..6 / 0=无）。
                "cull": rotate_cullface(fdef.get("cullface"), mt),
            })
    if not quads:
        return None
    return tuple(quads)


def signature(quads):
    """去重键：角/UV 用定点整数，避免浮点微差产生海量形状。"""
    def fix(v):
        return int(round(v * FIXED))
    return tuple(
        (tuple(tuple(fix(c) for c in corner) for corner in q["corners"]),
         tuple(tuple(fix(v) for v in uv) for uv in q["uv"]),
         q["dir"], q["tint"], q["tile"], q["shade"], q["light"], q["cull"])
        for q in quads
    )


def is_full_cube(pack, ref, rx, ry, rz):
    """几何整块（含 overlay 同位置盒）继续走 greedy 整块路径。"""
    els = pack.elements(ref)
    if not els:
        return False
    # 有非零旋转就不能当整块（旋转后的包围盒不再等于 0..16）
    for el in els:
        frm = [float(v) for v in (el.get("from") or [0, 0, 0])]
        to = [float(v) for v in (el.get("to") or [16, 16, 16])]
        if tuple(frm) != FULL_LO or tuple(to) != FULL_HI:
            return False
        rot = el.get("rotation")
        if rot:
            m = element_transform(rot)
            if any(abs(m[i][j] - (1.0 if i == j else 0.0)) > 1e-6
                   for i in range(3) for j in range(3)):
                return False
    if rx or ry or rz:
        mt = model_transform(rx, ry, rz)
        if any(abs(mt[i][j] - (1.0 if i == j else 0.0)) > 1e-6
               for i in range(3) for j in range(3)):
            # 90° 旋转整块立方体仍是整块（只是贴图方向变了），保留整块路径。
            return True
    return True


def pack_quad(q):
    out = bytearray()
    for corner in q["corners"]:
        for v in corner:
            out += struct.pack("<h", max(-32768, min(32767, int(round(v * FIXED)))))
    for u, v in q["uv"]:
        out += struct.pack("<hh",
                           max(-32768, min(32767, int(round(u * FIXED)))),
                           max(-32768, min(32767, int(round(v * FIXED)))))
    # E129: 原 `pad u16` 的低字节复用为 cullface 方向（1..6 / 0=无），
    # 高字节仍为 0。BSH2 48 B/quad 与 magic 不变（资产缺失时旧表也可读，
    # 只是 cull=0 → 不剔除）。
    out += struct.pack("<BBBBHH", q["dir"], q["tint"] & 0xFF,
                       q["shade"], q["light"], q["tile"], q["cull"])
    assert len(out) == 48, len(out)
    return out


def main():
    if not os.path.exists(JAR):
        sys.exit("missing client jar: %s" % JAR)
    pack = Pack(JAR)
    blocks = read_block_states()
    props_by = read_state_props()

    print("building tile map (must match gen_face_sprites.py) ...")
    tile_map = load_tile_map()
    print("  tiles:", len(tile_map))

    sig_ids = {}
    shape_quads = []
    state_shape = []
    stats = {"full": 0, "boxes": 0, "rot": 0, "empty": 0}
    rot_stats = {"states": 0, "quads": 0, "rescale": 0, "euler": 0}

    for _bid, name, _default, count in blocks:
        if name in SKIP_BLOCKS:
            state_shape.extend([0xFFFFFFFF] * count)
            stats["empty"] += count
            continue
        bs = pack.blockstate(name)
        bprops = props_by.get(name, [])
        for index in range(count):
            props = props_at(bprops, index)
            refs = model_refs(bs, props)
            if not refs:
                state_shape.append(0xFFFFFFFF)
                stats["empty"] += 1
                continue
            # E132: `multipart` entries **stack** (walls, fences, panes...),
            # while several `variants` entries are **alternatives** picked at
            # random by vanilla (`stone` has 4). Only multipart unions.
            if not is_multipart(bs) and is_full_cube(pack, refs[0][0], refs[0][1],
                                                     refs[0][2], refs[0][3]):
                state_shape.append(0xFFFFFFFF)
                stats["full"] += 1
                has_rot = any(el.get("rotation")
                              for el in (pack.elements(refs[0][0]) or []))
                if has_rot:
                    rot_stats["states"] += 1
                continue
            quads = []
            any_rot = False
            multi_ok = True
            for ref, rx, ry, rz, uvlock in refs:
                els = pack.elements(ref)
                if not els:
                    continue
                if any(el.get("rotation") for el in els) or rx or ry or rz:
                    any_rot = True
                part = build_quads(pack, ref, rx, ry, rz, tile_map, uvlock)
                if part is None:
                    multi_ok = False
                    break
                quads.extend(part)
            if not multi_ok or not quads:
                state_shape.append(0xFFFFFFFF)
                stats["empty"] += 1
                continue
            has_rot = any_rot
            if has_rot:
                rot_stats["states"] += 1
                rot_stats["quads"] += len(quads)
                # Walk **every** ref's elements: with multipart merged, `els`
                # alone only covers the last ref.
                for ref, rx, ry, rz, _uv in refs:
                    for el in (pack.elements(ref) or []):
                        r = el.get("rotation")
                        if not r:
                            continue
                        if r.get("rescale"):
                            rot_stats["rescale"] += 1
                        if "axis" not in r and "angle" not in r:
                            rot_stats["euler"] += 1
                stats["rot"] += 1
            else:
                stats["boxes"] += 1
            key = signature(quads)
            if key not in sig_ids:
                sig_ids[key] = len(shape_quads)
                shape_quads.append(quads)
            state_shape.append(sig_ids[key])

    print("state classification:", stats)
    print("rotated elements:", rot_stats)
    print("distinct shapes:", len(shape_quads))
    total_quads = sum(len(q) for q in shape_quads)
    print("quads:", total_quads)

    out = bytearray()
    out += b"BSH2"
    out += struct.pack("<IIII", len(state_shape), 64, len(shape_quads), total_quads)
    for s in state_shape:
        out += struct.pack("<I", s)
    start = 0
    for quads in shape_quads:
        out += struct.pack("<I", start)
        start += len(quads)
    out += struct.pack("<I", start)
    for quads in shape_quads:
        for q in quads:
            out += pack_quad(q)
    os.makedirs(ASSETS, exist_ok=True)
    path = os.path.join(ASSETS, "block_shapes.bin")
    with open(path, "wb") as fh:
        fh.write(out)
    print("wrote %s (%d bytes)" % (path, len(out)))

    default_of = {name: d for _b, name, d, _c in blocks}
    meta = {
        "state_count": len(state_shape),
        "shape_count": len(shape_quads),
        "quad_count": total_quads,
        "stats": stats,
        "rotated": rot_stats,
        "samples": {},
    }
    sample_names = ("oak_slab", "oak_stairs", "oak_fence", "oak_door",
                    "oak_trapdoor", "cobblestone_wall", "chest", "torch",
                    "stone", "grass_block", "water",
                    "oak_sapling", "rail", "wall_torch", "oak_sign",
                    "powered_rail", "oak_hanging_sign", "fire")
    for name in sample_names:
        st = default_of.get(name)
        if st is None:
            continue
        sid = state_shape[st]
        entry = {"state": st, "shape": sid}
        if sid != 0xFFFFFFFF:
            quads = shape_quads[sid]
            entry["quads"] = len(quads)
            if quads:
                q = quads[0]
                entry["first"] = {
                    "corners": [[round(v, 4) for v in c] for c in q["corners"]],
                    "uv": [[round(v, 4) for v in uv] for uv in q["uv"]],
                    "dir": q["dir"], "tint": q["tint"], "tile": q["tile"],
                }
        meta["samples"][name] = entry
    with open(os.path.join(ASSETS, "block_shapes_meta.json"), "w", encoding="utf-8") as fh:
        json.dump(meta, fh, indent=1, ensure_ascii=False)
    print(json.dumps(meta["samples"], indent=1, ensure_ascii=False)[:2400])
    return 0


if __name__ == "__main__":
    sys.exit(main())

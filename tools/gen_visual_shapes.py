"""Export native Minecraft 26.3 Block.VISUAL shapes from the pinned client jar."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import re
import shutil
import struct
import subprocess
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
JAR_SHA256 = "4508d006323f24fa02876310c192d739af56516eb259000ac50f0909a68c9a2d"
STATE_COUNT = 35723
PROTOCOL = 777

EXPORTER = r'''import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.CollisionContext;
import net.minecraft.world.phys.shapes.VoxelShape;
public final class NativeVisualShapeExporter {
  static String owner(Block b) {
    for (Class<?> c=b.getClass(); c!=null && c!=Object.class; c=c.getSuperclass()) {
      try { c.getDeclaredMethod("getVisualShape",BlockState.class,BlockGetter.class,BlockPos.class,CollisionContext.class); return c.getName(); }
      catch (NoSuchMethodException ignored) {}
    }
    return "<inherited>";
  }
  public static void main(String[] a) throws Exception {
    if (a.length!=2) throw new IllegalArgumentException("usage: NativeVisualShapeExporter <out.tsv> <owners.tsv>");
    SharedConstants.tryDetectVersion(); Bootstrap.bootStrap();
    ArrayList<String> rows=new ArrayList<>(), owners=new ArrayList<>();
    for (Block b: BuiltInRegistries.BLOCK) {
      String key=BuiltInRegistries.BLOCK.getKey(b).toString();
      String visualOwner=owner(b);
      boolean dynamic=b.hasDynamicShape();
      if (dynamic) owners.add(key+"\t"+b.getClass().getName()+"\t"+visualOwner);
      for (BlockState s:b.getStateDefinition().getPossibleStates()) {
        VoxelShape shape=s.getVisualShape(EmptyBlockGetter.INSTANCE,BlockPos.ZERO,CollisionContext.empty());
        // The native dynamic collision exporter proved these three offset owners use
        // shape geometry plus getOffset(pos), independent of block context.
        double maxH=key.equals("minecraft:bamboo")?0.25:
          (key.equals("minecraft:pointed_dripstone")||key.equals("minecraft:sulfur_spike")?0.125:0.0);
        boolean positionOnly=maxH!=0.0;
        Vec3 offset=positionOnly?s.getOffset(BlockPos.ZERO):Vec3.ZERO;
        if (positionOnly && (!dynamic || !s.hasOffsetFunction()
            || offset.x!=-maxH || offset.y!=0.0 || offset.z!=-maxH))
          throw new IllegalStateException("unexpected position-only visual shape contract: "+key);
        List<AABB> boxes=(positionOnly?shape.move(-offset.x,-offset.y,-offset.z):shape).toAabbs();
        StringBuilder row=new StringBuilder();
        boolean contextUnsupported=dynamic && !positionOnly
          && !visualOwner.equals("net.minecraft.world.level.block.PowderSnowBlock");
        // bit0: dynamic; bit1: sample empty; bit2: position-only offset;
        // bit3: context sample is diagnostic only.
        row.append(Block.getId(s)).append('\t').append(key).append('\t')
          .append((dynamic?1:0)|(shape.isEmpty()?2:0)|(positionOnly?4:0)|(contextUnsupported?8:0)).append('\t')
          .append(Double.toHexString(maxH)).append('\t').append(boxes.size());
        for (AABB box: boxes) row.append('\t').append(Double.toHexString(box.minX)).append('\t').append(Double.toHexString(box.minY))
          .append('\t').append(Double.toHexString(box.minZ)).append('\t').append(Double.toHexString(box.maxX))
          .append('\t').append(Double.toHexString(box.maxY)).append('\t').append(Double.toHexString(box.maxZ));
        rows.add(row.toString());
      }
    }
    rows.sort(Comparator.comparingInt(x->Integer.parseInt(x.substring(0,x.indexOf('\t')))));
    if (rows.size()!=35723) throw new IllegalStateException("state count="+rows.size());
    for (int i=0;i<rows.size();i++) if (Integer.parseInt(rows.get(i).substring(0,rows.get(i).indexOf('\t')))!=i) throw new IllegalStateException("state id gap at "+i);
    owners.sort(String::compareTo);
    Files.writeString(Path.of(a[0]),String.join("\n",rows)+"\n");
    Files.writeString(Path.of(a[1]),String.join("\n",owners)+"\n");
    System.out.println("version="+SharedConstants.getCurrentVersion().name()+" states="+rows.size()+" dynamic_blocks="+owners.size());
  }
}
'''


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def is_minecraft_jar(path: pathlib.Path) -> bool:
    with zipfile.ZipFile(path) as archive:
        names = set(archive.namelist())
    return "net/minecraft/SharedConstants.class" in names and "net/minecraft/server/Bootstrap.class" in names


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--jar", type=pathlib.Path, default=ROOT / "work/client-26.3.jar")
    ap.add_argument("--libs-dir", type=pathlib.Path, default=ROOT / "work/server-libs")
    ap.add_argument("--output", type=pathlib.Path, default=ROOT / "rust_client/data/visual_shapes_26_3.bin")
    ap.add_argument("--java")
    ap.add_argument("--javac")
    ap.add_argument("--evidence-dir", type=pathlib.Path, required=True)
    args = ap.parse_args()
    args.evidence_dir.mkdir(parents=True, exist_ok=True)
    jar_hash = sha256(args.jar)
    if jar_hash != JAR_SHA256:
        raise SystemExit(f"pinned client jar SHA256 mismatch: {jar_hash}")
    with zipfile.ZipFile(args.jar) as archive:
        version = json.loads(archive.read("version.json"))
    if (version.get("id"), version.get("protocol_version")) != ("26.3", PROTOCOL):
        raise SystemExit(f"unexpected jar version/protocol: {version.get('id')}/{version.get('protocol_version')}")

    java_home = pathlib.Path(os.environ["JAVA_HOME"]) / "bin" if os.environ.get("JAVA_HOME") else None
    suffix = ".exe" if os.name == "nt" else ""
    java = pathlib.Path(args.java) if args.java else ((java_home / ("java" + suffix)) if java_home else pathlib.Path(shutil.which("java") or ""))
    javac = pathlib.Path(args.javac) if args.javac else ((java_home / ("javac" + suffix)) if java_home else pathlib.Path(shutil.which("javac") or ""))
    if not java.is_file() or not javac.is_file():
        raise SystemExit("Java 25 java/javac not found; pass --java/--javac or set JAVA_HOME")
    jv = subprocess.run([str(java), "-version"], text=True, capture_output=True, check=True)
    cv = subprocess.run([str(javac), "-version"], text=True, capture_output=True, check=True)
    jvt, cvt = jv.stderr + jv.stdout, cv.stderr + cv.stdout
    if not re.search(r"(?<!\d)25(?:[.+\- ]|$)", jvt) or not re.search(r"(?<!\d)25(?:[.+\- ]|$)", cvt):
        raise SystemExit(f"Java 25 required; java={jvt.strip()!r}, javac={cvt.strip()!r}")

    evidence = args.evidence_dir
    class_dir = evidence / "classes"
    class_dir.mkdir(exist_ok=True)
    source = evidence / "NativeVisualShapeExporter.java"
    tsv, owners_tsv = evidence / "native_visual_shapes.tsv", evidence / "dynamic_owners.tsv"
    source.write_text(EXPORTER, encoding="utf-8")
    verified_jar = args.jar.resolve()
    dependency_jars = [str(path.resolve()) for path in sorted(args.libs_dir.glob("*.jar"))
                       if path.resolve() != verified_jar and not is_minecraft_jar(path)]
    cp = os.pathsep.join([str(verified_jar), *dependency_jars])
    compile_argv = [str(javac), "-classpath", cp, "-d", str(class_dir), str(source)]
    comp = subprocess.run(compile_argv, text=True, capture_output=True)
    (evidence / "javac.stdout.txt").write_text(comp.stdout, encoding="utf-8")
    (evidence / "javac.stderr.txt").write_text(comp.stderr, encoding="utf-8")
    if comp.returncode:
        raise SystemExit(f"javac failed {comp.returncode}; see {evidence / 'javac.stderr.txt'}")
    run_argv = [str(java), "-cp", os.pathsep.join([str(class_dir), cp]), "NativeVisualShapeExporter", str(tsv), str(owners_tsv)]
    run = subprocess.run(run_argv, text=True, capture_output=True)
    (evidence / "java.stdout.txt").write_text(run.stdout, encoding="utf-8")
    (evidence / "java.stderr.txt").write_text(run.stderr, encoding="utf-8")
    if run.returncode:
        raise SystemExit(f"java exporter failed {run.returncode}; see {evidence / 'java.stderr.txt'}")

    payload = bytearray(b"VSH1" + struct.pack(">II", PROTOCOL, STATE_COUNT))
    count = boxes_total = dynamic_count = position_count = 0
    for expected, line in enumerate(tsv.read_text(encoding="utf-8").splitlines()):
        fields = line.split("\t")
        state_id, flags = int(fields[0]), int(fields[2])
        max_h, boxes = float.fromhex(fields[3]), int(fields[4])
        if state_id != expected or len(fields) != 5 + boxes * 6 or boxes > 0xFFFF:
            raise SystemExit(f"invalid native VISUAL row {expected}: {line[:160]}")
        if bool(flags & 2) != (boxes == 0):
            raise SystemExit(f"empty flag/count mismatch for state {state_id}")
        if (flags & 4 and (not flags & 1 or max_h not in (0.125, 0.25))) or (not flags & 4 and max_h != 0.0):
            raise SystemExit(f"invalid position-only metadata for state {state_id}")
        payload.extend(struct.pack(">HHd", flags, boxes, max_h))
        for n in range(boxes):
            bounds = tuple(float.fromhex(fields[5 + n * 6 + k]) for k in range(6))
            if not all(x == x and abs(x) != float("inf") for x in bounds) or any(bounds[i] > bounds[i + 3] for i in range(3)):
                raise SystemExit(f"invalid bounds for state {state_id}: {bounds}")
            payload.extend(struct.pack(">6d", *bounds))
        count += 1
        boxes_total += boxes
        dynamic_count += bool(flags & 1)
        position_count += bool(flags & 4)
    if count != STATE_COUNT:
        raise SystemExit(f"native state count {count}, expected {STATE_COUNT}")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(payload)
    receipt = {
        "version": "26.3", "protocol": PROTOCOL, "jar_sha256": jar_hash, "jar_version_json": version,
        "state_count": count, "visual_box_count": boxes_total, "dynamic_state_count": dynamic_count,
        "position_only_state_count": position_count, "context_sampled_dynamic_state_count": dynamic_count-position_count,
        "dynamic_owner_count": len(owners_tsv.read_text(encoding="utf-8").splitlines()),
        "java": str(java), "java_version": jvt.strip(), "javac": str(javac), "javac_version": cvt.strip(),
        "source": str(source), "source_sha256": sha256(source),
        "class_sha256": sha256(class_dir / "NativeVisualShapeExporter.class"),
        "native_tsv_sha256": sha256(tsv), "dynamic_owner_tsv_sha256": sha256(owners_tsv),
        "classpath": {"verified_client_jar_first": str(verified_jar), "dependency_jars": dependency_jars},
        "compile_argv": compile_argv, "run_argv": run_argv,
        "output": {"path": str(args.output), "sha256": sha256(args.output), "bytes": len(payload),
                   "format": "VSH1 + u32be protocol + u32be states + each state u16 flags/u16 AABB-count/f64be position-only XZ offset + six f64be coordinates per box; flags bit0 dynamic, bit1 sampled VISUAL-empty, bit2 position-only offset, bit3 context-limited sample"},
        "sample": "BlockState.getVisualShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, CollisionContext.empty()). Position-only offsets are normalized for bamboo/pointed_dripstone/sulfur_spike. Shulker block-entity, moving-piston and scaffolding context rows remain flagged diagnostic samples.",
        "dynamic_owners": str(owners_tsv),
    }
    (evidence / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"states": count, "boxes": boxes_total, "dynamic_states": dynamic_count,
                      "dynamic_owners": receipt["dynamic_owner_count"], "sha256": receipt["output"]["sha256"],
                      "receipt": str(evidence / "receipt.json")}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

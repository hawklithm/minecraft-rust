#!/usr/bin/env python3
"""Export pinned 26.3 FULL/DOWN block support answers from native BlockState APIs."""
from __future__ import annotations
import argparse, hashlib, json, os, pathlib, re, shutil, struct, subprocess, zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
JAR_SHA256 = "a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6"
PROTOCOL = 777
STATE_COUNT = 35723

JAVA = r'''import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.TreeMap;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;

public final class NativeSturdyFaceExporter {
  static String props(BlockState state) {
    TreeMap<String,String> values = new TreeMap<>();
    for (var e : state.getValues().toList())
      values.put(e.property().getName(), e.valueName());
    if (values.isEmpty()) return "-";
    StringBuilder out = new StringBuilder();
    for (var e : values.entrySet()) {
      if (out.length() != 0) out.append(',');
      out.append(e.getKey()).append('=').append(e.getValue());
    }
    return out.toString();
  }
  static BlockState find(String key, String... wanted) {
    Block block = BuiltInRegistries.BLOCK.getValue(net.minecraft.resources.Identifier.parse(key));
    if (block == null) throw new IllegalStateException("missing block " + key);
    if (wanted.length == 0) return block.defaultBlockState();
    if (wanted.length % 2 != 0) throw new IllegalArgumentException("property pairs required");
    for (BlockState state : block.getStateDefinition().getPossibleStates()) {
      boolean matches = true;
      for (int i = 0; i < wanted.length; i += 2) {
        boolean found = false;
        for (var e : state.getValues().toList())
          if (e.property().getName().equals(wanted[i]) && e.valueName().equals(wanted[i + 1])) found = true;
        matches &= found;
      }
      if (matches) return state;
    }
    throw new IllegalStateException("missing property fixture " + key);
  }
  static String fixture(String label, BlockState s) {
    boolean dynamic = s.getBlock().hasDynamicShape();
    int sturdy = dynamic ? 0 : (s.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.DOWN) ? 2 : 1);
    return label + "\t" + Block.getId(s) + "\t" + props(s) + "\t" + (dynamic ? 1 : 0) + "\t" + sturdy;
  }
  public static void main(String[] args) throws Exception {
    if (args.length != 2) throw new IllegalArgumentException("usage: NativeSturdyFaceExporter <all.tsv> <fixture.tsv>");
    SharedConstants.tryDetectVersion(); Bootstrap.bootStrap();
    ArrayList<String> rows = new ArrayList<>();
    for (Block block : BuiltInRegistries.BLOCK) {
      boolean dynamic = block.hasDynamicShape();
      for (BlockState state : block.getStateDefinition().getPossibleStates()) {
        int value = dynamic ? 0 : (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.DOWN) ? 2 : 1);
        rows.add(Block.getId(state) + "\t" + value);
      }
    }
    rows.sort(Comparator.comparingInt(x -> Integer.parseInt(x.substring(0, x.indexOf('\t')))));
    if (rows.size() != 35723) throw new IllegalStateException("state count=" + rows.size());
    for (int i=0; i<rows.size(); i++) if (Integer.parseInt(rows.get(i).substring(0, rows.get(i).indexOf('\t'))) != i)
      throw new IllegalStateException("state id gap at " + i);
    Files.writeString(Path.of(args[0]), String.join("\n", rows) + "\n");
    ArrayList<String> fixtures = new ArrayList<>();
    fixtures.add(fixture("minecraft:air", find("minecraft:air")));
    fixtures.add(fixture("minecraft:stone", find("minecraft:stone")));
    fixtures.add(fixture("minecraft:stone_slab[type=bottom]", find("minecraft:stone_slab", "type", "bottom", "waterlogged", "false")));
    fixtures.add(fixture("minecraft:stone_slab[type=top]", find("minecraft:stone_slab", "type", "top", "waterlogged", "false")));
    fixtures.add(fixture("minecraft:oak_slab[type=bottom]", find("minecraft:oak_slab", "type", "bottom", "waterlogged", "false")));
    fixtures.add(fixture("minecraft:oak_slab[type=top]", find("minecraft:oak_slab", "type", "top", "waterlogged", "false")));
    fixtures.add(fixture("minecraft:oak_stairs[default]", find("minecraft:oak_stairs")));
    fixtures.add(fixture("minecraft:powder_snow[dynamic]", find("minecraft:powder_snow")));
    Files.writeString(Path.of(args[1]), String.join("\n", fixtures) + "\n");
    System.out.println("version=" + SharedConstants.getCurrentVersion().name() + " states=" + rows.size() + " fixture_rows=" + fixtures.size());
  }
}
'''

def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""): digest.update(chunk)
    return digest.hexdigest()

def is_native_jar(path: pathlib.Path) -> bool:
    with zipfile.ZipFile(path) as z: names = set(z.namelist())
    return "net/minecraft/SharedConstants.class" in names and "net/minecraft/server/Bootstrap.class" in names

def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--jar", type=pathlib.Path, default=ROOT / "work/server-libs/server-26.3.jar")
    ap.add_argument("--libs-dir", type=pathlib.Path, default=ROOT / "work/server-libs")
    ap.add_argument("--output", type=pathlib.Path, default=ROOT / "component_core/data/sturdy_faces_26_3.bin")
    ap.add_argument("--fixture-output", type=pathlib.Path, default=ROOT / "component_core/data/sturdy_faces_26_3_fixture.tsv")
    ap.add_argument("--evidence-dir", type=pathlib.Path, default=ROOT / "work/sturdy_faces_26_3_evidence")
    ap.add_argument("--java", type=pathlib.Path)
    ap.add_argument("--javac", type=pathlib.Path)
    args = ap.parse_args()
    if sha256(args.jar) != JAR_SHA256: raise SystemExit("pinned server jar SHA256 mismatch")
    with zipfile.ZipFile(args.jar) as z: version = json.loads(z.read("version.json"))
    if (version.get("id"), version.get("protocol_version")) != ("26.3", PROTOCOL):
        raise SystemExit(f"unexpected jar version/protocol: {version.get('id')}/{version.get('protocol_version')}")
    java = args.java or pathlib.Path(shutil.which("java") or "")
    javac = args.javac or pathlib.Path(shutil.which("javac") or "")
    if not java.is_file() or not javac.is_file(): raise SystemExit("pass Java 25 --java and --javac")
    for tool in (java, javac):
        out = subprocess.run([str(tool), "-version"], capture_output=True, text=True, check=True)
        if not re.search(r"(?<!\d)25(?:[.+\- ]|$)", out.stderr + out.stdout): raise SystemExit("Java 25 required")
    evidence = args.evidence_dir; evidence.mkdir(parents=True, exist_ok=True)
    classes = evidence / "classes"; classes.mkdir(exist_ok=True)
    source = evidence / "NativeSturdyFaceExporter.java"; source.write_text(JAVA, encoding="utf-8")
    all_tsv = evidence / "native_sturdy_faces.tsv"
    cp_entries = [str(args.jar.resolve())]
    for lib in sorted(args.libs_dir.glob("*.jar")):
        if lib.resolve() != args.jar.resolve() and not is_native_jar(lib): cp_entries.append(str(lib.resolve()))
    cp = os.pathsep.join(cp_entries)
    compiled = subprocess.run([str(javac), "-classpath", cp, "-d", str(classes), str(source)], capture_output=True, text=True)
    (evidence / "javac.stdout.txt").write_text(compiled.stdout, encoding="utf-8")
    (evidence / "javac.stderr.txt").write_text(compiled.stderr, encoding="utf-8")
    if compiled.returncode: raise SystemExit(f"javac failed; see {evidence / 'javac.stderr.txt'}")
    run = subprocess.run([str(java), "-cp", os.pathsep.join([str(classes), cp]), "NativeSturdyFaceExporter", str(all_tsv), str(args.fixture_output)], capture_output=True, text=True)
    (evidence / "java.stdout.txt").write_text(run.stdout, encoding="utf-8")
    (evidence / "java.stderr.txt").write_text(run.stderr, encoding="utf-8")
    if run.returncode: raise SystemExit(f"Java exporter failed; see {evidence / 'java.stderr.txt'}")
    values = bytearray()
    for expected, row in enumerate(all_tsv.read_text(encoding="utf-8").splitlines()):
        cells = row.split("\t")
        if len(cells) != 2 or int(cells[0]) != expected: raise SystemExit(f"bad state row {expected}")
        value = int(cells[1])
        if value not in (0, 1, 2): raise SystemExit(f"bad support value for state {expected}")
        values.append(value)
    if len(values) != STATE_COUNT: raise SystemExit(f"state count={len(values)}")
    fnv = 0xcbf29ce484222325
    for value in values: fnv = ((fnv ^ value) * 0x100000001b3) & 0xffffffffffffffff
    header = b"SFD1" + struct.pack(">II", PROTOCOL, STATE_COUNT) + bytes.fromhex(JAR_SHA256) + struct.pack(">Q", fnv)
    args.output.parent.mkdir(parents=True, exist_ok=True); args.output.write_bytes(header + values)
    fixture_rows = args.fixture_output.read_text(encoding="utf-8").splitlines()
    if len(fixture_rows) != 8: raise SystemExit(f"fixture count={len(fixture_rows)}")
    for row in fixture_rows:
        label, state_id, props, dynamic, value = row.split("\t")
        if values[int(state_id)] != int(value) or (int(dynamic) and int(value) != 0):
            raise SystemExit(f"fixture/table mismatch: {label}")
        if label.startswith("minecraft:powder_snow") and int(dynamic) != 1: raise SystemExit("powder snow must stay Unknown")
        if label.startswith("minecraft:oak_stairs") and int(dynamic) != 0: raise SystemExit("26.3 oak stairs should be cached state-local")
    print(f"states={len(values)} unknown={values.count(0)} no={values.count(1)} yes={values.count(2)} fixtures={len(fixture_rows)}")
    return 0
if __name__ == "__main__": raise SystemExit(main())







#!/usr/bin/env python3
"""Export exact built-in 26.3 state predicates and pack the six heightmap rules.

The tiny Java helper runs Bootstrap against the pinned local server jar and
exports BlockState#getId, isAir and getFluidState().isEmpty. Python resolves the
two built-in tags (including nested and remove entries) from that same jar.
"""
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
import sys
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
JAR_SHA256 = "a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6"
STATE_COUNT = 35723
PROTOCOL = 777
EXPORTER = r'''import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
public final class NativeHeightmapStateExporter {
  public static void main(String[] a) throws Exception {
    if (a.length != 1) throw new IllegalArgumentException("usage: NativeHeightmapStateExporter <out.tsv>");
    SharedConstants.tryDetectVersion(); Bootstrap.bootStrap();
    ArrayList<String> rows = new ArrayList<>();
    for (Block b : BuiltInRegistries.BLOCK) for (BlockState s : b.getStateDefinition().getPossibleStates()) {
      rows.add(Block.getId(s)+"\t"+BuiltInRegistries.BLOCK.getKey(b)+"\t"+s.isAir()+"\t"+s.getFluidState().isEmpty());
    }
    rows.sort(Comparator.comparingInt(x -> Integer.parseInt(x.substring(0, x.indexOf('\t')))));
    if (rows.size()!=35723) throw new IllegalStateException("state count="+rows.size());
    for (int i=0;i<rows.size();i++) if (Integer.parseInt(rows.get(i).substring(0,rows.get(i).indexOf('\t')))!=i) throw new IllegalStateException("state id gap at "+i);
    Files.writeString(Path.of(a[0]),String.join("\n",rows)+"\n");
    System.out.println("version="+SharedConstants.getCurrentVersion().name()+" states="+rows.size());
  }
}
'''


def sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def is_native_server_jar(path: pathlib.Path) -> bool:
    with zipfile.ZipFile(path) as z:
        names = set(z.namelist())
    return "net/minecraft/SharedConstants.class" in names and "net/minecraft/server/Bootstrap.class" in names


def canonical_tag(value: str) -> tuple[str, str]:
    if ":" in value:
        return tuple(value.split(":", 1))
    return "minecraft", value


def resolve_tag(z: zipfile.ZipFile, tag: tuple[str, str], cache: dict, visiting: set) -> set[str]:
    if tag in cache:
        return set(cache[tag])
    if tag in visiting:
        raise ValueError(f"cyclic tag reference: {tag}")
    visiting.add(tag)
    ns, path = tag
    resource = f"data/{ns}/tags/block/{path}.json"
    try:
        obj = json.loads(z.read(resource))
    except KeyError as e:
        raise ValueError(f"missing nested built-in block tag {resource}") from e
    result: set[str] = set()
    for entry in obj.get("values", []):
        if isinstance(entry, str):
            value, required = entry, True
        else:
            value, required = entry["id"], entry.get("required", True)
        if value.startswith("#"):
            child = canonical_tag(value[1:])
            try:
                result.update(resolve_tag(z, child, cache, visiting))
            except ValueError:
                if required:
                    raise
        else:
            ns2, name = canonical_tag(value)
            result.add(f"{ns2}:{name}")
    for entry in obj.get("remove", []):
        value = entry if isinstance(entry, str) else entry["id"]
        if value.startswith("#"):
            result.difference_update(resolve_tag(z, canonical_tag(value[1:]), cache, visiting))
        else:
            ns2, name = canonical_tag(value)
            result.discard(f"{ns2}:{name}")
    visiting.remove(tag)
    cache[tag] = frozenset(result)
    return result


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--jar", type=pathlib.Path, default=ROOT / "work/server-libs/server-26.3.jar")
    ap.add_argument("--libs-dir", type=pathlib.Path, default=ROOT / "work/server-libs", help="directory of non-server runtime dependency jars")
    ap.add_argument("--block-report", type=pathlib.Path, help="optional official block census JSON for name cross-check")
    ap.add_argument("--output", type=pathlib.Path, default=ROOT / "rust_server/data/heightmap_predicates_26_3.bin")
    ap.add_argument("--java", help="Java 25 executable; defaults to JAVA_HOME/bin or PATH")
    ap.add_argument("--javac", help="javac 25 executable; defaults to JAVA_HOME/bin or PATH")
    ap.add_argument("--evidence-dir", type=pathlib.Path, required=True, help="directory for generated helper, logs, TSV and receipt")
    args = ap.parse_args()
    evidence = args.evidence_dir
    evidence.mkdir(parents=True, exist_ok=True)
    if sha256(args.jar).lower() != JAR_SHA256:
        raise SystemExit(f"pinned jar SHA256 mismatch: {sha256(args.jar)}")
    known_blocks = None
    if args.block_report:
        block_rows = json.loads(args.block_report.read_text(encoding="utf-8"))
        known_blocks = {r["block"] for r in block_rows}
        if len(known_blocks) != 1286:
            raise SystemExit(f"official block report has {len(known_blocks)} unique blocks")
    with zipfile.ZipFile(args.jar) as z:
        version = json.loads(z.read("version.json"))
        if (version.get("id"), version.get("protocol_version")) != ("26.3", PROTOCOL):
            raise SystemExit(f"unexpected jar version/protocol: {version.get('id')}/{version.get('protocol_version')}")
        block_tag = resolve_tag(z, ("minecraft", "blocks_motion_in_heightmap"), {}, set())
        no_leaves_tag = resolve_tag(z, ("minecraft", "blocks_motion_in_heightmap_no_leaves"), {}, set())
    if known_blocks is not None and (not block_tag <= known_blocks or not no_leaves_tag <= known_blocks):
        raise SystemExit("heightmap tag contains block(s) absent from official block census")

    java_home = pathlib.Path(os.environ["JAVA_HOME"]) / "bin" if os.environ.get("JAVA_HOME") else None
    java = pathlib.Path(args.java) if args.java else ((java_home / ("java.exe" if os.name == "nt" else "java")) if java_home else pathlib.Path(shutil.which("java") or ""))
    javac = pathlib.Path(args.javac) if args.javac else ((java_home / ("javac.exe" if os.name == "nt" else "javac")) if java_home else pathlib.Path(shutil.which("javac") or ""))
    if not java.is_file() or not javac.is_file():
        raise SystemExit("Java 25 java/javac not found; pass --java/--javac, set JAVA_HOME, or add tools to PATH")
    java_version = subprocess.run([str(java), "-version"], text=True, capture_output=True)
    javac_version = subprocess.run([str(javac), "-version"], text=True, capture_output=True)
    if java_version.returncode or javac_version.returncode:
        raise SystemExit(f"unable to query Java tools: java={java_version.returncode}, javac={javac_version.returncode}")
    version_text = java_version.stderr + java_version.stdout
    compiler_text = javac_version.stderr + javac_version.stdout
    if not re.search(r'(?<!\d)25(?:[.+\- ]|$)', version_text) or not re.search(r'(?<!\d)25(?:[.+\- ]|$)', compiler_text):
        raise SystemExit(f"Java 25 required; java={version_text.strip()!r}, javac={compiler_text.strip()!r}")
    class_dir = evidence / "classes"
    class_dir.mkdir(exist_ok=True)
    source = evidence / "NativeHeightmapStateExporter.java"
    tsv = evidence / "native_states.tsv"
    source.write_text(EXPORTER, encoding="utf-8")
    verified_jar = args.jar.resolve()
    dependency_jars = []
    for library in sorted(args.libs_dir.glob("*.jar")):
        if library.resolve() == verified_jar or is_native_server_jar(library):
            continue
        dependency_jars.append(str(library.resolve()))
    # Put the SHA-pinned jar first and omit every other Minecraft server jar,
    # so --jar names the classes actually bootstrapped by javac/java.
    classpath_entries = [str(verified_jar), *dependency_jars]
    cp = os.pathsep.join(classpath_entries)
    compile_argv = [str(javac), "-classpath", cp, "-d", str(class_dir), str(source)]
    comp = subprocess.run(compile_argv, text=True, capture_output=True)
    (evidence / "javac.stdout.txt").write_text(comp.stdout, encoding="utf-8")
    (evidence / "javac.stderr.txt").write_text(comp.stderr, encoding="utf-8")
    if comp.returncode:
        raise SystemExit(f"javac failed {comp.returncode}; see {evidence / 'javac.stderr.txt'}")
    run_cp = os.pathsep.join((str(class_dir), cp))
    run_argv = [str(java), "-cp", run_cp, "NativeHeightmapStateExporter", str(tsv)]
    run = subprocess.run(run_argv, text=True, capture_output=True)
    (evidence / "java.stdout.txt").write_text(run.stdout, encoding="utf-8")
    (evidence / "java.stderr.txt").write_text(run.stderr, encoding="utf-8")
    if run.returncode:
        raise SystemExit(f"java exporter failed {run.returncode}; see {evidence / 'java.stderr.txt'}")
    rows = []
    for line in tsv.read_text(encoding="utf-8").splitlines():
        state_id, block, is_air, fluid_empty = line.split("\t")
        rows.append((int(state_id), block, is_air == "true", fluid_empty == "true"))
    if len(rows) != STATE_COUNT or [r[0] for r in rows] != list(range(STATE_COUNT)):
        raise SystemExit(f"native state id sequence invalid: count={len(rows)}")
    native_blocks = {r[1] for r in rows}
    if len(native_blocks) != 1286:
        raise SystemExit(f"native Bootstrap state export has {len(native_blocks)} unique blocks, expected 1286")
    if known_blocks is None:
        known_blocks = native_blocks
    elif native_blocks != known_blocks:
        missing = sorted(native_blocks - known_blocks)[:10]
        extra = sorted(known_blocks - native_blocks)[:10]
        raise SystemExit(f"native block key mismatch; missing={missing} extra={extra}")
    flags = bytearray(STATE_COUNT)
    for i, block, is_air, fluid_empty in rows:
        if block not in known_blocks:
            raise SystemExit(f"Native state block absent from official report: {block}")
        flags[i] = ((not is_air) | (block in block_tag) << 1 |
                    (block in block_tag) << 2 | (block in no_leaves_tag) << 3 |
                    (not fluid_empty) << 4)
    payload = b"HMP1" + struct.pack(">II", PROTOCOL, STATE_COUNT) + flags
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(payload)
    receipt = {
        "version": "26.3", "protocol": PROTOCOL, "jar_sha256": sha256(args.jar),
        "jar_version_json": version, "state_count": len(rows),
        "tag_counts": {"minecraft:blocks_motion_in_heightmap": len(block_tag), "minecraft:blocks_motion_in_heightmap_no_leaves": len(no_leaves_tag)},
        "inputs": {"jar": str(args.jar), "official_block_report": str(args.block_report) if args.block_report else None, "native_unique_block_keys": len(native_blocks), "tag_resources": ["data/minecraft/tags/block/blocks_motion_in_heightmap.json", "data/minecraft/tags/block/blocks_motion_in_heightmap_no_leaves.json", "nested references recursively resolved"]},
        "exporter": {"java": str(java), "java_version": version_text.strip(), "javac": str(javac), "javac_version": compiler_text.strip(), "source": str(source), "source_sha256": sha256(source), "class_file_sha256": sha256(class_dir / "NativeHeightmapStateExporter.class"), "compile_argv": compile_argv, "compile_exit_code": comp.returncode, "run_argv": run_argv, "run_exit_code": run.returncode, "native_tsv_sha256": sha256(tsv), "classpath": {"verified_native_jar_first": str(verified_jar), "dependency_jars": dependency_jars}},
        "output": {"path": str(args.output), "sha256": sha256(args.output), "bytes": args.output.stat().st_size, "format": "HMP1 + u32be protocol + u32be state_count + one predicate bitfield per native state; bits 0=!air, 1=OCEAN_FLOOR tag, 2=MOTION_BLOCKING tag, 3=MOTION_BLOCKING_NO_LEAVES tag, 4=nonempty fluid"},
        "note": "Fixed built-in jar datapack only. Runtime datapack tag reloads/custom datapacks are outside this slice."
    }
    (evidence / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"states": len(rows), "tag_counts": receipt["tag_counts"], "output_sha256": receipt["output"]["sha256"], "receipt": str(evidence / "receipt.json")}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

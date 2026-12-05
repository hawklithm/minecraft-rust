#!/usr/bin/env python3
"""Export 26.3 Block.isPossibleToRespawnInThis for every registered state."""
import argparse
import hashlib
import os
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SHA256 = "a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6"
COUNT = 35723
JAVA = r"""
import java.nio.file.*;
import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
public class RespawnPredicateExporter {
 public static void main(String[] args) throws Exception {
  SharedConstants.tryDetectVersion(); Bootstrap.bootStrap();
  byte[] values = new byte[35723]; boolean[] seen = new boolean[values.length];
  int count = 0;
  for (Block block : BuiltInRegistries.BLOCK)
   for (BlockState state : block.getStateDefinition().getPossibleStates()) {
    int id = Block.getId(state);
    if (id < 0 || id >= values.length || seen[id]) throw new IllegalStateException("invalid state " + id);
    seen[id] = true; count++;
    values[id] = (byte)(block.isPossibleToRespawnInThis(state) ? 1 : 0);
   }
  if (count != values.length) throw new IllegalStateException("count=" + count);
  Files.write(Path.of(args[0]), values);
 }
}
"""

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--jar", type=Path, required=True)
    parser.add_argument("--libs-dir", type=Path, required=True)
    parser.add_argument("--java", required=True)
    parser.add_argument("--javac", required=True)
    parser.add_argument("--output", type=Path, default=ROOT / "rust_server/data/respawn_predicates_26_3.bin")
    args = parser.parse_args()
    jar = args.jar.resolve()
    if hashlib.sha256(jar.read_bytes()).hexdigest() != SHA256:
        raise SystemExit("server jar SHA-256 mismatch")
    libraries = [str(p.resolve()) for p in sorted(args.libs_dir.glob("*.jar"))
                 if p.resolve() != jar and not p.name.startswith("server-")]
    cp = os.pathsep.join([str(jar), *libraries])
    with tempfile.TemporaryDirectory(prefix="minecraft-respawn-export-") as tmp:
        tmp = Path(tmp)
        source = tmp / "RespawnPredicateExporter.java"
        output = tmp / "states.bin"
        source.write_text(JAVA, encoding="utf-8")
        subprocess.run([args.javac, "-cp", cp, "-d", str(tmp), str(source)], check=True)
        subprocess.run([args.java, "-cp", os.pathsep.join([str(tmp), cp]), "RespawnPredicateExporter", str(output)], check=True)
        data = output.read_bytes()
    if len(data) != COUNT or any(v not in (0, 1) for v in data):
        raise SystemExit("invalid exported states")
    args.output.write_bytes(b"RSP1" + struct.pack(">II", 777, COUNT) + data)
    print(f"wrote {len(data)} native state predicates to {args.output}")

if __name__ == "__main__":
    main()

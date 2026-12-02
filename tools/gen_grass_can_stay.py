#!/usr/bin/env python3
"""Export pinned 26.3 SpreadingSnowyBlock.canStayAlive decisions by native state id."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
JAR_SHA256 = "a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6"
PROTOCOL = 777
STATE_COUNT = 35_723


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def is_server_jar(path: pathlib.Path) -> bool:
    try:
        with zipfile.ZipFile(path) as archive:
            names = set(archive.namelist())
        return "net/minecraft/SharedConstants.class" in names
    except (OSError, zipfile.BadZipFile):
        return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--jar", type=pathlib.Path, default=ROOT / "work/server-libs/server-26.3.jar")
    parser.add_argument("--libs-dir", type=pathlib.Path, default=ROOT / "work/server-libs")
    parser.add_argument("--output", type=pathlib.Path, default=ROOT / "rust_server/data/grass_can_stay_26_3.bin")
    parser.add_argument("--evidence-dir", type=pathlib.Path, required=True)
    parser.add_argument("--java", help="Java 25 java executable")
    parser.add_argument("--javac", help="Java 25 javac executable")
    args = parser.parse_args()

    actual_sha = sha256(args.jar)
    if actual_sha != JAR_SHA256:
        raise SystemExit(f"pinned jar SHA-256 mismatch: {actual_sha}")
    with zipfile.ZipFile(args.jar) as archive:
        version = json.loads(archive.read("version.json"))
    if (version.get("id"), version.get("protocol_version")) != ("26.3", PROTOCOL):
        raise SystemExit(f"unexpected jar version/protocol: {version.get('id')}/{version.get('protocol_version')}")

    java_home = pathlib.Path(os.environ["JAVA_HOME"]) / "bin" if os.environ.get("JAVA_HOME") else None
    suffix = ".exe" if os.name == "nt" else ""
    java = pathlib.Path(args.java) if args.java else ((java_home / f"java{suffix}") if java_home else pathlib.Path(shutil.which("java") or ""))
    javac = pathlib.Path(args.javac) if args.javac else ((java_home / f"javac{suffix}") if java_home else pathlib.Path(shutil.which("javac") or ""))
    if not java.is_file() or not javac.is_file():
        raise SystemExit("Java 25 java/javac required; pass --java/--javac or set JAVA_HOME")

    evidence = args.evidence_dir
    evidence.mkdir(parents=True, exist_ok=True)
    class_dir = evidence / "classes"
    class_dir.mkdir(exist_ok=True)
    exporter = pathlib.Path(__file__).with_name("GrassCanStayExporter.java")
    shutil.copy2(exporter, evidence / exporter.name)

    dependencies = []
    for library in sorted(args.libs_dir.rglob("*.jar")):
        if library.resolve() == args.jar.resolve() or is_server_jar(library):
            continue
        dependencies.append(str(library.resolve()))
    classpath = os.pathsep.join([str(args.jar.resolve()), *dependencies])

    javac_version = subprocess.run([str(javac), "-version"], text=True, capture_output=True, check=True)
    java_version = subprocess.run([str(java), "-version"], text=True, capture_output=True, check=True)
    if "25" not in javac_version.stdout + javac_version.stderr or "25" not in java_version.stdout + java_version.stderr:
        raise SystemExit("Java 25 is required for the pinned exporter")

    compile_result = subprocess.run(
        [str(javac), "-classpath", classpath, "-d", str(class_dir), str(exporter)],
        text=True, capture_output=True,
    )
    (evidence / "javac.stdout.txt").write_text(compile_result.stdout, encoding="utf-8")
    (evidence / "javac.stderr.txt").write_text(compile_result.stderr, encoding="utf-8")
    if compile_result.returncode:
        raise SystemExit(f"javac failed with exit {compile_result.returncode}; see {evidence / 'javac.stderr.txt'}")

    runtime_classpath = os.pathsep.join([str(class_dir.resolve()), classpath])
    run_result = subprocess.run(
        [str(java), "-cp", runtime_classpath, "GrassCanStayExporter", str(args.output.resolve()), actual_sha],
        text=True, capture_output=True,
    )
    (evidence / "java.stdout.txt").write_text(run_result.stdout, encoding="utf-8")
    (evidence / "java.stderr.txt").write_text(run_result.stderr, encoding="utf-8")
    if run_result.returncode:
        raise SystemExit(f"Java oracle failed with exit {run_result.returncode}; see {evidence / 'java.stderr.txt'}")
    print(run_result.stdout, end="")
    print(f"output_sha256={sha256(args.output)} output={args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

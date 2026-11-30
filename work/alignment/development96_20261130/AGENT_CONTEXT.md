# MC30 campaign — agent context (2026-11-30)

Read this fully before coding. You are one of five parallel agents, each owning a
disjoint slice of the 253-entry Java 26.3 parity ledger.

## Product & repo
- Rust reimplementation of Minecraft Java Edition 26.3 (protocol 777, world_version 5023, data pack major 121).
- Crates (no root workspace): `component_core` (shared), `rust_server` (dedicated server), `rust_client` (client; depends on both).
- Your worktree: see your task prompt (branch `mc30/<family>`). Work ONLY there. Commit to your branch. NEVER push, NEVER merge to main, NEVER touch other worktrees/branches.

## Build & test
- Fast gate: `cargo check` in the crate you touched. Binaries: `cargo build --release` in `rust_server` and/or `rust_client`.
- Binaries land in `<crate>/target/release/` (`rust_server.exe`, `mc_client.exe`).
- Tests: `cargo test -p <crate> <filter> -- --nocapture` targeted; run the affected subset, not the whole suite blindly.
- First build in a fresh worktree is a cold dependency build (minutes) — expected.

## Authoritative references
- Ledger (READ-ONLY for you; main agent owns updates): main repo `work/alignment/development95_20261129/RE_MINECRAFT_JAVA_26_3_FULL_FEATURE_CATALOGUE_2026-11-29.json`. Your slice brief: `work/alignment/development96_20261130/agent_briefs/<yours>.json`.
- Prior acceptance receipts (read-only): `F:/Temp/mcx_java26_3_fullscope_20261129/ROOT_*.json` (~68). Check for a receipt about your feature before re-deriving.
- Vanilla reference binary: `D:/workspace/re_minecraft/server.jar` (26.3). You may run it locally in a scratch dir (`work/tmp_mc30/`, gitignored; write `eula=true`) to inspect real behavior/NBT/protocol. Decompiled sources: `work/jadx-out/` in main repo (if present).
- Registry dumps the repo already extracted: `work/registry_data/*.bin`, `work/*_full.txt`, `work/*.tsv` (many tracked).

## Hard rules
1. Evidence or it did not happen. A feature may only be proposed as IMPLEMENTED when a real entry point (server console, client run, test exercising production code, network exchange) was exercised and produced observable output recorded in a receipt. Tests that only construct structs and assert fields do NOT count unless the production path itself is the unit under test.
2. Never disable authentication/offline-mode and present it as compatibility proof. Local vanilla runs in offline mode are allowed ONLY as behavior reference and must be labeled `reference_only`.
3. Local-only: no public servers, no real accounts, no network beyond localhost and the local vanilla jar.
4. No fabricated data: if vanilla data is unavailable, mark the feature PARTIAL/MISSING with `blockers` describing repro + unblock condition. Do not silently alter generators to force-fit data.
5. Keep binaries/artifacts/worlds out of `work/alignment/development96_20261130/receipts/` — receipts are JSON/MD only. Big scratch: `work/tmp_mc30/` in your worktree (gitignored via `work/**`).
6. Do not re-run old T2/T3 chest/GUI smoke tests and do not re-verify features already marked IMPLEMENTED unless your slice explicitly includes hardening them.

## Shared-file boundaries
You must NOT edit these integration-glue files (main agent owns them):
`rust_server/src/server.rs`, `rust_server/src/main.rs`, `rust_server/src/connection.rs`,
`rust_server/src/registry_snapshot.rs`, `rust_client/src/main.rs`, `rust_client/src/lib.rs`,
`rust_client/src/game.rs` — unless your task prompt explicitly names an exception for you.
Prefer new modules wired through existing registries/tick tables/handlers. If a glue edit is unavoidable, keep it minimal, list it in your final report under "shared-file edits" with justification.

## Receipts & ledger proposals
One receipt per verified slice: `work/alignment/development96_20261130/receipts/<FAMILY>_<SLICE>_20261130.json`:
```json
{
  "family": "...", "slice": "...", "date": "2026-11-30",
  "worktree_branch": "mc30/<family>", "head": "<sha after commits>",
  "build": {"cmd": "cargo build --release ...", "result": "ok|fail", "notes": "..."},
  "verification": [{"entry_point": "...", "action": "...", "observable_output": "...", "log_ref": "path or excerpt"}],
  "proposed_updates": [{"feature_id": "...", "previous_state": "PARTIAL", "proposed_state": "IMPLEMENTED|PARTIAL|MISSING",
     "rust_evidence": "file:lines", "rationale": "...", "verification_ref": "verification[0]", "blockers": []}],
  "summary": {"implemented_added": 0, "still_partial": 0, "still_missing": 0}
}
```

## Commits
Every 2–4 related items or one verifiable slice: commit on your branch.
Message: `MC30-xx(<family>): <what>`; body lists feature IDs + receipt paths + build/test evidence.

## Final report (your last message)
Markdown:
1. Table: feature_id | state old→new | evidence file:lines | how verified (1 line).
2. Commits (branch, shas, one-line each).
3. Build/test results.
4. Blockers: repro, impact, unblock condition.
5. Shared-file edits (if any) with justification.
6. Honest numerator proposal for your slice: how many entries you claim moved to IMPLEMENTED (only evidence-backed ones).

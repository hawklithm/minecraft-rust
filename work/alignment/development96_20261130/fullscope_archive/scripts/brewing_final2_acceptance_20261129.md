# Brewing slice independent acceptance — 2026-11-29

Target: Java 26.3 / protocol 777 / DataVersion 5023.

## Evidence

- Native jars and javap reviewed, including all 279 brewing recipe records.
- Server test harness rebuilt after final source freeze.
- Final server integration filter `r045_brewing`: 5 passed, 0 failed.
- Earlier frozen core filter: 27 passed; shared container filter: 47 passed.
- Client brewing filter: 2 passed.
- Final server binary build: success.
- Final client binary build: success (`mc_client.exe`, `mc_mock_server.exe`).
- `git diff --check`: clean.
- Fresh source and executable SHA256: `brewing_final2_sha256_20261129.txt`.

## Main-agent acceptance

Accepted as a functional brewing slice with explicit gaps, not as full native parity.

Verified integration includes recipe matching, 401-tick default completion ordering, ingredient/fuel consumption and remainders, potion-slot stack limit 1, native fuel-first quick move, shared menu state, property synchronization, component round trips, break drops, checked sidecar save/load, unloaded-chunk pause, 64-block completion-event filtering, client menu data/layout/background/progress.

## Remaining gaps

- No datapack brewing-recipe reload.
- No hopper or automation integration.
- No native BREWED_POTION advancement trigger.
- Dimension-aware runtime identity/isolation remains unimplemented; the sidecar is currently a single world-level collection.
- Tick loop does not independently validate that every persisted runtime position still contains a brewing-stand block.
- GUI/four-grid acceptance is deferred until the development threshold; only CPU projection/data tests were run.
- Official account acceptance remains blocked by environment authorization.

## Scope controls

Only local isolated temporary save fixtures were used. No public server, real save, authentication bypass, or push. Logs, documents, media, snapshots and temporary caches are not commit contents.

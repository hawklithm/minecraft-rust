# fullscope archive (preserved 2026-11-30)

Source: `F:/Temp/mcx_java26_3_fullscope_20261129` (657 MB total on F:, logs excluded).

Preserved here:
- `receipts/` — all 179 top-level JSON acceptance/contract receipts (5.5 MB), including the 68 `ROOT_*.json` campaign receipts referenced by MC30-00.
- `scripts/` — 17 rebuildable python/ps1/patch scripts.
- `../baseline_catalogue_snapshot.json` — byte copy of the 253-entry ledger at campaign start.

Not preserved (regenerable or bulky): 469 build/smoke logs, class/java/rs intermediates. Logs can be re-derived by re-running the scripts against server.jar.

Secrets scan: keyword scan flagged 15 files; manual review of matches shows only technical descriptions (e.g., challenge/response shared-secret derivation, Cocoa NSTokenField API names, PKCS1 v1.5 byte-layout notes). No credentials, tokens or personal data found.

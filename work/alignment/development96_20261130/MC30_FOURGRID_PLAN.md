# MC30-05 four-grid comparison plan (prepared 2026-11-30, execute ONLY after gate)

Gate: ledger >= 248/253 IMPLEMENTED and all key chains pass (single-player chain, save/cold-reopen,
Nether/End transit, playable loops, client menus). Do NOT run the grid before the gate.

## Frozen artifacts
- Vanilla reference: `server.jar` (repo root) = 26.3, protocol 777, world_version 5023.
- Vanilla client runtime (local, authorized): `work/client-26.3.jar` + libs in `work/mc-client-libs/`,
  game dir `work/mc-client-run/` (options.txt present). Capture helpers: `work/capture_vanilla_join_e398.ps1`,
  `work/capture_window_e398.ps1`, `work/capture_window_printwindow.ps1` (fullscope_archive/scripts has copies).
- Replica builds: freeze exact commit SHAs of main + the five `mc30/*` branches at merge time; record
  `cargo build --release` artifact hashes into the grid report.

## Quadrants (same seed, same controlled script per case)
| # | client | server | notes |
|---|--------|--------|-------|
| Q1 | vanilla 26.3 | vanilla 26.3 | reference baseline |
| Q2 | vanilla 26.3 | rust_server | replica server fidelity |
| Q3 | rust mc_client | vanilla 26.3 | KEY QUADRANT: replica client behavior on authoritative server; record rendering/interaction deltas |
| Q4 | rust mc_client | rust_server | full replica loop |

Auth: local standalone instances only. Vanilla server started offline (`-o false` equivalent: set
`online-mode=false`) is a *test condition*, NEVER presented as compatibility proof — results from offline
mode are reported under `reference_only` and cannot satisfy the compatibility claim. The compatibility
claim may only cite protocol-level behavior observed with normal, authorized connections; if a licensed
account/online auth cannot be used locally, that stays a listed blocker.

## Controlled cases (each run in all four quadrants, fixed seed 42 unless case says otherwise)
1. Handshake/login: record protocol version negotiation, compression threshold, login success/failure, timeout behavior.
2. Join + world view: chunks received, spawn position, first-render screenshots.
3. Movement: walk 32 blocks + sprint + jump; compare server-side position tracking (Q2/Q4 logs) and client rendering.
4. Block place/break: place stone, break dirt; compare block-update echoes and persistence after save+reload.
5. Inventory: give item via hotbar, move within inventory, compare container sync.
6. Chat + command: send chat, run /time set day; compare echo, permission errors, world state change.
7. Save/reconnect: disconnect, reconnect, compare player position + inventory + world diffs.
8. Error paths: wrong-protocol connect, bad handshake, mid-session server stop; compare client-visible errors.

## Per-quadrant record
- Version/build fingerprints, login trace, per-case PASS/DELTA/FAIL with evidence (log excerpts, screenshots, world diffs).
- Deltas in Q3 are the priority deliverable: enumerate exactly what the replica client renders/does differently on a real server.

## Report
- Feature numerator/denominator first (from apply_receipts.py APPLY_REPORT.json), then grid table,
  then Q3 delta list, then blockers. Update COVERAGE_MATRIX.md blockers column.

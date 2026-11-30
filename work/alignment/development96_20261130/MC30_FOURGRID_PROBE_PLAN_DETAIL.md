# MC30-05 four-grid probe detail (prepared 2026-11-30, not executed)

Gate: ledger >= 248/253 IMPLEMENTED and all key chains pass. Current ledger is 59/253, so no quadrant run is authorized.

## Freeze before execution
- Freeze main and all `mc30/*` branch SHAs; record release-binary hashes for `rust_server.exe` and `mc_client.exe`.
- Record hashes of `server.jar` and `work/client-26.3.jar`; fixed seed 42; one copied world directory per quadrant, never shared.
- Java 25: `E:\tools\jdk-25\bin\java.exe` (do not change PATH/JAVA_HOME).

## Missing prerequisite
- `work/mc-client-libs/` has no jars. Need official client runtime: server-bundled libraries plus LWJGL 3.4.3 full set with `lwjgl-sdl`, ICU4J, text2speech, blocklist, natives and matching asset index.
- E398 preserved `E:\Temp\e398_t2_client_2026-11-25\launch_args.txt` (74 classpath entries, assetIndex 34) but its runtime directory is gone; libraries/assets/natives must be rederived. Reconcile assetIndex 34 with older scripts mentioning 26 before trusting them.
- Lawful online auth/session is absent. Placeholder UUID/token and `online-mode=false` produce `reference_only` results only; they cannot prove formal compatibility.

## Launch recipes (after gate and runtime restoration)
### Q1 — vanilla client / vanilla server
- `powershell -NoProfile -ExecutionPolicy Bypass -File work\capture_vanilla_join_e398.ps1 -RunSeconds 75 -ListenPort 25968 -VanillaPort 25965 -Suffix q1`

### Q2 — vanilla client / rust_server
- Start frozen `rust_server` on game port 25765.
- `python work\t2_trace_proxy.py --listen-port 25968 --server-port 25765 --trace <q2.jsonl>`
- `powershell -NoProfile -ExecutionPolicy Bypass -File work\run_t2_official_client.ps1 -ServerPort 25968 -RunSeconds 120 -EvidenceSuffix q2`

### Q3 — rust client / vanilla server (key quadrant)
From `work/test-run/e398_iso_20261125`:
- `$libs=(Get-ChildItem ..\..\server-libs\*.jar | ? Name -ne 'server-26.3.jar' | % FullName) -join ';'`
- `& E:\tools\jdk-25\bin\java.exe -Xms512M -Xmx1024M -cp "..\..\server-libs\server-26.3.jar;$libs" net.minecraft.server.Main nogui`
From repository root:
- Protocol precheck: `rust_client/target/release/mc_client.exe --play --frames 120 127.0.0.1 25965 Q3Probe` with `MC_SHOT=<q3.png>`
- Protocol-only PASS is insufficient; capture windowed GUI deltas, screenshots, logs and server authority for interaction cases.

### Q4 — rust client / rust_server
- Start frozen `rust_server` on game port 25765.
- `MC_SHOT=<q4.png> rust_client/target/release/mc_client.exe --play --frames 120 127.0.0.1 25765 Q4Probe`

Use distinct ports/worlds and confirm no stale listener before each run.

## Controlled cases
1. Handshake/login — `test_client.py`, `test_client_26.py`, `MC_PACKET_TRACE`, `t2_trace_proxy.py`, `packet_trace.py`.
2. Join/world view — `test_client_26.py`; `mc_client --render|--play --frames`; screenshots.
3. Movement W 32 / sprint / jump — manual GUI; no hold-duration API in current harness, so short pulses are not proof.
4. Block place/break — `test_s1_interaction.py` / `test_held_item.py` automated mainly for Q2/Q4; manual for vanilla-side quadrants.
5. Inventory/container — `test_inventory.py` / `test_containers.py` automated mainly for Q2/Q4.
6. Chat/command — RCON `/time set day` can be automated; visible chat and permission errors need manual GUI.
7. Save/reconnect — `test_anvil_persistence.py` / `test_playerdata.py`; visible state needs manual check.
8. Error paths — wrong protocol/bad handshake/timeouts via `test_client.py` + `mcpackets.py` / `rcon_client.py`; client-visible UI needs manual capture.

## Stop conditions
- Gate unmet; missing client runtime/assets/natives; wrong protocol/version; unexpected disconnect; absent window; input-focus uncertainty; unrecorded authority; stale world/port; offline-only evidence presented as compatibility.

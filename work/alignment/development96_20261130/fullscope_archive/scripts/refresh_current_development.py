raise SystemExit('Historical updater superseded after 3547a19bc: current feature slices and checkpoint are canonical; update acceptance receipts then run merge_catalogue.py. Do not restore pre-Potion/audio scopes.')
import json, subprocess
from pathlib import Path

base = Path('F:/Temp/mcx_java26_3_fullscope_20261129')
repo = Path('D:/workspace/re_minecraft')
out = repo / 'work/alignment/development95_20261129'

def read(name):
    return json.loads((base / name).read_text(encoding='utf-8'))

def write(name, document):
    (base / name).write_text(json.dumps(document, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')

updates = {
    'server.keepalive': ('6e375fa4f', 'ROOT_KEEPALIVE_ACCEPTANCE.json', 'Dedicated configuration/play challenge/response, exact BE long, 15s timeout, monotonic RTT smoothing, phase reset and 601-global-tick latency-only broadcast are wired. Integrated singleplayer-owner identity and closed-listener grace remain open; no GUI idle/disconnect parity claim.'),
    'client.survival_status_hud': ('b7b856dad', 'ROOT_SURVIVAL_HUD_ACCEPTANCE.json', 'Authoritative health, hunger, saturation, air, armor and respawn-mask lifecycle reach HUD. Native multi-row hearts, absorption, hurt blink and visual parity remain open.'),
    'server.effects': ('64e4681ba+11fe114c5', 'ROOT_PLAYER_EFFECT_CONSUMER_ACCEPTANCE.json', 'Native active-effect state plus player regeneration, poison, wither, hunger, instant health/damage and saturation reach World tick consumers. Pairing and self-entry replay are wired. Mob consumers, PotionContents, other effects, full attribute instances and client presentation remain open.'),
    'server.item_use': ('a70283c8c+bba2d13b7', 'ROOT_ACTIVE_EFFECTS_ACCEPTANCE.json', 'Both-hand timed/instant consumption now reaches active effects. PotionContents listener, effect variants, sounds, teleport, statistics and UseRemainder remain open.'),
    'world.physics.entity_travel': ('6e9cda14f+6de964222+c4b50c11e', 'ROOT_SERVER_ABILITIES_ACCEPTANCE.json', 'Client creative/spectator flight and server seven-field abilities, request permissions, mode/NBT/respawn lifecycle and loaded walking-speed base are connected. Special block friction, crawl, full movement authority/contacts and sprint modifier lifecycle remain open.'),
    'client.death_and_respawn': ('dbdf50f7f', 'ROOT_CLIENT_RESPAWN_MODE_ACCEPTANCE.json', 'Login and Respawn share Native CommonPlayerSpawnInfo parsing; Respawn embedded GameMode rebuilds fresh abilities before later CB65, with exact body checks and corrected synthetic/mock fixtures. Full dimension/world/player replacement, death flow and GUI parity remain open.'),
    'world.physics.player_movement_authority': ('11fe114c5', 'ROOT_MOVEMENT_SESSION_ACCEPTANCE.json', 'Checked numeric movement input, loaded/death/respawn gates, per-client-tick position guard, latest teleport target/ack/resend and skip-MAX ID wrap. Full movement collision/speed solver, ack-reported position admission, vehicle authority and random teleport producer remain open.'),
}
for domain in ('client', 'server', 'world'):
    name = domain + '_features.json'
    document = read(name)
    for row in document['features']:
        if row['feature_id'] in updates:
            commit, evidence, scope = updates[row['feature_id']]
            row['implementation_state'] = 'PARTIAL'
            row['basic_unit_state'] = 'PARTIAL'
            row.setdefault('basic_unit_evidence', [])
            if evidence not in row['basic_unit_evidence']:
                row['basic_unit_evidence'].append(evidence)
            row['latest_development_slice'] = dict(commit=commit, scope=scope, acceptance='Changed-behavior basic CPU tests only; no full functional or visual parity claim.')
    write(name, document)

checkpoint = read('ROOT_DEVELOPMENT_CHECKPOINT_20261129.json')
checkpoint['head'] = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=repo, text=True).strip()
for commit, feature, evidence in (
    ('b7b856dad', 'Authoritative survival HUD inputs and lifecycle', 'ROOT_SURVIVAL_HUD_ACCEPTANCE.json'),
    ('7bf6e3f03', 'Native raw registry references and translatable disconnect', 'ROOT_SHARED_WIRE_ACCEPTANCE.json'),
    ('4067b6b6a', 'Checked movement input before mutation; disconnect cleanup', 'ROOT_MOVEMENT_INPUT_ACCEPTANCE.json'),
    ('bba2d13b7', 'Consumed active-effect state, expiry and persistence', 'ROOT_ACTIVE_EFFECTS_ACCEPTANCE.json'),
    ('c4b50c11e', 'Client authoritative movement attribute consumers', 'ROOT_CLIENT_MOVEMENT_ATTRIBUTES_ACCEPTANCE.json'),
    ('11fe114c5', 'Native loaded/tick and teleport session lifecycle; effect replay', 'ROOT_MOVEMENT_SESSION_ACCEPTANCE.json'),
    ('64e4681ba', 'Native player status effect gameplay consumers', 'ROOT_PLAYER_EFFECT_CONSUMER_ACCEPTANCE.json'),
    ('6de964222', 'Client creative/spectator flight mechanics and ability mode lifecycle', 'ROOT_CLIENT_FLIGHT_ACCEPTANCE.json'),
    ('f719056ab', 'Native statistic type/value registry ID and count wire codec', 'ROOT_AWARD_STATS_WIRE_ACCEPTANCE.json'),
    ('dbdf50f7f', 'Native shared Login/Respawn decoder and immediate embedded-mode abilities', 'ROOT_CLIENT_RESPAWN_MODE_ACCEPTANCE.json'),
    ('b99693b7a', 'Server raw dimension holder and optional previous-mode spawn encoding', 'ROOT_SERVER_SPAWN_CODEC_ACCEPTANCE.json'),
    ('6e9cda14f', 'Stateful server abilities, persistence, mode/respawn and actual flight request consumer', 'ROOT_SERVER_ABILITIES_ACCEPTANCE.json'),
    ('6e375fa4f', 'Native dedicated KeepAlive lifecycle and actual player latency consumers', 'ROOT_KEEPALIVE_ACCEPTANCE.json'),
    ('dbdf50f7f', 'Native shared spawn codec and embedded client respawn mode', 'ROOT_CLIENT_RESPAWN_MODE_ACCEPTANCE.json'),
):
    if not any(x['commit'] == commit for x in checkpoint['local_completed_slices']):
        checkpoint['local_completed_slices'].append(dict(commit=commit, feature=feature, evidence=evidence))
checkpoint['active_agents'] = {
    'client_scope_catalogue': 'Implement real client sound-event decode/resource resolution/playback backend and actual consumers; client sources/manifest/lock.',
    'movement_admission': 'Native login acknowledgement/body validation and capacity/duplicate admission call-order design; connection/session/server.',
    'consumable_effects': 'Real PotionContents consume listener, base/custom effects and Native instant/tick ordering; consume sound next.'
}
checkpoint['integration_contract']['effect_packets'] = 'Committed API and real pairing/self-entry callers in 11fe114c5; full effect behavior still partial.'
checkpoint['integration_contract']['teleport'] = 'Initial/respawn share real session state. Random producer is missing; unused mailbox removed. Future Core target is absolute plus KeepCurrent rotation; connection owns Relative DELTA|ROTATION flag translation, latest ID, target, ack and resend.'
write('ROOT_DEVELOPMENT_CHECKPOINT_20261129.json', checkpoint)
out.mkdir(parents=True, exist_ok=True)
(out / 'ROOT_DEVELOPMENT_CHECKPOINT_20261129.json').write_bytes((base / 'ROOT_DEVELOPMENT_CHECKPOINT_20261129.json').read_bytes())
print(json.dumps(dict(head=checkpoint['head'], updated_feature_rows=len(updates), completion_percentage=None)))

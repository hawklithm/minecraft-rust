//! Headless diagnostic using the same network worker and inventory as the GUI.
use mc_client::{client::LiveClient, game::GameSession, physics::Vec3, world::World};
use std::sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}};
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args[1].parse().unwrap();
    let (result, live) = LiveClient::connect("127.0.0.1", port, "E234Patch", false).await;
    assert!(result.finish_configuration, "connection did not enter play");
    let mut world = World::new();
    for payload in &result.chunk_payloads {
        world.insert_chunk(mc_client::world::decode_level_chunk_with_light(payload));
    }
    let session = GameSession::new(world, Vec3::new(8.5, 80.0, 8.5));
    session.set_initial_player_state(result.game_mode, result.player_abilities);
    let stop = Arc::new(AtomicBool::new(false));
    let packets = Arc::new(AtomicU64::new(0));
    let worker = mc_client::game::spawn_net_thread(
        live.expect("missing live socket"), session.net_state(), session.world.clone(), session.world_dirty.clone(),
        session.entities.clone(), session.entities_dirty.clone(), session.inventory.clone(), session.mining.clone(),
        session.chat.clone(), session.player_mode.clone(), stop.clone(), packets.clone(), Arc::new(AtomicU64::new(0)),
    );
    println!("{}", serde_json::json!({"event":"connected","name":"E234Patch"}));
    let started = Instant::now();
    let mut previous = String::new();
    let seconds = std::env::var("MC_COMPONENT_PROBE_SECONDS").ok()
        .and_then(|value| value.parse::<u64>().ok()).unwrap_or(40).clamp(5, 120);
    while started.elapsed() < Duration::from_secs(seconds) && !stop.load(Ordering::Relaxed) {
        {
            let inventory = session.inventory.lock().unwrap();
            let fingerprint = format!("{:?}", *inventory);
            if fingerprint != previous {
                previous = fingerprint;
                let slots: Vec<_> = inventory.player.iter().enumerate().filter_map(|(slot, stack)| {
                    stack.as_ref().map(|s| serde_json::json!({"slot":slot,"item":s.item,"count":s.count,"damage":s.damage,
                        "added":s.patch.added.keys().collect::<Vec<_>>(),"removed":s.patch.removed,
                        "values":format!("{:?}",s.patch.added)}))
                }).collect();
                println!("{}", serde_json::json!({"event":"inventory","slots":slots,
                    "content_packets":inventory.content_packets,"slot_packets":inventory.slot_packets,
                    "cursor_packets":inventory.cursor_packets,"player_inventory_packets":inventory.player_inventory_packets,
                    "player_carried": inventory.player_carried.as_ref().map(|s| serde_json::json!({"item":s.item,"count":s.count,"values":format!("{:?}",s.patch)})),
                    "player_state_id":inventory.player_state_id}));
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stop.store(true, Ordering::Release);
    worker.join().unwrap();
    println!("{}",serde_json::json!({"event":"closed","packets":packets.load(Ordering::Relaxed)}));
}

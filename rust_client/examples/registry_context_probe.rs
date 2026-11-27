//! Real configuration -> LiveClient -> GUI inventory worker metadata probe.
use mc_client::{client::LiveClient, game::GameSession, physics::Vec3, world::World};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
#[tokio::main]
async fn main() {
    let args: Vec<_> = std::env::args().collect();
    let port = args[1].parse().unwrap();
    let name = &args[2];
    let expected: u32 = args[3].parse().unwrap();
    let (result, live) = LiveClient::connect("127.0.0.1", port, name, false).await;
    if !result.finish_configuration || live.is_none() {
        println!(
            "{}",
            serde_json::json!({"passed":false,"finish":result.finish_configuration,"error":result.configuration_error})
        );
        std::process::exit(1);
    }
    let live = live.unwrap();
    let context = live.registry_context();
    assert!(Arc::ptr_eq(&context, &result.registry_context));
    let id = context.id_by_registry("minecraft:enchantment", "minecraft:sharpness");
    assert_eq!(id, Some(expected));
    assert_eq!(context.registry_keys().count(), 32);
    let mut world = World::new();
    for payload in &result.chunk_payloads {
        world.insert_chunk(mc_client::world::decode_level_chunk_with_light(payload));
    }
    let session = GameSession::new(world, Vec3::new(8.5, 80.0, 8.5));
    session.set_initial_player_state(result.game_mode, result.player_abilities);
    let stop = Arc::new(AtomicBool::new(false));
    let worker = mc_client::game::spawn_net_thread(
        live,
        session.net_state(),
        session.world.clone(),
        session.world_dirty.clone(),
        session.entities.clone(),
        session.entities_dirty.clone(),
        session.inventory.clone(),
        session.mining.clone(),
        session.chat.clone(),
        session.player_mode.clone(),
        stop.clone(),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
    );
    assert!(Arc::ptr_eq(
        &session.inventory.lock().unwrap().registry_context,
        &context
    ));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    stop.store(true, Ordering::Release);
    worker.join().unwrap();
    println!(
        "{}",
        serde_json::json!({"passed":true,"name":name,"sharpness_id":id,"registries":context.registry_keys().count(),"configuration_packets":result.configuration_packets,"shared_with_live_and_inventory":true,"registry_packet_crc32c":result.registry_packet_crc32c,"tag_packet_crc32c":result.tag_packet_crc32c})
    );
}

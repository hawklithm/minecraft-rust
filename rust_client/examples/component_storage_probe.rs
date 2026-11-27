//! Real server disk restore -> configuration -> GUI inventory worker (no window).
use mc_client::{client::LiveClient,game::GameSession,physics::Vec3,world::World};
use std::sync::{Arc,atomic::{AtomicBool,AtomicU64,Ordering}};
use std::time::{Duration,Instant};
#[tokio::main]
async fn main(){
    let args:Vec<_>=std::env::args().collect();let port=args[1].parse().unwrap();let name=&args[2];let expected:Vec<serde_json::Value>=serde_json::from_str(&std::fs::read_to_string(&args[3]).unwrap()).unwrap();
    let(result,live)=LiveClient::connect("127.0.0.1",port,name,false).await;
    if !result.finish_configuration||live.is_none(){println!("{}",serde_json::json!({"passed":false,"error":result.configuration_error,"finish":result.finish_configuration}));std::process::exit(1);}
    let live=live.unwrap();let context=live.registry_context();let mut world=World::new();for payload in &result.chunk_payloads{world.insert_chunk(mc_client::world::decode_level_chunk_with_light(payload));}
    let session=GameSession::new(world,Vec3::new(8.5,80.0,8.5));session.set_initial_player_state(result.game_mode,result.player_abilities);let stop=Arc::new(AtomicBool::new(false));let packets=Arc::new(AtomicU64::new(0));let worker=mc_client::game::spawn_net_thread(live,session.net_state(),session.world.clone(),session.world_dirty.clone(),session.entities.clone(),session.entities_dirty.clone(),session.inventory.clone(),session.mining.clone(),session.chat.clone(),session.player_mode.clone(),stop.clone(),packets.clone(),Arc::new(AtomicU64::new(0)));
    let started=Instant::now();while session.inventory.lock().unwrap().content_packets==0&&started.elapsed()<Duration::from_secs(10)&&!stop.load(Ordering::Acquire){tokio::time::sleep(Duration::from_millis(10)).await;}
    stop.store(true,Ordering::Release);worker.join().unwrap();let inventory=session.inventory.lock().unwrap();assert!(inventory.content_packets>0,"no actual contents packet");assert!(Arc::ptr_eq(&inventory.registry_context,&context));let mut checked=Vec::new();
    for(slot,row)in expected.iter().enumerate(){let menu_slot=if slot<9{slot+36}else{slot};let stack=inventory.player[menu_slot].as_ref().unwrap_or_else(||panic!("missing {} at {menu_slot}",row["name"]));let mut actual=Vec::new();component_core::write_stack(&mut actual,&component_core::WireStack{item:Some(stack.item),count:stack.count,patch:stack.patch.as_ref().clone()});let hex=row["wire"].as_str().unwrap();let expected=(0..hex.len()).step_by(2).map(|i|u8::from_str_radix(&hex[i..i+2],16).unwrap()).collect::<Vec<_>>();let mut off=0;let expected=component_core::read_stack(&expected,&mut off,1658).unwrap();let mut off=0;let decoded=component_core::read_stack(&actual,&mut off,1658).unwrap();assert_eq!(off,actual.len());assert_eq!(decoded,expected,"{}",row["name"]);checked.push(row["name"].clone());}
    println!("{}",serde_json::json!({"passed":true,"name":name,"native_cases":checked,"content_packets":inventory.content_packets,"packets":packets.load(Ordering::Acquire),"same_context":true}));
}

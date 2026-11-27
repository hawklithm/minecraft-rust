//! Real full-registry login -> normal GUI worker -> runtime potion-layer colors.
use mc_client::{client::LiveClient,game::GameSession,physics::Vec3,renderer::{hud::HudState,item_icons,item_tints},world::World};
use std::sync::{Arc,atomic::{AtomicBool,AtomicU64,Ordering}};

#[tokio::main]
async fn main(){
    let args:Vec<_>=std::env::args().collect();let port=args[1].parse().unwrap();let name=&args[2];
    let expected:serde_json::Value=serde_json::from_slice(&std::fs::read(&args[3]).unwrap()).unwrap();
    let(result,live)=LiveClient::connect("127.0.0.1",port,name,false).await;
    assert!(result.finish_configuration,"configuration failed: {:?}",result.configuration_error);
    let live=live.expect("no live play session");let context=live.registry_context();assert_eq!(context.registry_keys().count(),32);
    let mut world=World::new();for payload in &result.chunk_payloads{world.insert_chunk(mc_client::world::decode_level_chunk_with_light(payload));}
    let session=GameSession::new(world,Vec3::new(8.5,80.0,8.5));session.set_initial_player_state(result.game_mode,result.player_abilities);let stop=Arc::new(AtomicBool::new(false));
    let worker=mc_client::game::spawn_net_thread(live,session.net_state(),session.world.clone(),session.world_dirty.clone(),session.entities.clone(),session.entities_dirty.clone(),session.inventory.clone(),session.mining.clone(),session.chat.clone(),session.player_mode.clone(),stop.clone(),Arc::new(AtomicU64::new(0)),Arc::new(AtomicU64::new(0)));
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
    let projected=loop{
        let snapshot={let inv=session.inventory.lock().unwrap();assert!(Arc::ptr_eq(&context,&inv.registry_context));let(hotbar,_,_,_)=HudState::inventory_projection(&inv);if hotbar.len()==9&&hotbar.iter().all(Option::is_some){Some((hotbar,(0..9).map(|i|inv.hotbar(i).unwrap().patch).collect::<Vec<_>>()))}else{None}};
        if let Some(snapshot)=snapshot{break snapshot;}
        assert!(std::time::Instant::now()<deadline,"nine real inventory stacks never arrived");tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    stop.store(true,Ordering::Release);worker.join().unwrap();let(stacks,patches)=projected;let mut rows=Vec::new();let mut passed=true;
    for(index,gold)in expected.as_array().unwrap().iter().enumerate(){
        let stack=stacks[index].as_ref().unwrap();let color=item_tints::potion_color(stack,gold["default"].as_u64().unwrap()as u32);let(rects,colors)=item_icons::global().stack_icon(stack);let shared=Arc::ptr_eq(&stack.patch,&patches[index]);
        let matched=gold["slot"].as_u64()==Some(index as u64)&&Some(stack.item as u64)==gold["item"].as_u64()&&Some(stack.count as u64)==gold["count"].as_u64()&&color.map(u64::from)==gold["argb"].as_u64()&&rects.len()==2&&colors[0]==color.unwrap()&&colors[1]==0xffff_ffff&&shared;
        passed&=matched;rows.push(serde_json::json!({"slot":index,"case":gold["name"],"item":stack.item,"count":stack.count,"runtime_color":color,"layers":rects.len(),"layer_colors":[colors[0],colors[1]],"same_patch_arc_as_inventory":shared,"matched":matched}));
    }
    let report=serde_json::json!({"passed":passed,"registries":context.registry_keys().count(),"native_cases":rows.len(),"uses_normal_gui_inventory_worker":true,"items":rows});std::fs::write(&args[4],serde_json::to_vec_pretty(&report).unwrap()).unwrap();println!("{report}");assert!(passed,"live projected potion color metadata differed from native");
}

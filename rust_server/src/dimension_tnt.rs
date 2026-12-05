//! End-owned primed TNT. Motion uses the existing simplified full-block model.
use crate::storage::DimensionKey;
use crate::world_set::WorldSet;

/// Handle an admitted player use on End TNT. The caller sends corrections and
/// synchronizes inventory after this returns.
pub(crate) fn try_end_tnt_use(world:&mut WorldSet,key:u64,hit:crate::block_interaction::BlockHit) -> bool {
    if world.player_dimension(key)!=DimensionKey::TheEnd || world.end_block(hit.pos)!=crate::worldgen::block_id("tnt") { return false; }
    let Some(inv)=world.inventories.get(&key) else { return false };
    let slot=match hit.hand { 0=>inv.selected(), 1=>crate::inventory::SLOT_OFFHAND, _=>return false };
    let held=inv.slot(slot);
    let item=held.item.and_then(|id|crate::items::item_registry().name_of(id as usize));
    if held.count==0 || !matches!(item,Some("flint_and_steel" | "fire_charge")) { return false; }
    let mode=world.player_vitals(key).unwrap_or_default().game_mode;
    if matches!(mode,crate::vitals::GameMode::Spectator | crate::vitals::GameMode::Adventure)
        || matches!(world.game_rules.get("minecraft:tnt_explodes"),Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false))))
        || (hit.pos.0 as f64+0.5).abs()>30_000_000.0 || (hit.pos.2 as f64+0.5).abs()>30_000_000.0 { return true; }
    let lights=crate::connection::snapshot_dimension_light(world,DimensionKey::TheEnd,[(hit.pos.0>>4,hit.pos.2>>4)]);
    if let Err(error)=world.set_end_block(hit.pos,crate::worldgen::AIR) { eprintln!("End TNT ignition failed: {error}"); }
    if world.end_block(hit.pos)!=Some(crate::worldgen::AIR) { return true; }
    let owner=world.player_entity_ids.get(&key).copied();
    if !world.spawn_primed_tnt_in_dimension(hit.pos,owner,80,true,DimensionKey::TheEnd) { return true; }
    world.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
        crate::block_interaction::encode_block_update(hit.pos,crate::worldgen::AIR),hit.pos,DimensionKey::TheEnd);
    crate::connection::broadcast_dimension_light_changes(world,DimensionKey::TheEnd,lights);
    if mode!=crate::vitals::GameMode::Creative {
        if item==Some("flint_and_steel") { world.hurt_hand_tool(key,hit.hand,1); }
        else { world.consume_hand_item(key,hit.hand); }
        crate::connection::queue_player_hands_equipment_update(world.legacy_overworld_mut(),key);
    }
    true
}

pub(crate) fn tick_end_tnt(world:&mut WorldSet) {
    let ids:Vec<_>=world.primed_tnt.iter().filter_map(|(&id,tnt)|
        (tnt.dimension==DimensionKey::TheEnd).then_some(id)).collect();
    for id in ids {
        let Some(mut tnt)=world.primed_tnt.get(&id).cloned() else { continue };
        let cell=(tnt.pos.0.floor() as i32,tnt.pos.1.floor() as i32,tnt.pos.2.floor() as i32);
        if world.end_block(cell).is_none() { continue; }
        tnt.velocity.1-=0.04;
        let mut next=(tnt.pos.0+tnt.velocity.0,tnt.pos.1+tnt.velocity.1,tnt.pos.2+tnt.velocity.2);
        let target=(next.0.floor() as i32,next.1.floor() as i32,next.2.floor() as i32);
        let Some(block)=world.end_block(target) else { continue };
        let grounded=tnt.velocity.1<0.0 && crate::worldgen::is_solid(block);
        if grounded { next.1=next.1.floor()+1.0; tnt.velocity.1*=-0.5; tnt.velocity.0*=0.7; tnt.velocity.2*=0.7; }
        tnt.pos=next; tnt.velocity=(tnt.velocity.0*0.98,tnt.velocity.1*0.98,tnt.velocity.2*0.98);
        tnt.fuse-=1;
        if tnt.fuse<=0 {
            if !matches!(world.game_rules.get("minecraft:tnt_explodes"),Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false)))) {
                let center=(tnt.pos.0,tnt.pos.1+0.06125,tnt.pos.2);
                if let Err(error)=crate::dimension_blast::explode_end_tnt(world,center,id,tnt.owner) {
                    eprintln!("End TNT explosion failed for {id}: {error}"); continue;
                }
            }
            world.primed_tnt.remove(&id); world.primed_tnt_dirty=true;
            let viewers=world.entity_seen_by.remove(&id).unwrap_or_default();
            let mut payload=Vec::new(); crate::protocol::write_varint(&mut payload,1); crate::protocol::write_varint(&mut payload,id);
            for key in viewers { world.send_to(key,crate::game_packets_data::CB_REMOVE_ENTITIES,payload.clone()); }
        } else {
            world.primed_tnt.insert(id,tnt.clone()); world.primed_tnt_dirty=true;
            let position=crate::core::Vec3::new(tnt.pos.0,tnt.pos.1,tnt.pos.2);
            let velocity=crate::core::Vec3::new(tnt.velocity.0,tnt.velocity.1,tnt.velocity.2);
            let payload=crate::entity_sync::encode_teleport_entity(id,&position,&velocity,0.0,0.0,0,grounded);
            world.broadcast_entity_except_in_dimension(crate::game_packets_data::CB_TELEPORT_ENTITY,payload,tnt.pos,160.0,None,DimensionKey::TheEnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::DimensionKey::{Overworld,TheEnd};
    use crate::world_set::EndChunkRequest;

    #[test]
    fn end_tnt_player_use_consumes_correct_hand_and_respects_modes_and_rule() {
        let root=std::env::temp_dir().join(format!("end_tnt_use_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(job)=world.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        world.publish_end_chunk_if_missing(job.generate()).unwrap();
        let pos=(8,100,8); let tnt=crate::worldgen::block_id("tnt").unwrap();
        for (key,dimension) in [(1,TheEnd),(2,Overworld)] {
            world.set_player_pos(key,(8.5,100.0,6.5)); world.test_set_player_dimension(key,dimension);
            world.join_vitals(key); world.join_inventory(key); world.register_broadcast_listener(key);
            world.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        world.player_entity_ids.insert(1,19);
        let flint=crate::items::item_registry().id_of("flint_and_steel").unwrap() as u32;
        let charge=crate::items::item_registry().id_of("fire_charge").unwrap() as u32;
        let hit=crate::block_interaction::BlockHit { hand:0,pos,direction:2,click:(0.5,0.5,0.0),inside:false,world_border_hit:false,sequence:1 };
        world.set_end_block(pos,tnt).unwrap();
        world.inventories.get_mut(&1).unwrap().set_slot(0,crate::inventory::Stack::of(flint,1));
        assert!(try_end_tnt_use(&mut world,1,hit));
        assert_eq!(world.end_block(pos),Some(crate::worldgen::AIR));
        assert_eq!(world.inventories[&1].slot(0).damage(),1);
        assert!(world.primed_tnt.values().any(|entity|entity.dimension==TheEnd && entity.owner==Some(19) && entity.fuse==80));
        assert!(world.take_broadcast(1).iter().any(|(id,_)|*id==crate::game_packets_data::CB_ADD_ENTITY));
        assert!(world.take_broadcast(2).iter().all(|(id,_)|*id!=crate::game_packets_data::CB_ADD_ENTITY));
        world.set_end_block(pos,tnt).unwrap();
        world.inventories.get_mut(&1).unwrap().set_slot(crate::inventory::SLOT_OFFHAND,crate::inventory::Stack::of(charge,2));
        assert!(try_end_tnt_use(&mut world,1,crate::block_interaction::BlockHit { hand:1,..hit }));
        assert_eq!(world.inventories[&1].slot(crate::inventory::SLOT_OFFHAND).count,1);
        world.set_end_block(pos,tnt).unwrap(); world.set_player_game_mode(1,crate::vitals::GameMode::Creative);
        assert!(try_end_tnt_use(&mut world,1,crate::block_interaction::BlockHit { hand:1,..hit }));
        assert_eq!(world.inventories[&1].slot(crate::inventory::SLOT_OFFHAND).count,1);
        world.set_end_block(pos,tnt).unwrap();
        world.apply_game_rule("tnt_explodes",Some("false")).unwrap();
        let before=world.primed_tnt.len();
        assert!(try_end_tnt_use(&mut world,1,hit));
        assert_eq!(world.end_block(pos),Some(tnt)); assert_eq!(world.primed_tnt.len(),before);
        assert!(!try_end_tnt_use(&mut world,2,hit));
        drop(world); let _=std::fs::remove_dir_all(root);
    }

    #[test]
    fn end_tnt_ticks_reload_explode_and_broadcast_in_its_dimension() {
        let root=std::env::temp_dir().join(format!("end_tnt_chain_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(job)=world.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        world.publish_end_chunk_if_missing(job.generate()).unwrap();
        let air=crate::block_states::state_of(crate::worldgen::AIR);
        let dirt=crate::block_states::state_of(crate::worldgen::block_id("dirt").unwrap());
        let mut edits=Vec::new();
        for x in 4..=12 { for y in 97..=105 { for z in 4..=12 {
            edits.push(((x,y,z),if (x,y,z)==(9,100,8) {dirt} else {air}));
        }}}
        world.set_dimension_states_batch(TheEnd,&edits).unwrap();
        assert!(world.spawn_primed_tnt_in_dimension((8,100,8),None,3,false,TheEnd));
        tick_end_tnt(&mut world);
        assert_eq!(world.primed_tnt.values().next().unwrap().fuse,2);
        world.save_world().unwrap(); drop(world);
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(world.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        for (key,dimension) in [(1,TheEnd),(2,Overworld)] {
            world.set_player_pos(key,(6.5,100.0,8.5)); world.test_set_player_dimension(key,dimension);
            world.join_vitals(key); world.register_broadcast_listener(key); world.set_player_chunk_view(key,(0,0));
        }
        let start=std::time::Instant::now(); world.tick_simulation_at_with(start,|_,_|{});
        for tick in 1..=3 { world.tick_simulation_at_with(start+std::time::Duration::from_millis(tick*50),|_,_|{}); }
        assert!(world.primed_tnt.is_empty());
        assert_eq!(world.end_block((9,100,8)),Some(crate::worldgen::AIR));
        assert!(world.player_vitals(1).unwrap().health<20.0);
        assert_eq!(world.player_vitals(2).unwrap().health,20.0);
        assert!(world.take_broadcast(1).iter().any(|(id,_)|*id==crate::game_packets_data::CB_EXPLODE));
        assert!(world.take_broadcast(2).iter().all(|(id,_)|*id!=crate::game_packets_data::CB_EXPLODE));
        world.save_world().unwrap(); drop(world);
        let mut cold=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        assert!(cold.primed_tnt.is_empty());
        assert_eq!(cold.end_block((9,100,8)),Some(crate::worldgen::AIR));
        drop(cold); let _=std::fs::remove_dir_all(root);
    }
}

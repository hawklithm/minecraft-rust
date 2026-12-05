//! Scheduled End fire aging. Spread and block-neighbor callbacks remain incomplete.
use crate::block_interaction::Pos;
use crate::storage::DimensionKey;
use crate::world_set::WorldSet;

pub(crate) fn tick_end_fire(world: &mut WorldSet, pos: Pos, now: i64) {
    let Some(state)=world.end_state(pos) else { return };
    let Some(fire)=crate::worldgen::block_id("fire") else { return };
    if crate::block_states::block_of_state(state)!=Some(fire) { return; }
    let seed=world.seed ^ now as u64 ^ (pos.0 as u64).rotate_left(11)
        ^ (pos.1 as u64).rotate_left(27) ^ (pos.2 as u64).rotate_left(43);
    let mut random=crate::core::LegacyRandom::new(seed as i64);
    let delay=30+i64::from(random.next_int_bounded_vanilla(10));
    if let Err(error)=world.schedule_end_fire(pos,now.saturating_add(delay)) {
        eprintln!("End fire rescheduling failed at {pos:?}: {error}"); return;
    }
    let radius=match world.game_rules.get("minecraft:fire_spread_radius_around_player") {
        Ok(Some(crate::game_rules_saved_data::RuleValue::Int(value)))=>value,
        _=>128,
    };
    if radius!=-1 && !world.players.iter().any(|(&key,&p)| {
        world.player_dimension(key)==DimensionKey::TheEnd && radius>=0 &&
            (p.0-pos.0 as f64-0.5).powi(2)+(p.1-pos.1 as f64-0.5).powi(2)+(p.2-pos.2 as f64-0.5).powi(2)<=(radius as f64).powi(2)
    }) { return; }
    let Some(below_y)=pos.1.checked_sub(1) else { return };
    let below=(pos.0,below_y,pos.2);
    let Some(below_block)=world.end_block(below) else { return };
    let flammable=|p:Pos| world.end_state(p).and_then(|state| {
        if crate::state_props::state_value(state,"waterlogged")==Some("true") { return None; }
        let block=crate::block_states::block_of_state(state)?;
        let name=crate::blocks_data::BLOCK_DATA.get(block as usize)?.0;
        crate::fire_flammable_data::odds(name).map(|(ignite,_)|ignite>0)
    }).unwrap_or(false);
    let mut neighbors=Vec::new();
    for (dx,dy,dz) in [(-1,0,0),(1,0,0),(0,-1,0),(0,1,0),(0,0,-1),(0,0,1)] {
        let (Some(x),Some(y),Some(z))=(pos.0.checked_add(dx),pos.1.checked_add(dy),pos.2.checked_add(dz)) else { return };
        if world.end_state((x,y,z)).is_none() { return; }
        neighbors.push((x,y,z));
    }
    let has_fuel=neighbors.into_iter().any(flammable);
    let age=crate::state_props::state_value(state,"age").and_then(|v|v.parse::<u32>().ok()).unwrap_or(0).min(15);
    let next=(age+(random.next_int_bounded_vanilla(3) as u32)/2).min(15);
    let below_name=crate::blocks_data::BLOCK_DATA.get(below_block as usize).map(|entry|entry.0);
    let infinite=matches!(below_name,Some("netherrack" | "magma_block" | "bedrock"));
    let extinguish=!infinite && ((!has_fuel && (!crate::worldgen::is_solid(below_block) || age>3))
        || (age==15 && !flammable(below) && random.next_int_bounded_vanilla(4)==0));
    let new_state=if extinguish { crate::block_states::state_of(crate::worldgen::AIR) }
        else if age!=next {
            let age_value=next.to_string();
            let props=[("age",age_value.as_str()),("north",crate::state_props::state_value(state,"north").unwrap_or("false")),
                ("east",crate::state_props::state_value(state,"east").unwrap_or("false")),
                ("south",crate::state_props::state_value(state,"south").unwrap_or("false")),
                ("west",crate::state_props::state_value(state,"west").unwrap_or("false")),
                ("up",crate::state_props::state_value(state,"up").unwrap_or("false"))];
            crate::state_props::state_id(fire,&props).unwrap_or(state)
        } else { state };
    if new_state==state { return; }
    let lights=crate::connection::snapshot_dimension_light(world,DimensionKey::TheEnd,[(pos.0>>4,pos.2>>4)]);
    if let Err(error)=world.set_end_state(pos,new_state) { eprintln!("End fire update failed at {pos:?}: {error}"); }
    if world.end_state(pos)==Some(new_state) {
        world.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
            crate::block_interaction::encode_block_update_state(pos,new_state),pos,DimensionKey::TheEnd);
        crate::connection::broadcast_dimension_light_changes(world,DimensionKey::TheEnd,lights);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::DimensionKey::{Overworld,TheEnd};
    use crate::world_set::EndChunkRequest;

    #[test]
    fn end_fire_tick_survives_reload_and_requires_a_same_dimension_player() {
        let root=std::env::temp_dir().join(format!("end_fire_tick_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(job)=world.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        let mut chunk=job.generate();
        let mut other=crate::nbt::Compound::new();
        other.put_string("i","minecraft:stone").put_int("x",7).put_int("y",100).put_int("z",8).put_int("t",4).put_int("p",0);
        chunk.native_block_ticks.get_or_insert_with(Vec::new).push(crate::nbt::Tag::Compound(other));
        world.publish_end_chunk_if_missing(chunk).unwrap();
        let pos=(8,100,8);
        let fire=crate::worldgen::block_id("fire").unwrap();
        let state=crate::state_props::state_id(fire,&[("age","4"),("north","false"),("east","false"),
            ("south","false"),("west","false"),("up","false")]).unwrap();
        world.set_dimension_states_batch(TheEnd,&[(pos,state),((8,99,8),crate::block_states::state_of(crate::worldgen::STONE))]).unwrap();
        world.schedule_end_fire(pos,2).unwrap();
        world.save_world().unwrap(); drop(world);
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(world.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        world.set_player_pos(1,(8.5,100.0,8.5)); world.test_set_player_dimension(1,Overworld);
        let start=std::time::Instant::now(); world.tick_simulation_at_with(start,|_,_| {});
        for tick in 1..=45 { world.tick_simulation_at_with(start+std::time::Duration::from_millis(tick*50),|_,_| {}); }
        assert_eq!(world.end_block(pos),Some(fire),"other dimensions cannot activate End fire");
        world.set_player_pos(2,(8.5,100.0,8.5)); world.test_set_player_dimension(2,TheEnd);
        world.register_broadcast_listener(2); world.set_player_tracked_chunks(2,&[(0,0)].into_iter().collect());
        for tick in 46..=90 { world.tick_simulation_at_with(start+std::time::Duration::from_millis(tick*50),|_,_| {}); }
        assert_eq!(world.end_block(pos),Some(crate::worldgen::AIR));
        assert!(world.take_broadcast(2).contains(&(crate::block_interaction::CB_BLOCK_UPDATE,
            crate::block_interaction::encode_block_update_state(pos,crate::block_states::state_of(crate::worldgen::AIR)))));
        world.save_world().unwrap(); drop(world);
        let mut cold=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        assert_eq!(cold.end_block(pos),Some(crate::worldgen::AIR));
        assert!(cold.loaded_dimension_chunk(TheEnd,0,0).unwrap().native_block_ticks.as_ref().unwrap().iter()
            .any(|tag|matches!(tag,crate::nbt::Tag::Compound(c) if c.get_string("i")==Some("minecraft:stone"))));
        drop(cold); let _=std::fs::remove_dir_all(root);
    }
}

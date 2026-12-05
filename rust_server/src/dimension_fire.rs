//! End fire ticks, including modeled burning and spread. Block callbacks remain incomplete.
use crate::block_interaction::Pos;
use crate::storage::DimensionKey;
use crate::world_set::WorldSet;
use std::collections::{BTreeMap, BTreeSet};

fn offset(pos:Pos, dx:i32, dy:i32, dz:i32) -> Option<Pos> {
    Some((pos.0.checked_add(dx)?,pos.1.checked_add(dy)?,pos.2.checked_add(dz)?))
}

fn state_at(world:&WorldSet, edits:&BTreeMap<Pos,u32>, pos:Pos) -> Option<u32> {
    edits.get(&pos).copied().or_else(||world.end_state(pos))
}

fn odds(world:&WorldSet, edits:&BTreeMap<Pos,u32>, pos:Pos) -> Option<(u32,u32)> {
    let state=state_at(world,edits,pos)?;
    if crate::state_props::state_value(state,"waterlogged")==Some("true") { return Some((0,0)); }
    let block=crate::block_states::block_of_state(state)?;
    let name=crate::blocks_data::BLOCK_DATA.get(block as usize)?.0;
    Some(crate::fire_flammable_data::odds(name).unwrap_or((0,0)))
}

fn fire_state(world:&WorldSet, edits:&BTreeMap<Pos,u32>, pos:Pos, age:u32) -> Option<u32> {
    let below=offset(pos,0,-1,0)?;
    let below_state=state_at(world,edits,below)?;
    let below_id=crate::block_states::block_of_state(below_state)?;
    let below_name=crate::blocks_data::BLOCK_DATA.get(below_id as usize)?.0;
    if matches!(below_name,"soul_sand" | "soul_soil") { return crate::block_states::state_of_name("soul_fire"); }
    let grounded=crate::worldgen::is_solid(below_id) || odds(world,edits,below)?.0>0;
    let mut flags=[false;5];
    if !grounded {
        for (i,(dx,dy,dz)) in [(0,0,-1),(1,0,0),(0,0,1),(-1,0,0),(0,1,0)].into_iter().enumerate() {
            flags[i]=odds(world,edits,offset(pos,dx,dy,dz)?)?.0>0;
        }
    }
    let age=age.min(15).to_string();
    let boolstr=|value| if value { "true" } else { "false" };
    let props=[("age",age.as_str()),("north",boolstr(flags[0])),("east",boolstr(flags[1])),
        ("south",boolstr(flags[2])),("west",boolstr(flags[3])),("up",boolstr(flags[4]))];
    crate::state_props::state_id(crate::worldgen::block_id("fire")?,&props)
}

fn may_change(world:&WorldSet, pos:Pos) -> bool {
    world.loaded_dimension_chunk(DimensionKey::TheEnd,pos.0>>4,pos.2>>4)
        .is_some_and(|chunk| !chunk.block_entities.iter().any(|be|(be.x,be.y,be.z)==pos))
}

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
    let mut edits=BTreeMap::new();
    let mut neighbors=Vec::new();
    for (dx,dy,dz) in [(-1,0,0),(1,0,0),(0,-1,0),(0,1,0),(0,0,-1),(0,0,1)] {
        let (Some(x),Some(y),Some(z))=(pos.0.checked_add(dx),pos.1.checked_add(dy),pos.2.checked_add(dz)) else { return };
        if world.end_state((x,y,z)).is_none() { return; }
        neighbors.push((x,y,z));
    }
    let has_fuel=neighbors.into_iter().any(|p|odds(world,&edits,p).is_some_and(|(ignite,_)|ignite>0));
    let age=crate::state_props::state_value(state,"age").and_then(|v|v.parse::<u32>().ok()).unwrap_or(0).min(15);
    let next=(age+(random.next_int_bounded_vanilla(3) as u32)/2).min(15);
    let below_name=crate::blocks_data::BLOCK_DATA.get(below_block as usize).map(|entry|entry.0);
    let infinite=matches!(below_name,Some("netherrack" | "magma_block" | "bedrock"));
    let extinguish=!infinite && ((!has_fuel && (!crate::worldgen::is_solid(below_block) || age>3))
        || (age==15 && !odds(world,&edits,below).is_some_and(|(ignite,_)|ignite>0) && random.next_int_bounded_vanilla(4)==0));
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
    if new_state!=state { edits.insert(pos,new_state); }
    let mut created=BTreeSet::new();
    let mut primed=BTreeSet::new();
    if !extinguish && (infinite || has_fuel) {
        for (dx,dy,dz,chance) in [(1,0,0,300),(-1,0,0,300),(0,-1,0,250),(0,1,0,250),(0,0,-1,300),(0,0,1,300)] {
            let Some(target)=offset(pos,dx,dy,dz) else { continue };
            let Some((_,burn))=odds(world,&edits,target) else { continue };
            if random.next_int_bounded_vanilla(chance) as u32>=burn || !may_change(world,target) { continue; }
            let Some(old)=state_at(world,&edits,target).and_then(crate::block_states::block_of_state) else { continue };
            if Some(old)==crate::worldgen::block_id("tnt") { primed.insert(target); }
            let replacement=if random.next_int_bounded_vanilla((age+10) as i32)<5 {
                let child_age=(age+random.next_int_bounded_vanilla(5) as u32/4).min(15);
                let Some(value)=fire_state(world,&edits,target,child_age) else { continue }; value
            } else { crate::block_states::state_of(crate::worldgen::AIR) };
            edits.insert(target,replacement);
            if crate::block_states::block_of_state(replacement)==Some(fire) { created.insert(target); }
        }
        for dx in -1..=1 { for dz in -1..=1 { for dy in -1..=4 {
            if dx==0 && dy==0 && dz==0 { continue; }
            let Some(target)=offset(pos,dx,dy,dz) else { continue };
            if state_at(world,&edits,target)!=Some(crate::block_states::state_of(crate::worldgen::AIR)) || !may_change(world,target) { continue; }
            let mut ignite=0;
            let mut complete=true;
            for (ox,oy,oz) in [(1,0,0),(-1,0,0),(0,1,0),(0,-1,0),(0,0,1),(0,0,-1)] {
                match offset(target,ox,oy,oz).and_then(|p|odds(world,&edits,p)) {
                    Some((value,_))=>ignite=ignite.max(value), None=>{complete=false; break;}
                }
            }
            if !complete || ignite==0 { continue; }
            let rate=if dy>1 { 100+(dy-1)*100 } else { 100 };
            let chance=(ignite+40+(world.difficulty as u32)*7)/(age+30);
            if chance>0 && random.next_int_bounded_vanilla(rate) as u32<=chance {
                let child_age=(age+random.next_int_bounded_vanilla(5) as u32/4).min(15);
                if let Some(value)=fire_state(world,&edits,target,child_age) {
                    edits.insert(target,value);
                    if crate::block_states::block_of_state(value)==Some(fire) { created.insert(target); }
                }
            }
        }}}
    }
    if edits.is_empty() { return; }
    let centers=edits.keys().map(|p|(p.0>>4,p.2>>4)).collect::<BTreeSet<_>>();
    let lights=crate::connection::snapshot_dimension_light(world,DimensionKey::TheEnd,centers);
    let changes:Vec<_>=edits.into_iter().collect();
    if let Err(error)=world.set_dimension_states_batch(DimensionKey::TheEnd,&changes) { eprintln!("End fire update failed at {pos:?}: {error}"); }
    for (changed,value) in changes {
        if world.end_state(changed)!=Some(value) { continue; }
        world.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
            crate::block_interaction::encode_block_update_state(changed,value),changed,DimensionKey::TheEnd);
        if created.contains(&changed) {
            let due=now.saturating_add(30+i64::from(random.next_int_bounded_vanilla(10)));
            if let Err(error)=world.schedule_end_fire(changed,due) { eprintln!("End fire scheduling failed at {changed:?}: {error}"); }
        }
        if primed.contains(&changed) {
            world.spawn_primed_tnt_in_dimension(changed,None,80,true,DimensionKey::TheEnd);
        }
    }
    crate::connection::broadcast_dimension_light_changes(world,DimensionKey::TheEnd,lights);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::DimensionKey::{Overworld,TheEnd};
    use crate::world_set::EndChunkRequest;

    #[test]
    fn end_fire_spreads_burns_fuel_and_keeps_other_dimension_isolated() {
        let root=std::env::temp_dir().join(format!("end_fire_spread_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(job)=world.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        world.publish_end_chunk_if_missing(job.generate()).unwrap();
        let fire=crate::worldgen::block_id("fire").unwrap();
        let leaves=crate::worldgen::block_id("oak_leaves").unwrap();
        let tnt=crate::worldgen::block_id("tnt").unwrap();
        let air=crate::block_states::state_of(crate::worldgen::AIR);
        let bedrock=crate::block_states::state_of(crate::worldgen::block_id("bedrock").unwrap());
        let mut edits=Vec::new();
        for x in 4..=12 { for z in 4..=12 {
            edits.push(((x,99,z),bedrock));
            edits.push(((x,100,z),if (x,z)==(8,8) {crate::block_states::state_of(fire)}
                else if (x,z)==(9,8) {crate::block_states::state_of(tnt)} else {air}));
            for y in 101..=105 {
                let id=if y==101 && (5..=11).contains(&x) && (5..=11).contains(&z) {
                    leaves
                } else {crate::worldgen::AIR};
                edits.push(((x,y,z),crate::block_states::state_of(id)));
            }
        }}
        world.set_dimension_states_batch(TheEnd,&edits).unwrap();
        for (key,dimension) in [(1,TheEnd),(2,Overworld)] {
            world.set_player_pos(key,(8.5,100.0,8.5)); world.test_set_player_dimension(key,dimension);
            world.register_broadcast_listener(key); world.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        for now in 1..=20 { tick_end_fire(&mut world,(8,100,8),now); }
        let spread:Vec<_>=(5..=11).flat_map(|x|(5..=11).map(move |z|(x,100,z)))
            .filter(|&p|p!=(8,100,8) && world.end_block(p)==Some(fire)).collect();
        let burned=(5..=11).flat_map(|x|(5..=11).map(move |z|(x,101,z)))
            .filter(|&p|world.end_block(p)!=Some(leaves)).count();
        assert!(!spread.is_empty(),"fire spreads to nearby air with fuel");
        assert!(burned>0,"neighboring leaves are consumed or ignited");
        assert_ne!(world.end_block((9,100,8)),Some(tnt),"fire consumes adjacent TNT");
        assert!(world.primed_tnt.values().any(|entity|entity.dimension==TheEnd && entity.fuse==80),
            "burned TNT creates an End-owned entity");
        assert!(world.take_broadcast(1).iter().any(|(id,_)|*id==crate::block_interaction::CB_BLOCK_UPDATE));
        assert!(world.take_broadcast(2).iter().all(|(id,_)|*id!=crate::block_interaction::CB_BLOCK_UPDATE));
        world.save_world().unwrap(); drop(world);
        let mut cold=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        for pos in spread { assert_eq!(cold.end_block(pos),Some(fire)); }
        let ticks=&cold.loaded_dimension_chunk(TheEnd,0,0).unwrap().native_block_ticks;
        assert!(ticks.as_ref().unwrap().iter().any(|tag|matches!(tag,crate::nbt::Tag::Compound(c) if c.get_string("i")==Some("minecraft:fire"))));
        drop(cold); let _=std::fs::remove_dir_all(root);
    }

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

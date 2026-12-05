//! Dimension-owned respawn-anchor blast; block entity callbacks and non-player entities remain incomplete.
use crate::block_interaction::Pos;
use crate::storage::DimensionKey;
use crate::world_set::WorldSet;

fn fluid(world: &WorldSet, pos: Pos) -> Option<crate::fluid_dynamics::FluidState> {
    use crate::fluid_dynamics::FluidState;
    use crate::fluids::FluidKind;
    let state=world.end_state(pos)?;
    let block=crate::block_states::block_of_state(state)?;
    let kind=if block==crate::worldgen::WATER { FluidKind::Water }
        else if block==crate::worldgen::LAVA { FluidKind::Lava }
        else if crate::state_props::state_value(state,"waterlogged")==Some("true") { return Some(FluidState::source(FluidKind::Water)); }
        else { return None };
    let level=crate::state_props::state_value(state,"level")?.parse::<u8>().ok()?;
    if level==0 { Some(FluidState::source(kind)) }
    else if level<=15 { Some(FluidState::flowing(kind,8-(level&7),level>=8)) } else { None }
}

fn water_shielded(world: &WorldSet, pos: Pos) -> bool {
    use crate::fluids::FluidKind;
    let water=|p| fluid(world,p).filter(|f| f.kind==FluidKind::Water);
    let (x,y,z)=pos;
    if y.checked_add(1).and_then(|y| water((x,y,z))).is_some() { return true; }
    [(-1i32,0i32),(1,0),(0,-1),(0,1)].into_iter().any(|(dx,dz)| {
        let (Some(x),Some(z),Some(below))=(x.checked_add(dx),z.checked_add(dz),y.checked_sub(1)) else { return false };
        water((x,y,z)).is_some_and(|f| f.source || (f.get_amount()>=2 && water((x,below,z)).is_none()))
    })
}

fn probe(world: &WorldSet, pos: Pos) -> Option<crate::loot_tables::BlockProbe> {
    let state=world.end_state(pos)?;
    let block=crate::block_states::block_of_state(state)?;
    let name=crate::blocks_data::BLOCK_DATA.get(block as usize)?.0;
    Some(crate::loot_tables::BlockProbe { name, properties:crate::state_props::state_values(state).map(|(_,p)|p).unwrap_or_default() })
}

/// Explode an End anchor using the existing block loot and player damage systems.
/// Incomplete block-entity and non-player callbacks are retained rather than discarded.
pub(crate) fn explode_end_anchor(world: &mut WorldSet, anchor: Pos) -> Result<(),String> {
    let expected=crate::worldgen::block_id("respawn_anchor").ok_or("missing respawn anchor")?;
    if world.end_block(anchor)!=Some(expected) { return Err("anchor changed before explosion".into()); }
    let shielded=water_shielded(world,anchor);
    let center=(anchor.0 as f64+0.5,anchor.1 as f64+0.5,anchor.2 as f64+0.5);
    explode_end(world,center,5.0,Some((anchor,shielded)),None)
}

pub(crate) fn explode_end_tnt(world: &mut WorldSet, center:(f64,f64,f64), id:u32, owner:Option<u32>) -> Result<(),String> {
    explode_end(world,center,4.0,None,Some((id,owner)))
}

fn explode_end(world:&mut WorldSet, center:(f64,f64,f64), radius:f32, anchor:Option<(Pos,bool)>,
    tnt:Option<(u32,Option<u32>)>) -> Result<(),String> {
    let dimension=DimensionKey::TheEnd;
    let mut rng=crate::core::LegacyRandom::new((world.seed ^ world.clock.game_time as u64) as i64);
    let victims:Vec<_>=world.players.iter().filter_map(|(&key,&pos)| {
        if world.player_dimension(key)!=dimension { return None; }
        let d=((pos.0-center.0).powi(2)+(pos.1-center.1).powi(2)+(pos.2-center.2).powi(2)).sqrt();
        if d>radius as f64*2.0 { return None; }
        let exposure=crate::mob_ai::blast_exposure_with(center,crate::block_interaction::player_aabb(pos),|p| {
            if anchor.is_some_and(|(pos,_)|p==pos) { Some(crate::worldgen::AIR) } else { world.end_block(p) }
        });
        Some((key,pos,d,exposure))
    }).collect();
    let mut targets=std::collections::BTreeSet::new();
    // Fire can appear in an already empty cell traversed by the blast as well
    // as in a destroyed block. Keep these positions separately from loot.
    let mut fire_candidates=std::collections::BTreeSet::new();
    for x in 0..16 { for y in 0..16 { for z in 0..16 {
        if x!=0 && x!=15 && y!=0 && y!=15 && z!=0 && z!=15 { continue; }
        let d=((x as f32/15.0*2.0-1.0) as f64,(y as f32/15.0*2.0-1.0) as f64,(z as f32/15.0*2.0-1.0) as f64);
        let length=(d.0*d.0+d.1*d.1+d.2*d.2).sqrt();
        let step=(d.0/length*0.30000001192092896,d.1/length*0.30000001192092896,d.2/length*0.30000001192092896);
        let mut power=radius*(0.7+rng.next_float()*0.6); let mut point=center;
        while power>0.0 {
            let pos=(point.0.floor() as i32,point.1.floor() as i32,point.2.floor() as i32);
            let Some(block)=world.end_block(pos) else { break };
            let is_anchor=anchor.is_some_and(|(a,_)|a==pos);
            let block=if is_anchor { crate::worldgen::AIR } else { block };
            let has_fluid=!is_anchor && fluid(world,pos).is_some();
            if anchor.is_some_and(|(a,wet)| wet && pos==a) { power-=(100.0+0.3)*0.3; }
            else if block!=crate::worldgen::AIR || has_fluid {
                let resistance=crate::block_interaction::block_registry().by_id(block as usize)
                    .map_or(0.0,|block|block.explosion_resistance).max(if has_fluid {100.0} else {0.0});
                power-=(resistance+0.3)*0.3;
            }
            if power>0.0 {
                if anchor.is_some() { fire_candidates.insert(pos); }
                if block!=crate::worldgen::AIR && !crate::worldgen::is_fluid(block) { targets.insert(pos); }
            }
            point=(point.0+step.0,point.1+step.1,point.2+step.2); power-=0.22500001;
        }
    }}}
    let drops_enabled=!matches!(world.game_rules.get("minecraft:block_drops"),Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false))));
    let decay_rule=if tnt.is_some() { "minecraft:tnt_explosion_drop_decay" } else { "minecraft:block_explosion_drop_decay" };
    let decay=matches!(world.game_rules.get(decay_rule),Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(true))));
    let mut edits:Vec<_>=anchor.map(|(pos,_)|(pos,crate::block_states::state_of(crate::worldgen::AIR))).into_iter().collect();
    let mut rewards=Vec::new();
    let mut chained_tnt=Vec::new();
    for pos in targets {
        let Some(chunk)=world.loaded_dimension_chunk(dimension,pos.0>>4,pos.2>>4) else { continue };
        if chunk.block_entities.iter().any(|be| (be.x,be.y,be.z)==pos) { continue; }
        let Some(state)=world.end_state(pos) else { continue };
        let Some(block)=crate::block_states::block_of_state(state) else { continue };
        let Some(&(name,_,_))=crate::blocks_data::BLOCK_DATA.get(block as usize) else { continue };
        if name=="tnt" {
            edits.push((pos,crate::block_states::state_of(crate::worldgen::AIR)));
            chained_tnt.push((pos,10+rng.next_int_bounded_vanilla(20)));
            continue;
        }
        let above=pos.1.checked_add(1).and_then(|y|probe(world,(pos.0,y,pos.2)));
        let below=pos.1.checked_sub(1).and_then(|y|probe(world,(pos.0,y,pos.2)));
        let drops=if drops_enabled {
            match crate::block_interaction::block_drops_with_neighbors_checked(name,state,above,below,None,decay.then_some(radius),true,&mut rng) {
                Ok(drops)=>drops, Err(_)=>continue,
            }
        } else { Vec::new() };
        edits.push((pos,crate::block_states::state_of(crate::worldgen::AIR)));
        rewards.push((pos,drops));
    }
    let centers=edits.iter().map(|(pos,_)| (pos.0>>4,pos.2>>4))
        .chain(fire_candidates.iter().map(|pos| (pos.0>>4,pos.2>>4))).collect::<std::collections::BTreeSet<_>>();
    let lights=crate::connection::snapshot_dimension_light(world,dimension,centers);
    let result=world.set_dimension_states_batch(dimension,&edits);
    if let Err(error)=result {
        if anchor.is_some_and(|(pos,_)| world.end_block(pos)==crate::worldgen::block_id("respawn_anchor")) { return Err(error); }
        if !edits.is_empty() && edits.iter().all(|(pos,_)|world.end_block(*pos)!=Some(crate::worldgen::AIR)) { return Err(error); }
        eprintln!("End anchor blast relight failed after mutation: {error}");
    }
    for (pos,_) in &edits {
        if world.end_block(*pos)==Some(crate::worldgen::AIR) {
            world.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
                crate::block_interaction::encode_block_update_state(*pos,crate::block_states::state_of(crate::worldgen::AIR)),*pos,dimension);
        }
    }
    for (pos,drops) in rewards {
        if world.end_block(pos)!=Some(crate::worldgen::AIR) { continue; }
        for drop in drops {
            let Some(item)=crate::block_interaction::item_id_of(drop.item) else { continue };
            let id=world.take_entity_id();
            let mut entity=crate::inventory::DroppedItem::from_stack(id,(pos.0 as f64+0.5,pos.1 as f64+0.5,pos.2 as f64+0.5),
                crate::inventory::Stack::with_patch(item as u32,drop.count,drop.components));
            entity.dimension=dimension;
            world.dropped_items.insert(id,entity); world.pending_item_spawns.push(id);
        }
    }
    for (pos,fuse) in chained_tnt {
        if world.end_block(pos)==Some(crate::worldgen::AIR) {
            world.spawn_primed_tnt_in_dimension(pos,tnt.and_then(|(_,owner)|owner),fuse,false,dimension);
        }
    }
    // Respawn-anchor explosions ignite one third of affected air cells above a
    // solid support. Normal fire is scheduled in its native chunk tick list.
    let mut fire_edits=Vec::new();
    for pos in fire_candidates {
        if rng.next_int_bounded_vanilla(3)!=0 || world.end_block(pos)!=Some(crate::worldgen::AIR) { continue; }
        let Some(below)=pos.1.checked_sub(1).and_then(|y|world.end_block((pos.0,y,pos.2))) else { continue };
        if !crate::worldgen::is_solid(below) { continue; }
        let name=crate::blocks_data::BLOCK_DATA.get(below as usize).map(|entry|entry.0);
        let fire=if matches!(name,Some("soul_sand" | "soul_soil")) { "soul_fire" } else { "fire" };
        let Some(state)=crate::block_states::state_of_name(fire) else { continue };
        if world.loaded_dimension_chunk(dimension,pos.0>>4,pos.2>>4)
            .is_some_and(|chunk|chunk.block_entities.iter().any(|be|(be.x,be.y,be.z)==pos)) { continue; }
        fire_edits.push((pos,state));
    }
    if !fire_edits.is_empty() {
        if let Err(error)=world.set_dimension_states_batch(dimension,&fire_edits) {
            eprintln!("End anchor fire placement failed: {error}");
        }
        for (pos,state) in fire_edits {
            if world.end_state(pos)==Some(state) {
                world.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
                    crate::block_interaction::encode_block_update_state(pos,state),pos,dimension);
                if crate::block_states::block_of_state(state)==crate::worldgen::block_id("fire") {
                    let due=world.clock.game_time.saturating_add(30+i64::from(rng.next_int_bounded_vanilla(10)));
                    if let Err(error)=world.schedule_end_fire(pos,due) { eprintln!("End fire scheduling failed at {pos:?}: {error}"); }
                }
            }
        }
    }
    crate::connection::broadcast_dimension_light_changes(world,dimension,lights);
    let source=crate::damage::DamageSource { position:Some(center),no_knockback:true,
        direct_entity:tnt.map(|(id,_)|id as i32),cause_entity:tnt.and_then(|(_,owner)|owner).map(|id|id as i32),
        ..crate::damage::DamageSource::of_type(if anchor.is_some() { "bad_respawn_point" } else { "explosion" }) };
    let mut impulses=std::collections::BTreeMap::new();
    for (key,pos,distance,exposure) in victims {
        world.hurt_player(key,crate::mob_ai::explosion_damage(radius,distance,exposure) as f32,&source);
        let vitals=world.player_vitals(key).unwrap_or_default();
        if vitals.game_mode != crate::vitals::GameMode::Spectator &&
            !(vitals.game_mode==crate::vitals::GameMode::Creative && vitals.abilities().flying) {
            impulses.insert(key,crate::mob_ai::blast_impulse(center,(pos.0,pos.1+1.62,pos.2),distance,radius as f64*2.0,exposure));
        }
    }
    let (Some(particle),Some(sound),Some(poof),Some(smoke))=(crate::sound_particle::particle_id("explosion_emitter"),
        crate::sound_particle::sound_holder_wire_id("entity.generic.explode"),crate::sound_particle::particle_id("poof"),crate::sound_particle::particle_id("smoke")) else { return Ok(()) };
    let particle=crate::game_packets_extra::simple_particle(particle);
    let poof=crate::game_packets_extra::simple_particle(poof); let smoke=crate::game_packets_extra::simple_particle(smoke);
    let recipients:Vec<_>=world.players.iter().filter_map(|(&key,&pos)| {
        let d=(pos.0-center.0).powi(2)+(pos.1-center.1).powi(2)+(pos.2-center.2).powi(2);
        (world.player_dimension(key)==dimension && d<4096.0).then_some(key)
    }).collect();
    for key in recipients {
        let payload=crate::game_packets_extra::encode_explode(center,radius,edits.len().saturating_sub(usize::from(anchor.is_some())) as i32,impulses.get(&key).copied(),
            &particle,sound,&[(&poof,0.5,1.0),(&smoke,1.0,1.0)],true);
        world.send_to(key,crate::game_packets_data::CB_EXPLODE,payload);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_anchor_ignites_supported_air_and_persists_and_isolates_broadcast() {
        use crate::storage::DimensionKey::{Overworld, TheEnd};
        use crate::world_set::{EndChunkRequest, WorldSet};
        let root=std::env::temp_dir().join(format!("end_anchor_fire_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(job)=world.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        world.publish_end_chunk_if_missing(job.generate()).unwrap();
        let anchor=(8,100,8);
        let bedrock=crate::block_states::state_of(crate::worldgen::block_id("bedrock").unwrap());
        let air=crate::block_states::state_of(crate::worldgen::AIR);
        let charged=crate::state_props::state_id(crate::worldgen::block_id("respawn_anchor").unwrap(),&[("charges","1")]).unwrap();
        let mut edits=Vec::new();
        for x in 4..=12 { for z in 4..=12 {
            edits.push(((x,99,z),bedrock));
            for y in 100..=104 { edits.push(((x,y,z),if (x,y,z)==anchor { charged } else { air })); }
        }}
        world.set_dimension_states_batch(TheEnd,&edits).unwrap();
        for (key,dimension) in [(1,TheEnd),(2,Overworld)] {
            world.set_player_pos(key,(8.5,110.0,8.5)); world.test_set_player_dimension(key,dimension);
            world.register_broadcast_listener(key); world.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        explode_end_anchor(&mut world,anchor).unwrap();
        let fire=crate::worldgen::block_id("fire").unwrap();
        let fires:Vec<_>=(4..=12).flat_map(|x|(4..=12).map(move |z|(x,100,z)))
            .filter(|&pos|world.end_block(pos)==Some(fire)).collect();
        assert!(!fires.is_empty(),"blast creates fire above the surviving floor");
        let fire_tick_count=|world:&WorldSet| world.loaded_dimension_chunk(TheEnd,0,0).unwrap().native_block_ticks.as_ref().unwrap().iter()
            .filter(|tag|matches!(tag,crate::nbt::Tag::Compound(c) if c.get_string("i")==Some("minecraft:fire"))).count();
        assert_eq!(fire_tick_count(&world),fires.len());
        let packets=world.take_broadcast(1);
        for &pos in &fires {
            assert!(packets.contains(&(crate::block_interaction::CB_BLOCK_UPDATE,
                crate::block_interaction::encode_block_update_state(pos,world.end_state(pos).unwrap()))));
        }
        assert!(world.take_broadcast(2).iter().all(|(id,_)|*id!=crate::block_interaction::CB_BLOCK_UPDATE));
        world.save_world().unwrap(); drop(world);
        let mut cold=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        assert_eq!(fire_tick_count(&cold),fires.len());
        for pos in fires { assert_eq!(cold.end_block(pos),Some(fire)); }
        drop(cold); let _=std::fs::remove_dir_all(root);
    }
}

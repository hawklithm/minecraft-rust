//! Player mining against loaded non-Overworld chunks. Block-entity and complex
//! neighbor lifecycles are deliberately left untouched until they are modeled.
use crate::block_interaction::{Action,PlayerAction,PlayerInteraction,Pos};
use crate::storage::DimensionKey;
use crate::world_set::WorldSet;

#[derive(Clone,Copy)]
struct Dig { dimension:DimensionKey, pos:Pos, state:u32, start:u32, delayed:bool, last:i32 }
#[derive(Default)]
pub(crate) struct DimensionMining { dig:Option<Dig> }

fn state(world:&WorldSet, dimension:DimensionKey, pos:Pos)->Option<u32> {
    match dimension { DimensionKey::TheEnd=>world.end_state(pos), DimensionKey::TheNether=>world.nether_state(pos), DimensionKey::Overworld=>None }
}
fn probe(world:&WorldSet,dimension:DimensionKey,pos:Pos)->Option<crate::loot_tables::BlockProbe> {
    let value=state(world,dimension,pos)?; let block=crate::block_states::block_of_state(value)?;
    Some(crate::loot_tables::BlockProbe { name:crate::blocks_data::BLOCK_DATA.get(block as usize)?.0,
        properties:crate::state_props::state_values(value).map(|(_,p)|p).unwrap_or_default() })
}
fn progress(world:&WorldSet,interaction:&mut PlayerInteraction,state:u32)->Option<f32> {
    let block=crate::block_states::block_of_state(state)?;
    let def=crate::block_interaction::block_registry().by_id(block as usize)?;
    Some(interaction.dimension_mining_context(world.legacy_overworld(),def.name,def.destroy_time).0)
}
fn destruction(world:&mut WorldSet,key:u64,dig:Dig,stage:u8) {
    let id=world.player_entity_ids.get(&key).copied().unwrap_or(0);
    let payload=crate::block_interaction::encode_block_destruction(id,dig.pos,stage);
    let origin=(dig.pos.0 as f64,dig.pos.1 as f64,dig.pos.2 as f64);
    world.broadcast_entity_except_in_dimension(crate::block_interaction::CB_BLOCK_DESTRUCTION,payload,origin,32.0,None,dig.dimension);
}

impl DimensionMining {
    pub(crate) fn cancel(&mut self,world:&mut WorldSet,key:u64) {
        if let Some(dig)=self.dig.take() { destruction(world,key,dig,255); }
    }
    pub(crate) fn action(&mut self,world:&mut WorldSet,key:u64,interaction:&mut PlayerInteraction,packet:&PlayerAction) {
        let dimension=world.player_dimension(key);
        if dimension==DimensionKey::Overworld || world.player_vitals(key).is_none_or(|v|v.game_mode!=crate::vitals::GameMode::Survival || v.is_dead())
            || !interaction.within_interaction_reach(world.legacy_overworld(),packet.pos) {
            if let Some(dig)=self.dig.take() { destruction(world,key,dig,255); } return;
        }
        match packet.action {
            Action::StartDestroyBlock=>{
                if let Some(old)=self.dig.take() { destruction(world,key,old,255); }
                let Some(value)=state(world,dimension,packet.pos) else { return };
                let Some(block)=crate::block_states::block_of_state(value) else { return };
                if block==crate::worldgen::AIR || crate::worldgen::is_fluid(block) { return; }
                let Some(name)=crate::block_interaction::block_registry().name_of(block as usize) else { return };
                if !crate::connection::supported_dimension_cube(name) && !name.ends_with("_slab")
                    && !matches!(name,"nether_quartz_ore" | "nether_gold_ore" | "ancient_debris") { return; }
                let Some(speed)=progress(world,interaction,value) else { return };
                if speed.is_nan() { return; }
                let dig=Dig { dimension,pos:packet.pos,state:value,start:interaction.game_ticks,delayed:false,last:-1 };
                if speed>=1.0 { destroy(world,key,interaction,dig); }
                else if speed>0.0 { self.dig=Some(dig); destruction(world,key,dig,0); }
            }
            Action::AbortDestroyBlock=>{ if let Some(dig)=self.dig.take() { destruction(world,key,dig,255); } }
            Action::StopDestroyBlock=>{
                let Some(mut dig)=self.dig else { return };
                if dig.pos!=packet.pos || dig.dimension!=dimension { return; }
                let speed=progress(world,interaction,dig.state).unwrap_or(0.0);
                let elapsed=interaction.game_ticks.saturating_sub(dig.start).saturating_add(1);
                if speed*elapsed as f32>=0.7 {
                    self.dig=None; destruction(world,key,dig,255); destroy(world,key,interaction,dig);
                } else { dig.delayed=true; self.dig=Some(dig); }
            }
            _=>{}
        }
    }

    pub(crate) fn tick(&mut self,world:&mut WorldSet,key:u64,interaction:&mut PlayerInteraction) {
        let Some(mut dig)=self.dig else { return };
        if world.player_dimension(key)!=dig.dimension || state(world,dig.dimension,dig.pos)!=Some(dig.state)
            || world.player_vitals(key).is_none_or(|v|v.game_mode!=crate::vitals::GameMode::Survival || v.is_dead())
            || !interaction.within_interaction_reach(world.legacy_overworld(),dig.pos) {
            self.dig=None; destruction(world,key,dig,255); return;
        }
        let total=progress(world,interaction,dig.state).unwrap_or(0.0)
            *interaction.game_ticks.saturating_sub(dig.start).saturating_add(1) as f32;
        if dig.delayed && total>=1.0 { self.dig=None; destruction(world,key,dig,255); destroy(world,key,interaction,dig); return; }
        let stage=((total*10.0) as i32).clamp(0,10);
        if stage!=dig.last { dig.last=stage; destruction(world,key,dig,stage as u8); }
        self.dig=Some(dig);
    }
}

fn destroy(world:&mut WorldSet,key:u64,interaction:&mut PlayerInteraction,dig:Dig) {
    if state(world,dig.dimension,dig.pos)!=Some(dig.state) { return; }
    let Some(chunk)=world.loaded_dimension_chunk(dig.dimension,dig.pos.0>>4,dig.pos.2>>4) else { return };
    if chunk.block_entities.iter().any(|be|(be.x,be.y,be.z)==dig.pos) { return; }
    let Some(block)=crate::block_states::block_of_state(dig.state) else { return };
    let Some(def)=crate::block_interaction::block_registry().by_id(block as usize) else { return };
    if def.destroy_time<0.0 { return; }
    let (_,held,harvest,silk,fortune)=interaction.dimension_mining_context(world.legacy_overworld(),def.name,def.destroy_time);
    let drops_enabled=!matches!(world.game_rules.get("minecraft:block_drops"),Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false))));
    let mut drops=Vec::new();
    if drops_enabled && harvest {
        let Some(json)=crate::loot_tables_data::table_for(def.name) else { return };
        let above=dig.pos.1.checked_add(1).and_then(|y|probe(world,dig.dimension,(dig.pos.0,y,dig.pos.2)));
        let below=dig.pos.1.checked_sub(1).and_then(|y|probe(world,dig.dimension,(dig.pos.0,y,dig.pos.2)));
        let context=crate::loot_tables::LootContext { seed:0,luck:0,silk_touch:silk,fortune:fortune.min(i32::MAX as u32) as i32,
            tool_present:held.is_some(),tool_name:held,can_shear:held==Some("shears"),can_harvest:harvest,explosion_radius:None,
            block_name:Some(def.name),block_properties:crate::state_props::state_values(dig.state).map(|(_,p)|p).unwrap_or_default(),
            has_this_entity:true,above,below,block_entity:None,registry_context:None };
        let mut rng=crate::core::LegacyRandom::new((world.seed ^ world.clock.game_time as u64) as i64);
        let result=crate::loot_tables::evaluate_with_random_status(json,&context,&mut rng);
        if !result.complete || result.drops.len()!=result.component_patches.len() { return; }
        for ((name,count),components) in result.drops.into_iter().zip(result.component_patches) {
            if count==0 { continue; }
            let Some(item)=crate::block_interaction::item_id_of(&name) else { return };
            drops.push(crate::inventory::Stack::with_patch(item as u32,count,components));
        }
    }
    let air=crate::block_states::state_of(crate::worldgen::AIR);
    let replacement=if crate::state_props::state_value(dig.state,"waterlogged")==Some("true") {
        crate::block_states::state_of(crate::worldgen::WATER) } else { air };
    let light=crate::connection::snapshot_dimension_light(world,dig.dimension,[(dig.pos.0>>4,dig.pos.2>>4)]);
    let result=world.set_dimension_states_batch(dig.dimension,&[(dig.pos,replacement)]);
    if let Err(error)=result { eprintln!("dimension mining failed: {error}"); }
    if state(world,dig.dimension,dig.pos)!=Some(replacement) { return; }
    world.cause_exhaustion(key,crate::food::EXHAUSTION_MINE);
    if let Some(tool)=held { let damage=crate::tools::damage_per_block(tool); if damage>0 && def.destroy_time!=0.0 { world.hurt_held_tool(key,damage); } }
    crate::connection::queue_player_hands_equipment_update(world.legacy_overworld_mut(),key);
    world.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
        crate::block_interaction::encode_block_update_state(dig.pos,replacement),dig.pos,dig.dimension);
    let payload=crate::game_packets_extra::encode_level_event(2001,dig.pos,dig.state as i32,false);
    world.broadcast_entity_except_in_dimension(crate::game_packets_data::CB_LEVEL_EVENT,payload,
        (dig.pos.0 as f64,dig.pos.1 as f64,dig.pos.2 as f64),64.0,Some(key),dig.dimension);
    crate::connection::broadcast_dimension_light_changes(world,dig.dimension,light);
    for stack in drops {
        let id=world.take_entity_id(); let mut item=crate::inventory::DroppedItem::from_stack(id,
            (dig.pos.0 as f64+0.5,dig.pos.1 as f64+0.5,dig.pos.2 as f64+0.5),stack);
        item.dimension=dig.dimension; world.dropped_items.insert(id,item); world.pending_item_spawns.push(id);
    }
    if drops_enabled && harvest && !silk {
        let (min,span)=match def.name { "nether_quartz_ore"=>(2,4), "nether_gold_ore"=>(0,2), _=>(0,0) };
        if span>0 {
            let amount=min+(world.next_item_random()*span as f64) as i32;
            if amount>0 { world.award_experience_in_dimension(dig.dimension,
                (dig.pos.0 as f64+0.5,dig.pos.1 as f64+0.5,dig.pos.2 as f64+0.5),amount); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::DimensionKey::{Overworld,TheEnd,TheNether};
    use crate::world_set::{EndChunkRequest,NetherChunkRequest};

    #[test]
    fn nether_ore_mining_respects_harvest_silk_touch_and_experience_rule() {
        let root=std::env::temp_dir().join(format!("dimension_ore_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let NetherChunkRequest::Generate(job)=world.request_nether_chunk(0,0).unwrap() else { panic!("fresh Nether"); };
        world.publish_nether_chunk_if_missing(job.generate()).unwrap();
        let pos=(8,100,8); let ore=crate::worldgen::block_id("nether_quartz_ore").unwrap();
        for (key,dimension) in [(1,TheNether),(2,TheEnd)] {
            world.set_player_pos(key,(8.5,100.0,6.5)); world.test_set_player_dimension(key,dimension);
            world.join_vitals(key); world.join_inventory(key); world.register_broadcast_listener(key);
            world.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        let pick=crate::items::item_registry().id_of("iron_pickaxe").unwrap() as u32;
        let mut levels=std::collections::BTreeMap::new(); levels.insert(crate::enchantments::SILK_TOUCH_ID as u32,1);
        let mut patch=component_core::Patch::default();
        patch.set(component_core::component_ids::ENCHANTMENTS,component_core::Value::Enchantments(levels));
        let silk_pick=crate::inventory::Stack::with_patch(pick,1,patch);
        let break_ore=|world:&mut WorldSet,held:crate::inventory::Stack,ore:u32| {
            world.set_nether_block(pos,ore).unwrap(); world.inventories.get_mut(&1).unwrap().set_slot(0,held);
            let mut interaction=PlayerInteraction::new(); interaction.player_key=Some(1); let mut mining=DimensionMining::default();
            let packet=|action|PlayerAction { action,pos,direction:1,sequence:1 };
            mining.action(world,1,&mut interaction,&packet(Action::StartDestroyBlock));
            mining.action(world,1,&mut interaction,&packet(Action::StopDestroyBlock));
            for _ in 0..1000 { interaction.game_ticks+=1; mining.tick(world,1,&mut interaction); if mining.dig.is_none() { break; } }
            assert_eq!(world.nether_block(pos),Some(crate::worldgen::AIR));
        };
        break_ore(&mut world,crate::inventory::Stack::EMPTY,ore);
        assert!(world.dropped_items.is_empty()); assert!(world.xp_orbs.is_empty());
        break_ore(&mut world,crate::inventory::Stack::of(pick,1),ore);
        assert!(world.dropped_items.values().any(|item|item.dimension==TheNether && item.stack.item
            .and_then(|id|crate::items::item_registry().name_of(id as usize))==Some("quartz")));
        let xp:i32=world.xp_orbs.values().map(|orb|orb.value*orb.count).sum();
        assert!((2..=5).contains(&xp));
        assert!(world.xp_orbs.values().all(|orb|orb.dimension==TheNether));
        assert!(world.take_broadcast(2).iter().all(|(id,_)|*id!=crate::game_packets_data::CB_ADD_ENTITY));
        let before=xp;
        break_ore(&mut world,silk_pick,ore);
        assert!(world.dropped_items.values().any(|item|item.dimension==TheNether && item.stack.item
            .and_then(|id|crate::items::item_registry().name_of(id as usize))==Some("nether_quartz_ore")));
        assert_eq!(world.xp_orbs.values().map(|orb|orb.value*orb.count).sum::<i32>(),before);
        let gold=crate::worldgen::block_id("nether_gold_ore").unwrap();
        break_ore(&mut world,crate::inventory::Stack::of(pick,1),gold);
        assert!(world.dropped_items.values().any(|item|item.dimension==TheNether && (2..=6).contains(&item.stack.count)
            && item.stack.item.and_then(|id|crate::items::item_registry().name_of(id as usize))==Some("gold_nugget")));
        let after_gold=world.xp_orbs.values().map(|orb|orb.value*orb.count).sum::<i32>();
        assert!((0..=1).contains(&(after_gold-before)));
        let debris=crate::worldgen::block_id("ancient_debris").unwrap();
        let diamond=crate::items::item_registry().id_of("diamond_pickaxe").unwrap() as u32;
        break_ore(&mut world,crate::inventory::Stack::of(diamond,1),debris);
        assert!(world.dropped_items.values().any(|item|item.dimension==TheNether && item.stack.item
            .and_then(|id|crate::items::item_registry().name_of(id as usize))==Some("ancient_debris")));
        assert_eq!(world.xp_orbs.values().map(|orb|orb.value*orb.count).sum::<i32>(),after_gold);
        world.apply_game_rule("block_drops",Some("false")).unwrap();
        let before_items=world.dropped_items.len();
        break_ore(&mut world,crate::inventory::Stack::of(pick,1),ore);
        assert_eq!(world.dropped_items.len(),before_items);
        assert_eq!(world.xp_orbs.values().map(|orb|orb.value*orb.count).sum::<i32>(),after_gold);
        world.save_world().unwrap(); drop(world);
        let mut cold=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(cold.request_nether_chunk(0,0).unwrap(),NetherChunkRequest::Ready));
        assert_eq!(cold.xp_orbs.values().map(|orb|orb.value*orb.count).sum::<i32>(),after_gold);
        assert!(cold.xp_orbs.values().all(|orb|orb.dimension==TheNether));
        drop(cold); let _=std::fs::remove_dir_all(root);
    }

    #[test]
    fn survival_mining_uses_dimension_terrain_tool_and_drops_and_survives_reload() {
        let root=std::env::temp_dir().join(format!("dimension_mining_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(end)=world.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        world.publish_end_chunk_if_missing(end.generate()).unwrap();
        let NetherChunkRequest::Generate(nether)=world.request_nether_chunk(0,0).unwrap() else { panic!("fresh Nether"); };
        world.publish_nether_chunk_if_missing(nether.generate()).unwrap();
        let pos=(8,100,8);
        let end=crate::worldgen::block_id("end_stone").unwrap();
        let nether=crate::worldgen::block_id("netherrack").unwrap();
        world.set_end_block(pos,end).unwrap(); world.set_nether_block(pos,nether).unwrap();
        for (key,dimension) in [(1,TheEnd),(2,TheNether),(3,Overworld)] {
            world.set_player_pos(key,(8.5,100.0,6.5)); world.test_set_player_dimension(key,dimension);
            world.join_vitals(key); world.join_inventory(key); world.register_broadcast_listener(key);
            world.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        let pick=crate::items::item_registry().id_of("iron_pickaxe").unwrap() as u32;
        for key in [1,2] { world.inventories.get_mut(&key).unwrap().set_slot(0,crate::inventory::Stack::of(pick,1)); }
        let packet=|action|PlayerAction { action,pos,direction:1,sequence:1 };
        for (key,dimension,expected) in [(1,TheEnd,"end_stone"),(2,TheNether,"netherrack")] {
            let mut interaction=PlayerInteraction::new(); interaction.player_key=Some(key);
            let mut mining=DimensionMining::default();
            mining.action(&mut world,key,&mut interaction,&packet(Action::StartDestroyBlock));
            mining.action(&mut world,key,&mut interaction,&packet(Action::StopDestroyBlock));
            assert!(state(&world,dimension,pos).and_then(crate::block_states::block_of_state)!=Some(crate::worldgen::AIR),"early stop cannot break immediately");
            for _ in 0..500 { interaction.game_ticks+=1; mining.tick(&mut world,key,&mut interaction); if mining.dig.is_none() { break; } }
            assert_eq!(state(&world,dimension,pos),Some(crate::block_states::state_of(crate::worldgen::AIR)));
            assert!(world.dropped_items.values().any(|item|item.dimension==dimension && item.stack.item
                .and_then(|id|crate::items::item_registry().name_of(id as usize))==Some(expected)));
            assert_eq!(world.inventories[&key].slot(0).damage(),1);
        }
        let mut interaction=PlayerInteraction::new(); interaction.player_key=Some(1);
        let mut mining=DimensionMining::default();
        world.set_end_block(pos,end).unwrap();
        mining.action(&mut world,1,&mut interaction,&packet(Action::StartDestroyBlock));
        mining.action(&mut world,1,&mut interaction,&packet(Action::AbortDestroyBlock));
        assert!(mining.dig.is_none());
        mining.action(&mut world,1,&mut interaction,&packet(Action::StartDestroyBlock));
        world.set_end_block(pos,crate::worldgen::block_id("bedrock").unwrap()).unwrap();
        interaction.game_ticks+=100; mining.tick(&mut world,1,&mut interaction);
        assert!(mining.dig.is_none(),"replacement cancels the old target");
        mining.action(&mut world,1,&mut interaction,&packet(Action::StartDestroyBlock));
        assert!(mining.dig.is_none(),"unbreakable blocks do not start a dig");
        world.set_end_block(pos,crate::worldgen::AIR).unwrap();
        assert!(world.take_broadcast(3).iter().all(|(id,_)|*id!=crate::block_interaction::CB_BLOCK_UPDATE));
        world.save_world().unwrap(); drop(world);
        let mut cold=WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        assert!(matches!(cold.request_nether_chunk(0,0).unwrap(),NetherChunkRequest::Ready));
        assert_eq!(cold.end_block(pos),Some(crate::worldgen::AIR)); assert_eq!(cold.nether_block(pos),Some(crate::worldgen::AIR));
        assert_eq!(cold.dropped_items.values().filter(|item|item.dimension==TheEnd || item.dimension==TheNether).count(),2);
        drop(cold); let _=std::fs::remove_dir_all(root);
    }
}

//! Nether respawn-anchor stand-up search using the native collision shape cache.
use crate::block_interaction::Pos;
use crate::world_set::WorldSet;

fn state(world: &WorldSet, pos: Pos) -> Result<u32, String> {
    if !(0..256).contains(&pos.1) { return Ok(crate::block_states::state_of(crate::worldgen::AIR)); }
    world.nether_state(pos).ok_or_else(|| format!("respawn collision chunk missing at {pos:?}"))
}

fn dangerous(state: u32) -> Result<bool, String> {
    let block = crate::block_states::block_of_state(state).ok_or("unknown respawn block state")?;
    let name = crate::worldgen::block_name(block);
    Ok(matches!(name.as_str(), "minecraft:fire" | "minecraft:soul_fire" | "minecraft:lava" |
        "minecraft:magma_block" | "minecraft:lava_cauldron" | "minecraft:wither_rose" |
        "minecraft:sweet_berry_bush" | "minecraft:cactus" | "minecraft:powder_snow") ||
        (matches!(name.as_str(), "minecraft:campfire" | "minecraft:soul_campfire") &&
         crate::state_props::state_value(state, "lit") == Some("true")))
}

fn non_climbable_shape<'a>(table: &'a component_core::voxel::ShapeTable, world: &WorldSet, pos: Pos)
    -> Result<Option<component_core::voxel::ShapeView<'a>>, String> {
    let id = state(world, pos)?;
    let block = crate::block_states::block_of_state(id).ok_or("unknown respawn block state")?;
    let name = crate::worldgen::block_name(block);
    if matches!(name.as_str(), "minecraft:ladder" | "minecraft:vine" | "minecraft:scaffolding" |
        "minecraft:weeping_vines" | "minecraft:weeping_vines_plant" | "minecraft:twisting_vines" |
        "minecraft:twisting_vines_plant" | "minecraft:cave_vines" | "minecraft:cave_vines_plant") ||
        (name.ends_with("_trapdoor") && crate::state_props::state_value(id, "open") == Some("true")) {
        return Ok(None);
    }
    Ok(Some(table.shape_at(id, [pos.0,pos.1,pos.2]).ok_or_else(|| format!("respawn needs contextual collision shape for state {id}"))?))
}

fn shape_max_y(shape: Option<component_core::voxel::ShapeView<'_>>) -> f64 {
    shape.map_or(f64::NEG_INFINITY, |shape| shape.boxes().iter()
        .map(|b| b.max[1] + shape.offset()[1]).fold(f64::NEG_INFINITY, f64::max))
}

fn candidate(world: &WorldSet, pos: Pos, strict: bool) -> Result<Option<(f64,f64,f64)>,String> {
    let table = component_core::voxel::table().map_err(|e| format!("collision data: {e:?}"))?;
    let below = (pos.0, pos.1.checked_sub(1).ok_or("respawn y overflow")?, pos.2);
    let here = state(world,pos)?;
    if strict && dangerous(here)? { return Ok(None); }
    let mut floor = shape_max_y(non_climbable_shape(table,world,pos)?);
    if floor == f64::NEG_INFINITY {
        floor = shape_max_y(non_climbable_shape(table,world,below)?);
        floor = if floor >= 1.0 { floor-1.0 } else { f64::NEG_INFINITY };
    }
    if !floor.is_finite() || floor >= 1.0 || (strict && floor <= 0.0 && dangerous(state(world,below)?)?) { return Ok(None); }
    let above = (pos.0, pos.1.checked_add(1).ok_or("respawn y overflow")?, pos.2);
    for id in [here, state(world,above)?] {
        let block = crate::block_states::block_of_state(id).ok_or("unknown respawn state")?;
        if matches!(crate::worldgen::block_name(block).as_str(),"minecraft:end_portal" | "minecraft:end_gateway") { return Ok(None); }
    }
    let center = (pos.0 as f64+0.5,pos.1 as f64+floor,pos.2 as f64+0.5);
    let half=0.6_f32 as f64/2.0; let height=1.8_f32 as f64;
    let bounds = world.border_extent.bounds(world.border.center_x,world.border.center_z);
    let epsilon = 1.0e-5_f32 as f64;
    if center.0-half < bounds.0 || center.2-half < bounds.1 || center.0+half-epsilon >= bounds.2 || center.2+half-epsilon >= bounds.3 { return Ok(None); }
    // Native collision shapes can extend outside their owning block.
    for dx in -1i32..=1 { for dz in -1i32..=1 { for dy in -1i32..=3 {
        let (Some(x),Some(y),Some(z))=(pos.0.checked_add(dx),pos.1.checked_add(dy),pos.2.checked_add(dz)) else { return Err("respawn collision coordinate overflow".into()) };
        let id=state(world,(x,y,z))?;
        let shape=table.shape_at(id,[x,y,z]).ok_or_else(|| format!("respawn needs contextual collision shape for state {id}"))?;
        let off=shape.offset();
        if shape.boxes().iter().any(|b| {
            (x as f64 + off[0] + b.min[0]) < center.0+half && (x as f64 + off[0]+b.max[0]) > center.0-half &&
            (y as f64 + off[1] + b.min[1]) < center.1+height && (y as f64 + off[1]+b.max[1]) > center.1 &&
            (z as f64 + off[2] + b.min[2]) < center.2+half && (z as f64 + off[2]+b.max[2]) > center.2-half
        }) { return Ok(None); }
    }}}
    Ok(Some(center))
}

pub(crate) fn find_stand_up(world: &WorldSet, anchor: Pos) -> Result<Option<(f64,f64,f64)>,String> {
    const OFFSETS: [(i32,i32);8]=[(0,-1),(-1,0),(0,1),(1,0),(-1,-1),(1,-1),(-1,1),(1,1)];
    for strict in [true,false] {
        let candidates=[0,-1,1].into_iter().flat_map(|dy| OFFSETS.into_iter().map(move |(dx,dz)| (dx,dy,dz)))
            .chain(std::iter::once((0,1,0)));
        for (dx,dy,dz) in candidates {
            let (Some(x),Some(y),Some(z))=(anchor.0.checked_add(dx),anchor.1.checked_add(dy),anchor.2.checked_add(dz)) else { continue };
            if let Some(found)=candidate(world,(x,y,z),strict)? { return Ok(Some(found)); }
        }
    }
    Ok(None)
}

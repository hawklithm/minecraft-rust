//! WIP: Overworld NoiseBasedAquifer (26.3) algorithm draft.
//!
//! Surface heights sample `chunk_surface_level`; exclusion is computed from the
//! router's erosion/depth roots. Generation markers are consumed by BlockWorld
//! post-processing. WIP: Native output oracle coverage currently only includes
//! seed 42, chunk (0,0); negative-coordinate tests check deterministic behavior,
//! not a separately captured Native oracle.

use crate::core::Xoroshiro128PlusPlus;
use crate::density_dag::{DagWorld, DensityVolume};

/// Opt-in aggregate diagnostics for cold world generation and publication.
/// Disabled unless `MC_AQUIFER_PERF_TRACE` is present in the server environment.
pub fn perf_trace_enabled() -> bool {
    std::env::var_os("MC_AQUIFER_PERF_TRACE").is_some()
}

pub fn perf_trace(event: &str, summary: &str) {
    if perf_trace_enabled() {
        eprintln!("[aquifer_perf] event={event} {summary}");
    }
}

const FLOWING_UPDATE_SIMILARITY: f64 = -0.76;
const WAY_BELOW_MIN_Y: i32 = i32::MIN;
const SURFACE_OFFSETS: [(i32, i32); 13] = [
    (0, 0), (-2, -1), (-1, -1), (0, -1), (1, -1), (-3, 0), (-2, 0),
    (-1, 0), (1, 0), (-2, 1), (-1, 1), (0, 1), (1, 1),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AquiferBlock { Air, Water, Lava }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Substance {
    /// `None` means aquifer leaves the caller's default solid block unchanged.
    pub block: Option<AquiferBlock>,
    pub schedule_fluid_update: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FluidStatus { level: i32, kind: AquiferBlock }
#[derive(Clone, Copy, Debug)]
struct FluidSurface { early: Option<FluidStatus>, minimum: i32, center: bool }

impl FluidStatus {
    fn at(self, y: i32) -> AquiferBlock {
        if y < self.level { self.kind } else { AquiferBlock::Air }
    }
}

/// One chunk's Native NoiseBasedAquifer cache and sampler.
pub struct NoiseBasedAquifer<'a> {
    world: &'a DagWorld,
    seed_lo: u64,
    seed_hi: u64,
    chunk_x: i32,
    chunk_z: i32,
    sea_level: i32,
    min_y: i32,
    max_y: i32,
    skip_sampling_above_y: i32,
    cells: Vec<((i32, i32, i32), (i32, i32, i32))>,
    statuses: Vec<((i32, i32, i32), FluidStatus)>,
    surfaces: Vec<((i32, i32, i32, i32), i32)>,
}

impl<'a> NoiseBasedAquifer<'a> {
    pub fn overworld(world: &'a DagWorld, chunk_x: i32, chunk_z: i32) -> Result<Self, String> {
        Self::new(world, chunk_x, chunk_z, 63, -64, 320)
    }

    /// `min_y` and `height` are NoiseSettings values; defaults are Overworld's.
    pub fn new(world: &'a DagWorld, chunk_x: i32, chunk_z: i32, sea_level: i32, min_y: i32, height: i32) -> Result<Self, String> {
        let volume=DensityVolume::blocks(16,height,16,chunk_x*16,min_y,chunk_z*16)?;
        Self::for_volume(world,chunk_x,chunk_z,sea_level,min_y,height,&volume)
    }

    /// Construct with the same density volume that Native's NoiseChunk supplies.
    pub fn for_volume(world: &'a DagWorld, chunk_x: i32, chunk_z: i32, sea_level: i32, min_y: i32, height: i32, volume: &DensityVolume) -> Result<Self, String> {
        let (lo, hi) = world.positional_random_factory("minecraft:aquifer");
        let mut a = Self {
            world, seed_lo: lo as u64, seed_hi: hi as u64, chunk_x, chunk_z,
            sea_level, min_y, max_y: min_y + height, skip_sampling_above_y: min_y,
            cells: Vec::new(), statuses: Vec::new(), surfaces: Vec::new(),
        };
        // Native constructor samples the surface router over the quart grid
        // covering the supplied DensityVolume, with the aquifer's x/z margin.
        let mut highest = min_y;
        let min_qx=volume.block_x(0).div_euclid(4);
        let max_qx=volume.max_block_x().div_euclid(4);
        let min_qz=volume.block_z(0).div_euclid(4);
        let max_qz=volume.max_block_z().div_euclid(4);
        for x in (min_qx-1)..=(max_qx+2) {
            for z in (min_qz-1)..=(max_qz+2) {
                let bx=x*4; let bz=z*4;
                highest=highest.max(a.surface_height(bx,bz)?);
            }
        }
        a.skip_sampling_above_y = highest;
        Ok(a)
    }

    pub fn compute_substance(&mut self, x: i32, y: i32, z: i32, density: f64) -> Result<Substance, String> {
        if density > 0.0 { return Ok(Substance { block: None, schedule_fluid_update: false }); }
        let global = self.global_status(y);
        if y > self.skip_sampling_above_y {
            return Ok(Substance { block: Some(global.at(y)), schedule_fluid_update: false });
        }
        let global_block = global.at(y);
        if global_block == AquiferBlock::Lava {
            return Ok(Substance { block: Some(AquiferBlock::Lava), schedule_fluid_update: false });
        }

        let (gx, gy, gz) = (grid_x(x - 5), grid_y(y + 1), grid_z(z - 5));
        let mut nearest = [(i64::MAX, (0, 0, 0)); 4];
        for dx in 0..=1 { for dy in -1..=1 { for dz in 0..=1 {
            let cell = (gx + dx, gy + dy, gz + dz);
            let p = self.cell_position(cell);
            let d = dist_sqr((x, y, z), p);
            if d < nearest[0].0 {
                nearest[3] = nearest[2]; nearest[2] = nearest[1]; nearest[1] = nearest[0]; nearest[0] = (d, cell);
            } else if d < nearest[1].0 {
                nearest[3] = nearest[2]; nearest[2] = nearest[1]; nearest[1] = (d, cell);
            } else if d < nearest[2].0 {
                nearest[3] = nearest[2]; nearest[2] = (d, cell);
            } else if d < nearest[3].0 { nearest[3] = (d, cell); }
        }}}
        let d0 = nearest[0].0 as f64; let d1 = nearest[1].0 as f64;
        let d2 = nearest[2].0 as f64; let d3 = nearest[3].0 as f64;
        let s0 = self.status(nearest[0].1)?;
        let sim01 = similarity(d0, d1);
        let block = s0.at(y);

        // Native checks the three weighted pressure terms independently and
        // returns as soon as any one makes density + term positive. Summing
        // the terms first is not equivalent because later terms can cancel.
        if sim01 <= 0.0 {
            let schedule = if sim01 >= FLOWING_UPDATE_SIMILARITY {
                s0 != self.status(nearest[1].1)?
            } else {
                false
            };
            return Ok(Substance {
                block: Some(block),
                schedule_fluid_update: schedule,
            });
        }
        let s1 = self.status(nearest[1].1)?;
        // This special water/lava boundary follows the non-positive similarity
        // fast path in Native computeSubstance.
        if block == AquiferBlock::Water
            && self.global_status(y - 1).at(y - 1) == AquiferBlock::Lava
        {
            return Ok(Substance { block: Some(block), schedule_fluid_update: true });
        }
        if density + self.pressure(x, y, z, s0, s1)? * sim01 > 0.0 {
            return Ok(Substance { block: None, schedule_fluid_update: false });
        }

        let s2 = self.status(nearest[2].1)?;
        let sim02 = similarity(d0, d2);
        if sim02 > 0.0
            && density + self.pressure(x, y, z, s0, s2)? * sim01 * sim02 > 0.0
        {
            return Ok(Substance { block: None, schedule_fluid_update: false });
        }

        let sim12 = similarity(d1, d2);
        if sim12 > 0.0
            && density + self.pressure(x, y, z, s1, s2)? * sim01 * sim12 > 0.0
        {
            return Ok(Substance { block: None, schedule_fluid_update: false });
        }

        let s3 = self.status(nearest[3].1)?;
        let sim03 = similarity(d0, d3);
        let schedule = (s0 != s1)
            || (sim12 >= FLOWING_UPDATE_SIMILARITY && s1 != s2)
            || (sim02 >= FLOWING_UPDATE_SIMILARITY && s0 != s2)
            || (sim02 >= FLOWING_UPDATE_SIMILARITY
                && sim03 >= FLOWING_UPDATE_SIMILARITY && s0 != s3);
        Ok(Substance { block: Some(block), schedule_fluid_update: schedule })
    }

    fn cell_position(&mut self, cell: (i32,i32,i32)) -> (i32,i32,i32) {
        if let Some(v) = self.cells.iter().find(|(k,_)| *k == cell) { return v.1; }
        let mut r = self.at_pos(cell.0, cell.1, cell.2);
        let p = (cell.0 * 16 + r.next_int_bounded(10), cell.1 * 12 + r.next_int_bounded(9), cell.2 * 16 + r.next_int_bounded(10));
        self.cells.push((cell,p)); p
    }

    fn status(&mut self, cell: (i32,i32,i32)) -> Result<FluidStatus,String> {
        if let Some(v) = self.statuses.iter().find(|(k,_)| *k == cell) { return Ok(v.1); }
        let (x,y,z) = self.cell_position(cell);
        let global = self.global_status(y);
        let sampled_surface=self.compute_fluid_surface(x,y,z,global)?;
        if let Some(v)=sampled_surface.early {
            self.statuses.push((cell,v)); return Ok(v);
        }
        let surface=sampled_surface.minimum;
        let has_center_surface=sampled_surface.center;
        let exclusion = self.exclusion(x,y,z)?;
        let flooded = self.world.sample_scaled_noise("minecraft:aquifer_fluid_level_floodedness",x,y,z,1.0,0.67)? as f64;
        let level=self.compute_surface_level(x,y,z,global,surface,has_center_surface,exclusion,flooded)?;
        let kind=self.compute_fluid_type(x,y,z,global,level,global.kind)?;
        let value = FluidStatus { level, kind };
        self.statuses.push((cell,value)); Ok(value)
    }

    fn surface_height(&mut self,x:i32,z:i32)->Result<i32,String>{
        // Native surfaceLevel first snaps block coordinates through
        // QuartPos.fromBlock -> QuartPos.toBlock (floorDiv by four).
        let x=quart_block(x);
        let z=quart_block(z);
        let key=(x,0,z,0);
        if let Some(v)=self.surfaces.iter().find(|(k,_)|*k==key){return Ok(v.1)}
        let v=self.world.sample_router("chunk_surface_level",x,0,z)?.floor() as i32;
        self.surfaces.push((key,v)); Ok(v)
    }

    fn compute_fluid_surface(&mut self,x:i32,y:i32,z:i32,global:FluidStatus)->Result<FluidSurface,String>{
        let mut minimum=i32::MAX; let mut center=false;
        for (ox,oz) in SURFACE_OFFSETS {
            let sx=x+ox*16; let sz=z+oz*16;
            let surface=self.surface_height(sx,sz)?;
            let level=surface.saturating_add(8);
            let is_center=ox==0&&oz==0;
            if is_center && y-12>level { return Ok(FluidSurface{early:Some(global),minimum:minimum,center:false}); }
            let above=y+12>level;
            if above || is_center {
                let at=self.global_status(level).at(level);
                if at!=AquiferBlock::Air {
                    if is_center {center=true;}
                    if above {return Ok(FluidSurface{early:Some(self.global_status(level)),minimum,center});}
                }
            }
            // Native tracks the raw sampled surface for its min accumulator;
            // +8 is only used for the threshold checks and applied once later.
            minimum=minimum.min(surface);
        }
        Ok(FluidSurface{early:None,minimum,center})
    }

    fn compute_surface_level(&self,x:i32,y:i32,z:i32,global:FluidStatus,preliminary:i32,has_center:bool,exclusion:f64,flooded:f64)->Result<i32,String>{
        if exclusion>0.0{return Ok(WAY_BELOW_MIN_Y)}
        let delta=preliminary.saturating_add(8)-y;
        let influence=if has_center{clamped_map(delta as f64,0.0,64.0,1.0,0.0)}else{0.0};
        let f=flooded.clamp(-1.0,1.0);
        let high=f-map(influence,1.0,0.0,-0.3,0.8);
        let low=f-map(influence,1.0,0.0,-0.8,0.4);
        if high>0.0{return Ok(global.level)}
        if low<=0.0{return Ok(WAY_BELOW_MIN_Y)}
        self.randomized_surface(x,y,z,preliminary)
    }

    fn randomized_surface(&self,x:i32,y:i32,z:i32,preliminary:i32)->Result<i32,String>{
        let (cx,cy,cz)=(x.div_euclid(16),y.div_euclid(40),z.div_euclid(16));
        let n=self.world.sample_scaled_noise("minecraft:aquifer_fluid_level_spread",cx,cy,cz,1.0,1.0)?;
        let offset=quantize((n*10.0f32) as f64,3);
        Ok(preliminary.min(cy*40+20+offset))
    }

    fn exclusion(&self,x:i32,y:i32,z:i32)->Result<f64,String>{
        let erosion=self.world.sample_router("erosion",x,y,z)?;
        let depth=self.world.sample_router("depth",x,y,z)?;
        Ok(((-0.225f32-erosion).min((depth-0.9f32).max(0.0))) as f64)
    }

    fn compute_fluid_type(&self,x:i32,y:i32,z:i32,global:FluidStatus,level:i32,mut kind:AquiferBlock)->Result<AquiferBlock,String>{
        if level<=-10 && level!=WAY_BELOW_MIN_Y && kind!=AquiferBlock::Lava {
            let lava=self.world.sample_scaled_noise("minecraft:aquifer_lava",x,y,z,1.0,1.0)?;
            if lava.abs()>0.3 { kind=AquiferBlock::Lava; }
        }
        let _=global;
        Ok(kind)
    }

    fn pressure(&mut self,x:i32,y:i32,z:i32,a:FluidStatus,b:FluidStatus)->Result<f64,String>{
        if (a.kind==AquiferBlock::Water&&b.kind==AquiferBlock::Lava)||(a.kind==AquiferBlock::Lava&&b.kind==AquiferBlock::Water){return Ok(2.0)}
        // Preserve JVM int arithmetic: ISUB/IADD wrap at 32 bits and
        // Math.abs(Integer.MIN_VALUE) remains negative.
        let diff=a.level.wrapping_sub(b.level).wrapping_abs(); if diff==0{return Ok(0.0)}
        let midpoint=a.level.wrapping_add(b.level) as f64*0.5;
        let dy=y as f64+0.5-midpoint;
        let half=diff as f64*0.5; let abs=dy.abs(); let edge=half-abs;
        let shaped=if dy>0.0 { if edge>0.0 {edge/1.5} else {edge/2.5} }
            else { let shifted=3.0+edge; if shifted>0.0 {shifted/3.0} else {shifted/10.0} };
        // Native calculatePressure skips the barrier-noise sample outside this
        // range, sets that term to 0, and still returns 2 * (0 + shaped).
        let barrier=if (-2.0..=2.0).contains(&shaped) {
            self.world.sample_scaled_noise("minecraft:aquifer_barrier",x,y,z,1.0,0.5)? as f64
        } else { 0.0 };
        Ok(2.0*(barrier+shaped))
    }

    fn global_status(&self,y:i32)->FluidStatus {
        if y < self.sea_level.min(-54) { FluidStatus{level:-54,kind:AquiferBlock::Lava} }
        else { FluidStatus{level:self.sea_level,kind:AquiferBlock::Water} }
    }

    fn at_pos(&self,x:i32,y:i32,z:i32)->Xoroshiro128PlusPlus{
        let mut s=(x.wrapping_mul(3_129_871) as i64) ^ (z as i64).wrapping_mul(116_129_781) ^ y as i64;
        s=s.wrapping_mul(s).wrapping_mul(42_317_861).wrapping_add(s.wrapping_mul(11));
        let mixed=(s>>16) as u64 ^ self.seed_lo;
        Xoroshiro128PlusPlus::from_seed_pair(mixed as i64,self.seed_hi as i64)
    }
}

fn grid_x(v:i32)->i32{v>>4} fn grid_z(v:i32)->i32{v>>4} fn grid_y(v:i32)->i32{v.div_euclid(12)}
fn quart_block(v:i32)->i32{v.div_euclid(4)*4}
fn dist_sqr(a:(i32,i32,i32),b:(i32,i32,i32))->i64{let (x,y,z)=((a.0-b.0) as i64,(a.1-b.1) as i64,(a.2-b.2) as i64);x*x+y*y+z*z}
fn similarity(a:f64,b:f64)->f64{1.0-(a-b).abs()/25.0}
fn map(v:f64,a:f64,b:f64,c:f64,d:f64)->f64{c+(v-a)*(d-c)/(b-a)}
fn clamped_map(v:f64,a:f64,b:f64,c:f64,d:f64)->f64{map(v.clamp(a,b),a,b,c,d)}
fn quantize(v:f64,step:i32)->i32{(v/(step as f64)).floor() as i32*step}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_diagnostic(
        aquifer: &mut NoiseBasedAquifer<'_>,
        x: i32,
        y: i32,
        z: i32,
        density: f64,
    ) -> String {
        let (gx, gy, gz) = (grid_x(x - 5), grid_y(y + 1), grid_z(z - 5));
        let mut nearest = [(i64::MAX, (0, 0, 0)); 4];
        for dx in 0..=1 { for dy in -1..=1 { for dz in 0..=1 {
            let cell = (gx + dx, gy + dy, gz + dz);
            let p = aquifer.cell_position(cell);
            let d = dist_sqr((x, y, z), p);
            if d < nearest[0].0 {
                nearest[3] = nearest[2]; nearest[2] = nearest[1]; nearest[1] = nearest[0]; nearest[0] = (d, cell);
            } else if d < nearest[1].0 {
                nearest[3] = nearest[2]; nearest[2] = nearest[1]; nearest[1] = (d, cell);
            } else if d < nearest[2].0 {
                nearest[3] = nearest[2]; nearest[2] = (d, cell);
            } else if d < nearest[3].0 { nearest[3] = (d, cell); }
        }}}
        let d0 = nearest[0].0 as f64; let d1 = nearest[1].0 as f64;
        let d2 = nearest[2].0 as f64; let d3 = nearest[3].0 as f64;
        let s0 = aquifer.status(nearest[0].1).unwrap();
        let s1 = aquifer.status(nearest[1].1).unwrap();
        let s2 = aquifer.status(nearest[2].1).unwrap();
        let s3 = aquifer.status(nearest[3].1).unwrap();
        let sim01 = similarity(d0, d1);
        let sim02 = similarity(d0, d2);
        let sim12 = similarity(d1, d2);
        let sim03 = similarity(d0, d3);
        let p01 = if sim01 > 0.0 { Some(aquifer.pressure(x, y, z, s0, s1).unwrap()) } else { None };
        let p02 = if sim02 > 0.0 { Some(aquifer.pressure(x, y, z, s0, s2).unwrap()) } else { None };
        let p12 = if sim12 > 0.0 { Some(aquifer.pressure(x, y, z, s1, s2).unwrap()) } else { None };
        format!(
            "density={density:?}; nearest(distance^2,cell,pos)={:?}; statuses=[{s0:?},{s1:?},{s2:?},{s3:?}]; sims=(01:{sim01:?},02:{sim02:?},12:{sim12:?},03:{sim03:?}); terms=(01:{p01:?},02:{p02:?},12:{p12:?}); checks=(density+01:{:?},density+02:{:?},density+12:{:?}); s0_at_y={:?}",
            nearest.map(|(d, cell)| (d, cell, aquifer.cell_position(cell))),
            p01.map(|p| density + sim01 * p),
            p02.map(|p| density + sim01 * sim02 * p),
            p12.map(|p| density + sim01 * sim12 * p),
            s0.at(y),
        )
    }

    #[test]
    fn native_trace_oracle_seed42_chunk00_samples() {
        let world=DagWorld::new(42).expect("pinned worldgen data");
        let mut a=NoiseBasedAquifer::overworld(&world,0,0).expect("Native aquifer inputs");
        let cases=[
            ((6,26,15),0xba4d705du32,None),
            ((7,24,15),0xbacdd79du32,Some(AquiferBlock::Air)),
            ((8,62,0),0xbda85a74u32,Some(AquiferBlock::Water)),
            ((0,62,0),0xbe0d5524u32,Some(AquiferBlock::Water)),
            ((8,40,14),0x36dbcc00u32,None),
            ((7,27,14),0x37b58380u32,None),
            ((11,21,12),0xb9107270u32,Some(AquiferBlock::Air)),
            ((9,21,15),0xb99f49e0u32,Some(AquiferBlock::Air)),
            ((2,33,10),0xb59ea800u32,Some(AquiferBlock::Water)),
            ((0,28,15),0xb66a6800u32,Some(AquiferBlock::Water)),
        ];
        for ((x,y,z),bits,expected) in cases {
            let density=f32::from_bits(bits) as f64;
            let got=a.compute_substance(x,y,z,density).unwrap();
            if got.block != expected {
                let mut diagnostic=NoiseBasedAquifer::overworld(&world,0,0).unwrap();
                panic!("Native mismatch at {x},{y},{z}: Rust={:?} Native={expected:?}; {}",got.block,sample_diagnostic(&mut diagnostic,x,y,z,density));
            }
        }
    }

    #[test]
    fn native_grid_rounding_and_similarity_boundaries() {
        assert_eq!(grid_x(-1),-1); assert_eq!(grid_y(-1),-1); assert_eq!(grid_y(-12),-1);
        assert_eq!(grid_y(-13),-2); assert_eq!(similarity(100.0,144.0),FLOWING_UPDATE_SIMILARITY);
        assert_eq!(quart_block(-1),-4); assert_eq!(quart_block(-4),-4); assert_eq!(quart_block(7),4);
    }

    #[test]
    fn negative_chunk_samples_are_deterministic_across_independent_caches() {
        let world=DagWorld::new(-918273645).expect("pinned worldgen data");
        let mut a=NoiseBasedAquifer::new(&world,-1,-2,63,-64,384).unwrap();
        let mut b=NoiseBasedAquifer::new(&world,-1,-2,63,-64,384).unwrap();
        for (x,y,z) in [(-1,-1,-17),(-16,-64,-32),(-9,12,-21)] {
            let density=world.sample_router("final_density",x,y,z).unwrap() as f64;
            assert_eq!(a.compute_substance(x,y,z,density).unwrap(),b.compute_substance(x,y,z,density).unwrap());
        }
    }
}

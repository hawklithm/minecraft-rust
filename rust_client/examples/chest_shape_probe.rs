//! CPU-only production probe for the generated single-chest BSH2 shapes.
//!
//! Run with `MC_ASSETS=<candidate-profile>` and one JSON input argument:
//! `{ "states": [{ "name": "chest[facing=north,...]", "state": 123 }] }`.
//! The input state IDs must come from the pinned 26.3 native oracle. The probe
//! loads production assets, calls production `shape_quads` and `mesh_chunk`,
//! then verifies that every emitted mesh quad is the same geometry/UV/sprite
//! as the explicit shape (and not a greedy full-cube fallback).

use mc_client::renderer::shapes;
use mc_client::renderer::{mesher, pipeline};
use mc_client::world::{ChunkData, SectionData, World};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;

#[derive(Deserialize)]
struct Input {
    states: Vec<StateInput>,
}

#[derive(Deserialize)]
struct StateInput {
    name: String,
    state: u32,
}

fn normal(corners: [[f32; 3]; 4]) -> [f32; 3] {
    let a = [
        corners[1][0] - corners[0][0],
        corners[1][1] - corners[0][1],
        corners[1][2] - corners[0][2],
    ];
    let b = [
        corners[2][0] - corners[0][0],
        corners[2][1] - corners[0][1],
        corners[2][2] - corners[0][2],
    ];
    let n = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len == 0.0 {
        [0.0; 3]
    } else {
        [n[0] / len, n[1] / len, n[2] / len]
    }
}

fn mesh_position(v: &pipeline::BlockVertex) -> [f32; 3] {
    // Inverse of the production Pomme vertex encoding:
    // local = encoded * POS_RANGE(24) - POS_BIAS(4).
    [
        v.pos_xy[0] * 24.0 - 4.0,
        v.pos_z * 24.0 - 4.0,
        v.pos_xy[1] * 24.0 - 4.0,
    ]
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 0.00002
}

fn triangle_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ]
}

fn dir_normal(dir: u8) -> Option<[f32; 3]> {
    Some(match dir {
        1 => [-1.0, 0.0, 0.0],
        2 => [1.0, 0.0, 0.0],
        3 => [0.0, -1.0, 0.0],
        4 => [0.0, 1.0, 0.0],
        5 => [0.0, 0.0, -1.0],
        6 => [0.0, 0.0, 1.0],
        _ => return None,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: chest_shape_probe <native-states.json>")?;
    let input: Input = serde_json::from_slice(&fs::read(path)?)?;
    if input.states.len() != 16 {
        return Err(format!("expected 16 oracle states, got {}", input.states.len()).into());
    }
    let unique_ids: BTreeSet<u32> = input.states.iter().map(|s| s.state).collect();
    let unique_names: BTreeSet<&str> = input.states.iter().map(|s| s.name.as_str()).collect();
    if unique_ids.len() != 16 || unique_names.len() != 16 {
        return Err("oracle input must contain 16 unique names and state IDs".into());
    }
    if !shapes::shape_table_available() {
        return Err("production BSH2 shape table unavailable (check MC_ASSETS)".into());
    }
    let requested_assets = std::env::var("MC_ASSETS")?;
    let resolved_assets = mc_client::renderer::atlas::assets_dir()
        .ok_or("production atlas assets directory unresolved")?;
    let requested_canonical = fs::canonicalize(&requested_assets)?;
    let resolved_canonical = fs::canonicalize(&resolved_assets)?;
    if requested_canonical != resolved_canonical {
        return Err(format!(
            "asset loader resolved {:?}, but MC_ASSETS is {:?}",
            resolved_canonical, requested_canonical
        )
        .into());
    }

    let mut records = Vec::with_capacity(input.states.len());
    for item in input.states {
        let sid = shapes::shape_id(item.state);
        let expected = shapes::shape_quads(item.state, [8, 8, 8]);
        if sid == shapes::NO_SHAPE || !shapes::needs_boxes(item.state) || expected.is_empty() {
            return Err(format!(
                "{} state {} unexpectedly uses full-cube/no-shape path",
                item.name, item.state
            )
            .into());
        }

        // A single isolated state in an otherwise-air production ChunkData.
        // Its neighbors are air so no cullface may hide an expected quad.
        let mut sections: Vec<SectionData> = (0..24)
            .map(|_| SectionData {
                blocks: vec![0; 4096],
                biomes: vec![0; 64],
            })
            .collect();
        sections[4].blocks[((8usize << 4) | 8) << 4 | 8] = item.state;
        let chunk = ChunkData {
            x: 0,
            z: 0,
            min_y: -64,
            sections,
            heightmaps: Vec::new(),
            sky_light: Vec::new(),
            block_light: Vec::new(),
            sky_y_mask: 0,
            block_y_mask: 0,
            empty_sky_y_mask: 0,
            empty_block_y_mask: 0,
        };
        let mut world = World::new();
        world.insert_chunk(chunk.clone());
        let mesh = mesher::mesh_chunk(&chunk, &world);
        if mesh.quad_count() != expected.len() || mesh.vertices.len() != expected.len() * 4 {
            return Err(format!(
                "{} state {}: explicit {} quads but production mesh emitted {} ({} vertices)",
                item.name,
                item.state,
                expected.len(),
                mesh.quad_count(),
                mesh.vertices.len()
            )
            .into());
        }

        let mut quads_json = Vec::with_capacity(expected.len());
        for (i, q) in expected.iter().enumerate() {
            if q.uvs.iter().flatten().any(|uv| !(0.0..=1.0).contains(uv)) {
                return Err(format!(
                    "{} state {} quad {} has UV outside normalized range",
                    item.name, item.state, i
                )
                .into());
            }
            let actual = &mesh.vertices[i * 4..i * 4 + 4];
            let sprite_expected = q.tile as u32 | ((q.dir as u32) << pipeline::SPRITE_BITS);
            for c in 0..4 {
                let pos = mesh_position(&actual[c]);
                if (0..3).any(|axis| !close(pos[axis], q.corners[c][axis]))
                    || actual[c].uv != pipeline::pack_uv(q.uvs[c][0], q.uvs[c][1])
                    || actual[c].sprite != sprite_expected
                {
                    return Err(format!(
                        "{} state {} quad {} vertex {} differs between shape and production mesh",
                        item.name, item.state, i, c
                    )
                    .into());
                }
            }
            let index_slice = &mesh.indices[i * 6..i * 6 + 6];
            let vertex_base = (i * 4) as u32;
            if index_slice
                .iter()
                .any(|idx| *idx < vertex_base || *idx >= vertex_base + 4)
            {
                return Err(format!(
                    "{} state {} quad {} indices escape its four vertices",
                    item.name, item.state, i
                )
                .into());
            }
            let direction = dir_normal(q.dir).ok_or_else(|| format!("invalid q.dir {}", q.dir))?;
            let positions: Vec<[f32; 3]> = actual.iter().map(mesh_position).collect();
            let mut triangle_normals = Vec::with_capacity(2);
            for tri in index_slice.chunks_exact(3) {
                let a = positions[(tri[0] - vertex_base) as usize];
                let b = positions[(tri[1] - vertex_base) as usize];
                let c = positions[(tri[2] - vertex_base) as usize];
                let n = triangle_normal(a, b, c);
                let dot = n[0] * direction[0] + n[1] * direction[1] + n[2] * direction[2];
                if n.iter().all(|v| v.abs() < 1e-7) || dot <= 0.0 {
                    return Err(format!(
                        "{} state {} quad {} has degenerate/back-facing mesh triangle",
                        item.name, item.state, i
                    )
                    .into());
                }
                triangle_normals.push(n);
            }
            quads_json.push(json!({
                "corners": q.corners,
                "uvs": q.uvs,
                "normal": normal(q.corners),
                "dir": q.dir,
                "tint": q.tint,
                "shade": q.shade,
                "light": q.light,
                "tile": q.tile,
                "cull": q.cull,
                "mesh_indices": index_slice,
                "mesh_triangle_normals": triangle_normals,
                "mesh_vertices": actual.iter().map(|v| json!({
                    "position": mesh_position(v),
                    "uv_packed": v.uv,
                    "sprite_packed": v.sprite,
                    "origin": v.origin,
                })).collect::<Vec<Value>>(),
            }));
        }
        records.push(json!({
            "name": item.name,
            "state": item.state,
            "shape_id": sid,
            "needs_boxes": shapes::needs_boxes(item.state),
            "quad_count": expected.len(),
            "production_mesh_quad_count": mesh.quad_count(),
            "fullcube_fallback": false,
            "shape_mesh_vertices_match": true,
            "position_absolute_tolerance": 0.00002,
            "packed_uv_sprite_match": true,
            "quads": quads_json,
        }));
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "probe": "production_bsh2_shape_to_mesh",
            "mc_assets": requested_canonical,
            "resolved_assets": resolved_canonical,
            "states_checked": records.len(),
            "records": records,
            "scope": {
                "collision_selection": "unchanged full-cube/grid behavior; not tested or fixed by visual shape assets",
                "cull_neighbors": "all air for this probe; native neighbor occlusion behavior is outside the probe",
            }
        }))?
    );
    Ok(())
}

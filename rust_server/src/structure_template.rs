//! Structure template NBT format (L3-303 part 2), replicated from
//! `net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplate`
//! (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E24):
//!  - Tag names (StructureTemplate.java L75-85): "palette", "palettes",
//!    "entities", "blocks", "pos", "state", "nbt", "blockPos", "size".
//!  - save() (L614-660): empty template → "blocks"=[] + "palette"=[].
//!    Single palette → "blocks" = [{pos:[x,y,z], state:<id>, nbt?}],
//!    "palette" = [BlockState compound, ...]. Multi-palette → "blocks" as
//!    before (ids into the MAIN palette), "palettes" = [[states...], ...]
//!    with secondary palettes mapping onto main-palette ids.
//!  - BlockState compounds are NbtUtils.writeBlockState: {Name: string,
//!    <property>: string, ...}.
//!  - "size" = [x, y, z] int list; "entities" = [{pos:[x,y,z] (block int
//!    list), blockPos:[...], nbt:<entity tag>}].

use crate::nbt;
use crate::nbt::Compound;
use crate::nbt::Tag;

#[derive(Debug, Clone, PartialEq)]
pub struct BlockStateData {
    /// "minecraft:<path>" (the NBT `Name` field).
    pub name: String,
    /// Property key/value pairs (NBT string fields beyond Name).
    pub props: Vec<(String, String)>,
}

impl BlockStateData {
    pub fn to_tag(&self) -> Compound {
        let mut c = Compound::new();
        // 26.3 structure NBT encodes palette states as `id` + properties
        // (verified byte-wise in data/minecraft/structure/igloo/bottom.nbt);
        // older versions used `Name`.
        c.put_string("id", &self.name);
        for (k, v) in &self.props {
            c.put_string(k, v);
        }
        c
    }

    pub fn from_tag(c: &Compound) -> Option<BlockStateData> {
        let name = c.get_string("id").or_else(|| c.get_string("Name"))?.to_string();
        let mut props = Vec::new();
        for (k, v) in c.iter() {
            if k == "id" || k == "Name" {
                continue;
            }
            if let Tag::String(s) = v {
                props.push((k.clone(), s.clone()));
            }
        }
        Some(BlockStateData { name, props })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TemplateBlock {
    pub pos: (i32, i32, i32),
    pub state_id: i32,
    pub nbt: Option<Compound>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TemplateEntity {
    pub pos: (i32, i32, i32),
    pub block_pos: (i32, i32, i32),
    pub nbt: Compound,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StructureTemplate {
    pub size: (i32, i32, i32),
    /// Main palette (states referenced by block ids).
    pub palette: Vec<BlockStateData>,
    /// Secondary palettes (multi-palette templates only).
    pub extra_palettes: Vec<Vec<BlockStateData>>,
    pub blocks: Vec<TemplateBlock>,
    pub entities: Vec<TemplateEntity>,
}

fn int_list(x: i32, y: i32, z: i32) -> Tag {
    Tag::List(vec![Tag::Int(x), Tag::Int(y), Tag::Int(z)])
}

/// 26.3 stores `entities[].pos` as a list of **doubles** (world-space entity
/// position) while `blockPos` and `blocks[].pos` use int lists. Accept both so
/// real jar templates load; the entity fractional part is truncated (the Rust
/// template holder keeps integer positions, see acceptance A3).
fn read_number_list(tag: &Tag) -> Option<(i32, i32, i32)> {
    if let Tag::List(l) = tag {
        if l.len() == 3 {
            let mut v = [0i32; 3];
            for (i, t) in l.iter().enumerate() {
                v[i] = match t {
                    Tag::Int(x) => *x,
                    Tag::Double(x) => *x as i32,
                    Tag::Float(x) => *x as i32,
                    _ => return None,
                };
            }
            return Some((v[0], v[1], v[2]));
        }
    }
    None
}

fn read_int_list(tag: &Tag) -> Option<(i32, i32, i32)> {
    if let Tag::List(l) = tag {
        if l.len() == 3 {
            let mut v = [0i32; 3];
            for (i, t) in l.iter().enumerate() {
                if let Tag::Int(i32v) = t {
                    v[i] = *i32v;
                } else {
                    return None;
                }
            }
            return Some((v[0], v[1], v[2]));
        }
    }
    None
}

impl StructureTemplate {
    /// save() inverse (L614-660).
    pub fn save(&self) -> Compound {
        let mut tag = Compound::new();
        tag.put("size", int_list(self.size.0, self.size.1, self.size.2));
        if self.blocks.is_empty() && self.extra_palettes.is_empty() && self.palette.is_empty() {
            tag.put("blocks", Tag::List(Vec::new()));
            tag.put("palette", Tag::List(Vec::new()));
            return tag;
        }
        let mut block_list = Vec::new();
        for b in &self.blocks {
            let mut bt = Compound::new();
            bt.put("pos", int_list(b.pos.0, b.pos.1, b.pos.2));
            bt.put_int("state", b.state_id);
            if let Some(n) = &b.nbt {
                bt.put("nbt", Tag::Compound(n.clone()));
            }
            block_list.push(Tag::Compound(bt));
        }
        tag.put("blocks", Tag::List(block_list));
        if self.extra_palettes.is_empty() {
            let mut pl = Vec::new();
            for s in &self.palette {
                pl.push(Tag::Compound(s.to_tag()));
            }
            tag.put("palette", Tag::List(pl));
        } else {
            let mut outer = Vec::new();
            for pal in std::iter::once(&self.palette).chain(self.extra_palettes.iter()) {
                let mut inner = Vec::new();
                for s in pal {
                    inner.push(Tag::Compound(s.to_tag()));
                }
                outer.push(Tag::List(inner));
            }
            tag.put("palettes", Tag::List(outer));
        }
        if !self.entities.is_empty() {
            let mut el = Vec::new();
            for e in &self.entities {
                let mut et = Compound::new();
                et.put("pos", int_list(e.pos.0, e.pos.1, e.pos.2));
                et.put("blockPos", int_list(e.block_pos.0, e.block_pos.1, e.block_pos.2));
                et.put("nbt", Tag::Compound(e.nbt.clone()));
                el.push(Tag::Compound(et));
            }
            tag.put("entities", Tag::List(el));
        }
        tag
    }

    /// Load from a saved compound (read-side mirror of save()).
    pub fn load(tag: &Compound) -> Option<StructureTemplate> {
        let size = tag.get("size").and_then(read_int_list)?;
        let mut palette = Vec::new();
        let mut extra_palettes = Vec::new();
        if let Some(Tag::List(pl)) = tag.get("palette") {
            for t in pl {
                if let Tag::Compound(c) = t {
                    palette.push(BlockStateData::from_tag(c)?);
                }
            }
        }
        if let Some(Tag::List(outer)) = tag.get("palettes") {
            if let Some(Tag::List(main)) = outer.first() {
                for t in main {
                    if let Tag::Compound(c) = t {
                        palette.push(BlockStateData::from_tag(c)?);
                    }
                }
            }
            for t in outer.iter().skip(1) {
                if let Tag::List(inner) = t {
                    let mut pal = Vec::new();
                    for st in inner {
                        if let Tag::Compound(c) = st {
                            pal.push(BlockStateData::from_tag(c)?);
                        }
                    }
                    extra_palettes.push(pal);
                }
            }
        }
        let mut blocks = Vec::new();
        if let Some(Tag::List(bl)) = tag.get("blocks") {
            for t in bl {
                if let Tag::Compound(c) = t {
                    let pos = c.get("pos").and_then(read_int_list)?;
                    let state = c.get_int("state")?;
                    let nbt = c.get("nbt").and_then(|t| if let Tag::Compound(n) = t { Some(n.clone()) } else { None });
                    blocks.push(TemplateBlock { pos, state_id: state, nbt });
                }
            }
        }
        let mut entities = Vec::new();
        if let Some(Tag::List(el)) = tag.get("entities") {
            for t in el {
                if let Tag::Compound(c) = t {
                    let pos = c.get("pos").and_then(read_number_list)?;
                    let block_pos = c.get("blockPos").and_then(read_int_list)?;
                    let nbt = match c.get("nbt") {
                        Some(Tag::Compound(n)) => n.clone(),
                        _ => return None,
                    };
                    entities.push(TemplateEntity { pos, block_pos, nbt });
                }
            }
        }
        Some(StructureTemplate { size, palette, extra_palettes, blocks, entities })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn air() -> BlockStateData {
        BlockStateData { name: "minecraft:air".into(), props: Vec::new() }
    }
    fn brick() -> BlockStateData {
        BlockStateData { name: "minecraft:brick".into(), props: Vec::new() }
    }

    #[test]
    fn empty_template() {
        let t = StructureTemplate::default();
        let tag = t.save();
        assert!(tag.get("palette").is_some());
        assert!(tag.get("blocks").is_some());
        let back = StructureTemplate::load(&tag).unwrap();
        assert_eq!(back.palette.len(), 0);
        assert_eq!(back.blocks.len(), 0);
    }

    #[test]
    fn single_palette_round_trip() {
        let t = StructureTemplate {
            size: (4, 2, 4),
            palette: vec![air(), brick()],
            extra_palettes: Vec::new(),
            blocks: vec![
                TemplateBlock { pos: (0, 0, 0), state_id: 0, nbt: None },
                TemplateBlock { pos: (1, 1, 2), state_id: 1, nbt: None },
            ],
            entities: Vec::new(),
        };
        let bytes = nbt::to_bytes(&t.save(), "Structure");
        let (_name, back_tag) = nbt::from_bytes(&bytes).unwrap();
        let back = StructureTemplate::load(&back_tag).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn multi_palette_round_trip() {
        let t = StructureTemplate {
            size: (2, 1, 2),
            palette: vec![air(), brick()],
            extra_palettes: vec![vec![air(), BlockStateData { name: "minecraft:stone".into(), props: Vec::new() }]],
            blocks: vec![TemplateBlock { pos: (0, 0, 0), state_id: 1, nbt: None }],
            entities: Vec::new(),
        };
        let tag = t.save();
        assert!(tag.get("palettes").is_some());
        assert!(tag.get("palette").is_none());
        let back = StructureTemplate::load(&tag).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn block_state_props_round_trip() {
        let rotated = BlockStateData {
            name: "minecraft:torch".into(),
            props: vec![("facing".into(), "north".into())],
        };
        let c = rotated.to_tag();
        assert_eq!(c.get_string("id"), Some("minecraft:torch"));
        let back = BlockStateData::from_tag(&c).unwrap();
        assert_eq!(back, rotated);
    }

    #[test]
    fn entities_round_trip() {
        let mut en = Compound::new();
        en.put_string("id", "minecraft:skeleton");
        en.put_float("x", 1.5);
        let t = StructureTemplate {
            size: (8, 8, 8),
            palette: vec![air()],
            extra_palettes: Vec::new(),
            blocks: vec![TemplateBlock { pos: (0, 0, 0), state_id: 0, nbt: None }],
            entities: vec![TemplateEntity { pos: (3, 4, 5), block_pos: (3, 4, 5), nbt: en }],
        };
        let bytes = nbt::to_bytes(&t.save(), "Structure");
        let (_n, tag) = nbt::from_bytes(&bytes).unwrap();
        let back = StructureTemplate::load(&tag).unwrap();
        assert_eq!(back, t);
        assert_eq!(back.entities[0].nbt.get_string("id"), Some("minecraft:skeleton"));
    }
}

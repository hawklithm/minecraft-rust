//! Vanilla 26.3 defaults projected onto the thirteen modeled component codecs.
//! Only built-in immutable data is cached; user-created values are never interned.
use std::sync::OnceLock;
use crate::{Cursor, Patch, Value};
mod data { include!("item_prototypes_data.rs"); }
pub use data::ITEM_KEYS;
static PROTOTYPES: OnceLock<Vec<Patch>> = OnceLock::new();

/// Unknown IDs have no guessed fallback. AIR's item prototype is still present.
pub fn item(item: u32) -> Option<&'static Patch> {
    if item as usize >= ITEM_KEYS.len() { return None; }
    let all=PROTOTYPES.get_or_init(|| {
        let bytes=include_bytes!("item_prototypes.bin");
        data::OFFSETS.windows(2).map(|range| {
            let wire=&bytes[range[0]..range[1]];
            let mut cursor=Cursor::new(wire,0);
            let patch=cursor.patch().expect("generated built-in prototype must decode");
            assert_eq!(cursor.remaining(),0,"generated prototype has trailing bytes");
            assert!(patch.removed.is_empty(),"prototype contains a removal");
            patch
        }).collect()
    });
    all.get(item as usize)
}

impl Patch {
    pub fn effective_from<'a>(&'a self,id:u32,prototype:&'a Patch)->Option<&'a Value>{
        if self.removed.contains(&id) {None} else {self.added_value(id).or_else(||prototype.added_value(id))}
    }

    /// PatchedDataComponentMap.fromPatch/applyPatch drops additions equal to the
    /// prototype and removals for absent defaults. Raw wire patches remain raw
    /// until a runtime owner explicitly applies this normalization.
    pub fn normalize(&mut self,prototype:&Patch){
        self.added.retain(|id,value| prototype.added.get(id)!=Some(value));
        self.removed.retain(|id| prototype.added.contains_key(id));
    }
}

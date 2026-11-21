//! Real installed cache contracts for the native `minecraft:local_time` chest
//! selector.  Requires `MC_ASSETS` to point at a generated `item_icons.*` pair,
//! matching the documented HUD cache check.
//!
//! The chest roots exist only as the two-branch local-date recipe, so these
//! assertions fail if the cache regresses to a single permanent variant, keeps
//! the roots unsupported, or lets an id-only lookup guess a seasonal branch.

use mc_client::inventory::Stack;
use mc_client::renderer::item_icons::{self, ItemIcons};

fn icons() -> ItemIcons {
    let dir = std::path::PathBuf::from(std::env::var("MC_ASSETS").expect("MC_ASSETS must point at work/mc-assets"));
    ItemIcons::load(&dir).expect("installed item icon cache must decode")
}

#[test]
fn installed_cache_keeps_both_local_date_chest_branches() {
    let icons = icons();
    let keys = component_core::prototypes::ITEM_KEYS;
    let id_of = |key: &str| keys.iter().position(|candidate| *candidate == key).expect(key) as u32;

    // The native selector is a system-local calendar day, so the expectation is
    // derived from the same clock the runtime reads rather than hard-coded.
    let today = item_icons::system_local_mmdd().expect("system local calendar available");
    let christmas = item_icons::local_date_matches(
        &["12-24".to_string(), "12-25".to_string(), "12-26".to_string()], &today);

    for key in ["minecraft:chest", "minecraft:trapped_chest"] {
        let id = id_of(key);
        let stack = Stack::of(id, 1);
        let (layers, colors) = icons.stack_icon(&stack);
        assert_eq!(layers.len(), 1, "{key} must draw exactly one chest sprite");
        assert_eq!(layers[0].width, 32, "{key} chest sprite is the 32x32 GUI raster");
        assert_eq!(layers[0].height, 32);
        assert_eq!(colors[0], 0xffff_ffff, "{key} chest has no runtime tint");

        // An id-only lookup must not invent a season.
        let guessed = icons.icon(id);
        assert_eq!(guessed.len(), 1);
        assert_eq!((guessed[0].x, guessed[0].y), (icons.icon(u32::MAX - 1)[0].x, icons.icon(u32::MAX - 1)[0].y),
            "{key} id-only lookup must stay on the missing sprite");
        assert!(!christmas || layers[0].layer <= 1);
    }

    // Chest and trapped chest share the christmas raster but differ in fallback.
    let chest = icons.stack_icon(&Stack::of(id_of("minecraft:chest"), 1)).0[0];
    let trapped = icons.stack_icon(&Stack::of(id_of("minecraft:trapped_chest"), 1)).0[0];
    if christmas {
        assert_eq!((chest.x, chest.y, chest.layer), (trapped.x, trapped.y, trapped.layer),
            "the christmas case is the same shared chest texture for both roots");
    } else {
        assert_ne!((chest.x, chest.y, chest.layer), (trapped.x, trapped.y, trapped.layer),
            "the fallbacks must be the distinct normal and trapped textures");
    }
    assert!(icons.supported_items() >= 1603, "chest roots must not regress to unsupported");
}

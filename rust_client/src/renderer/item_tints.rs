//! Runtime colors consume effective stack components, never item-id guesses.
use crate::inventory::Stack;
#[path = "../potion_visual_data.rs"]
mod definitions;

/// Native Potion.calculate forces opaque after custom/base/effect/default color.
/// Unknown referenced definitions remain unsupported instead of guessing a hue.
pub fn potion_color(stack: &Stack, fallback: u32) -> Option<u32> {
    let Some(component_core::Value::Potion(contents)) = stack.effective_component(53) else {
        return Some(fallback | 0xff00_0000);
    };
    if let Some(color) = contents.color { return Some(color | 0xff00_0000); }
    let (mut red, mut green, mut blue, mut weight) = (0_i32, 0_i32, 0_i32, 0_i32);
    let mut add = |id: u32, amplifier: i32| -> Option<()> {
        let color = *definitions::EFFECT_COLORS.get(id as usize)?;
        let n = amplifier.clamp(0, 255) + 1;
        red = red.wrapping_add(n.wrapping_mul(((color >> 16) & 255) as i32));
        green = green.wrapping_add(n.wrapping_mul(((color >> 8) & 255) as i32));
        blue = blue.wrapping_add(n.wrapping_mul((color & 255) as i32));
        weight = weight.wrapping_add(n);
        Some(())
    };
    if let Some(id) = contents.potion {
        for &(effect, amplifier) in *definitions::POTION_EFFECTS.get(id as usize)? { add(effect, amplifier)?; }
    }
    for (effect, details) in &contents.effects {
        if details.particles { add(*effect, details.amplifier)?; }
    }
    if weight == 0 { return Some(fallback | 0xff00_0000); }
    Some(0xff00_0000 | ((red / weight) as u32) << 16 | ((green / weight) as u32) << 8 | (blue / weight) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_native_potion_tint_cases_match_real_component_wire() {
        let fixture:serde_json::Value=serde_json::from_str(include_str!("../../tests/data/native_potion_tints_26_3.json")).unwrap();
        let mut results=Vec::new();let mut failures=Vec::new();
        for row in fixture["items"].as_array().unwrap() {
            let text=row["patch"].as_str().unwrap();let bytes:Vec<u8>=(0..text.len()).step_by(2).map(|i|u8::from_str_radix(&text[i..i+2],16).unwrap()).collect();
            let mut cursor=component_core::Cursor::new(&bytes,0);let patch=cursor.patch().unwrap();assert_eq!(cursor.remaining(),0);
            let stack=Stack{item:row["item"].as_u64().unwrap()as u32,count:row["count"].as_u64().unwrap()as u32,damage:0,patch:std::sync::Arc::new(patch)};
            let actual=potion_color(&stack,row["default"].as_u64().unwrap()as u32);let matched=actual.map(u64::from)==row["argb"].as_u64();
            if !matched {failures.push(row["name"].clone());}
            results.push(serde_json::json!({"name":row["name"],"argb":actual,"matched":matched}));
        }
        assert_eq!(results.len(),556);
        if let Some(path)=std::env::var_os("MC_E256_TINT_RESULTS"){std::fs::write(path,serde_json::to_vec_pretty(&results).unwrap()).unwrap();}
        assert!(failures.is_empty(),"Native potion tint mismatch: {failures:?}");
    }
}

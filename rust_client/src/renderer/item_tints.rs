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

/// Native Dye.calculate: an effective DYED_COLOR wins; otherwise use its model default.
pub fn dye_color(stack: &Stack, fallback: u32) -> u32 {
    match stack.effective_component(47) {
        Some(component_core::Value::Color(color)) => color | 0xff00_0000,
        _ => fallback | 0xff00_0000,
    }
}

/// Native Firework.calculate averages the explosion's RGB colors, or uses its default.
pub fn firework_color(stack: &Stack, fallback: u32) -> u32 {
    let Some(component_core::Value::Firework(explosion)) = stack.effective_component(70) else {
        return fallback | 0xff00_0000;
    };
    if explosion.colors.is_empty() { return fallback | 0xff00_0000; }
    let (mut red, mut green, mut blue) = (0u32, 0u32, 0u32);
    for color in &explosion.colors {
        red += (color >> 16) & 255;
        green += (color >> 8) & 255;
        blue += color & 255;
    }
    let n = explosion.colors.len() as u32;
    0xff00_0000 | (red / n) << 16 | (green / n) << 8 | (blue / n)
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
    #[test]
    fn all_native_dye_and_firework_tint_cases_match_real_component_wire() {
        let fixture:serde_json::Value=serde_json::from_str(include_str!("../../tests/data/native_dye_firework_tints_26_3.json")).unwrap();
        let mut failures=Vec::new();
        for row in fixture["items"].as_array().unwrap() {
            let text=row["patch"].as_str().unwrap();let bytes:Vec<u8>=(0..text.len()).step_by(2).map(|i|u8::from_str_radix(&text[i..i+2],16).unwrap()).collect();
            let mut cursor=component_core::Cursor::new(&bytes,0);let patch=cursor.patch().unwrap();assert_eq!(cursor.remaining(),0);
            let stack=Stack{item:row["item"].as_u64().unwrap()as u32,count:1,damage:0,patch:std::sync::Arc::new(patch)};
            let fallback=row["default"].as_u64().unwrap()as u32;
            let actual=if row["item"].as_u64()==Some(1411){dye_color(&stack,fallback)}else{firework_color(&stack,fallback)};
            if u64::from(actual)!=row["argb"].as_u64().unwrap(){failures.push(row["name"].clone());}
        }
        assert!(failures.is_empty(),"Native dye/firework tint mismatch: {failures:?}");
    }
}

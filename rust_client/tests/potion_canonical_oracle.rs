use component_core::{component_ids::POTION_CONTENTS,value_hash::{self,RegistryNames,ReferenceRegistry},Value};
struct Context;
impl RegistryNames for Context{
    fn name(&self,registry:ReferenceRegistry,id:u32)->Option<&str>{
        match(registry,id){(ReferenceRegistry::MobEffect,0)=>Some("minecraft:speed"),_=>None}
    }
}
fn check(name:&str){
    let fixture:serde_json::Value=serde_json::from_str(include_str!("fixtures/potion_canonical_26_3.json")).unwrap();
    let row=fixture["cases"].as_array().unwrap().iter().find(|r|r["name"]==name).unwrap();
    assert_eq!(row["accepted"],true);
    let input=hex::decode(row["input_wire"].as_str().unwrap()).unwrap();let mut offset=0;
    let stack=component_core::read_stack(&input,&mut offset,1658).unwrap();assert_eq!(offset,input.len());
    let value=stack.patch.added_value(POTION_CONTENTS).unwrap();
    let Value::Potion(potion)=value else{panic!("potion shape")};
    let details=&potion.effects[0].1;
    assert_eq!(details.amplifier,row["amplifier"].as_i64().unwrap()as i32,"{name}: native MobEffectInstance clamps amplifier");
    assert_eq!(details.duration,row["duration"].as_i64().unwrap()as i32);
    assert!(details.hidden.is_none(),"{name}: PotionContents.customEffects copies public effects and strips hidden state");
    assert_eq!(value_hash::hash(POTION_CONTENTS,value,&Context).unwrap(),row["hash"].as_i64().unwrap()as u32);
    let mut output=Vec::new();component_core::write_stack_checked(&mut output,&stack,1658).unwrap();
    assert_eq!(hex::encode(output),row["canonical_wire"].as_str().unwrap());
}
#[test]fn official_hidden_potion_effect_is_canonicalized(){check("hidden_effect")}
#[test]fn official_amplifier_above_255_is_clamped(){check("amp_256")}
#[test]fn official_negative_amplifier_is_clamped(){check("amp_negative_one")}
#[test]fn official_max_signed_amplifier_is_clamped(){check("amp_signed_max")}
#[test]fn official_negative_duration_is_preserved(){check("amp_zero_negative_duration")}

#[test]
fn official_potion_hash_uses_the_copying_accessor_not_private_hidden_state(){
    use component_core::{EffectDetails,PotionContents};
    let value=Value::Potion(PotionContents{potion:None,color:None,name:None,effects:vec![(0,EffectDetails{
        amplifier:2,duration:20,ambient:false,particles:true,icon:true,
        hidden:Some(Box::new(EffectDetails{amplifier:0,duration:400,ambient:true,particles:false,icon:false,hidden:None})),
    })]});
    assert_eq!(value_hash::hash(POTION_CONTENTS,&value,&Context).unwrap(),(-815334379i32)as u32);
}

#[test]
fn official_potion_outputs_for_reverse_decode(){
    let fixture:serde_json::Value=serde_json::from_str(include_str!("fixtures/potion_canonical_26_3.json")).unwrap();
    let mut rows=Vec::new();
    for row in fixture["cases"].as_array().unwrap(){
        let input=hex::decode(row["input_wire"].as_str().unwrap()).unwrap();let mut offset=0;
        let stack=component_core::read_stack(&input,&mut offset,1658).unwrap();let mut out=Vec::new();
        component_core::write_stack_checked(&mut out,&stack,1658).unwrap();
        rows.push(serde_json::json!({"name":row["name"],"wire":hex::encode(out)}));
    }
    if let Ok(path)=std::env::var("MC_POTION_CANONICAL_ROUNDTRIP"){
        std::fs::write(path,serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    }
}

#[test]
fn production_cursor_decoder_normalizes_then_preserves_state_on_incomplete_hidden_data(){
    use mc_client::{inventory::InventoryState,packet_ids::CB_SET_CURSOR_ITEM};
    let fixture:serde_json::Value=serde_json::from_str(include_str!("fixtures/potion_canonical_26_3.json")).unwrap();
    let mut state=InventoryState::default();
    for row in fixture["cases"].as_array().unwrap(){
        let input=hex::decode(row["input_wire"].as_str().unwrap()).unwrap();
        state.apply_packet(CB_SET_CURSOR_ITEM,&input).unwrap();
        let expected=hex::decode(row["canonical_wire"].as_str().unwrap()).unwrap();let mut offset=0;
        let canonical=component_core::read_stack(&expected,&mut offset,1658).unwrap();
        assert_eq!(*state.player_carried.as_ref().unwrap().patch,canonical.patch);
        let before=state.clone();
        for end in 0..input.len(){
            assert!(state.apply_packet(CB_SET_CURSOR_ITEM,&input[..end]).is_err(),"{} prefix{end}",row["name"]);
            assert_eq!(state,before,"failed complete-packet decode must be atomic");
        }
        let mut trailing=input.clone();trailing.push(0);assert!(state.apply_packet(CB_SET_CURSOR_ITEM,&trailing).is_err());assert_eq!(state,before);
        state.apply_packet(CB_SET_CURSOR_ITEM,&expected).unwrap();
    }
}

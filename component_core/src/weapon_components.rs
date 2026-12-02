//! Typed, bounded codecs for the 26.3 weapon components used by spear attacks.
use std::collections::BTreeMap;
use crate::{
    consumable::{decode_sound_holder_wire_prefix, encode_sound_holder_wire, sound_holder_from_tag, sound_holder_to_tag},
    persistent::{RegistryIds}, value_hash::RegistryNames, Error, SoundEventHolder, Tag,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiercingWeapon {
    pub deals_knockback: bool,
    pub dismounts: bool,
    pub sound: Option<SoundEventHolder>,
    pub hit_sound: Option<SoundEventHolder>,
}

impl PiercingWeapon {
    pub fn decode_wire_prefix(bytes: &[u8]) -> Result<(Self, usize), Error> {
        let mut cursor = crate::Cursor::new(bytes, 0);
        // Netty ByteBuf.readBoolean is true for every non-zero byte.
        let deals_knockback = cursor.byte()? != 0;
        let dismounts = cursor.byte()? != 0;
        let sound = optional_sound(&mut cursor)?;
        let hit_sound = optional_sound(&mut cursor)?;
        Ok((Self { deals_knockback, dismounts, sound, hit_sound }, cursor.pos))
    }

    pub fn encode_wire_checked(&self) -> Result<Vec<u8>, Error> {
        let mut out = vec![self.deals_knockback as u8, self.dismounts as u8];
        for sound in [&self.sound, &self.hit_sound] {
            out.push(sound.is_some() as u8);
            if let Some(sound) = sound { out.extend(encode_sound_holder_wire(sound)?); }
        }
        Ok(out)
    }

    pub fn write_wire(&self, out: &mut Vec<u8>) {
        out.extend([self.deals_knockback as u8, self.dismounts as u8]);
        for sound in [&self.sound, &self.hit_sound] {
            out.push(sound.is_some() as u8);
            if let Some(sound) = sound { write_sound(sound, out); }
        }
    }

    pub fn encode_persistent(&self, context: &impl RegistryNames) -> Result<Tag, Error> {
        let mut fields = BTreeMap::new();
        if !self.deals_knockback { put(&mut fields, "deals_knockback", Tag::Byte(0)); }
        if self.dismounts { put(&mut fields, "dismounts", Tag::Byte(1)); }
        if let Some(sound) = &self.sound { put(&mut fields, "sound", sound_holder_to_tag(sound, context)?); }
        if let Some(sound) = &self.hit_sound { put(&mut fields, "hit_sound", sound_holder_to_tag(sound, context)?); }
        Ok(Tag::Compound(fields))
    }

    pub fn decode_persistent(tag: &Tag, context: &impl RegistryIds) -> Result<Self, Error> {
        let fields = compound(tag)?;
        reject_unknown(fields, &["deals_knockback", "dismounts", "sound", "hit_sound"])?;
        let deals_knockback = match get(fields, "deals_knockback") { Some(Tag::Byte(v)) => *v != 0, None => true, _ => return Err(Error::Invalid) };
        let dismounts = match get(fields, "dismounts") { Some(Tag::Byte(v)) => *v != 0, None => false, _ => return Err(Error::Invalid) };
        let sound = get(fields, "sound").map(|v| sound_holder_from_tag(v, context)).transpose()?;
        let hit_sound = get(fields, "hit_sound").map(|v| sound_holder_from_tag(v, context)).transpose()?;
        Ok(Self { deals_knockback, dismounts, sound, hit_sound })
    }
}

fn optional_sound(cursor: &mut crate::Cursor<'_>) -> Result<Option<SoundEventHolder>, Error> {
    let present = cursor.byte()?;
    if present == 0 { return Ok(None); }
    let remaining = cursor.remaining();
    let bytes = cursor.take(remaining)?;
    let (sound, consumed) = decode_sound_holder_wire_prefix(bytes)?;
    cursor.pos = cursor.pos.checked_sub(remaining - consumed).ok_or(Error::Invalid)?;
    Ok(Some(sound))
}

/// 26.3 AttackRange component values stored as raw FLOAT bits, preserving all
/// stream payloads while persistent CODEC validation enforces native ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttackRange {
    pub min_reach_bits: u32,
    pub max_reach_bits: u32,
    pub min_creative_reach_bits: u32,
    pub max_creative_reach_bits: u32,
    pub hitbox_margin_bits: u32,
    pub mob_factor_bits: u32,
}

impl AttackRange {
    pub const fn spear_default() -> Self { Self::new(2.0_f32.to_bits(), 4.5_f32.to_bits(), 2.0_f32.to_bits(), 6.5_f32.to_bits(), 0.125_f32.to_bits(), 0.5_f32.to_bits()) }
    pub const fn new(min_reach_bits: u32, max_reach_bits: u32, min_creative_reach_bits: u32, max_creative_reach_bits: u32, hitbox_margin_bits: u32, mob_factor_bits: u32) -> Self {
        Self { min_reach_bits, max_reach_bits, min_creative_reach_bits, max_creative_reach_bits, hitbox_margin_bits, mob_factor_bits }
    }
    pub fn min_reach(self) -> f32 { f32::from_bits(self.min_reach_bits) }
    pub fn max_reach(self) -> f32 { f32::from_bits(self.max_reach_bits) }
    pub fn min_creative_reach(self) -> f32 { f32::from_bits(self.min_creative_reach_bits) }
    pub fn max_creative_reach(self) -> f32 { f32::from_bits(self.max_creative_reach_bits) }
    pub fn hitbox_margin(self) -> f32 { f32::from_bits(self.hitbox_margin_bits) }
    pub fn mob_factor(self) -> f32 { f32::from_bits(self.mob_factor_bits) }
    pub fn decode_wire(cursor: &mut crate::Cursor<'_>) -> Result<Self, Error> {
        Ok(Self::new(cursor.f32()?.to_bits(), cursor.f32()?.to_bits(), cursor.f32()?.to_bits(), cursor.f32()?.to_bits(), cursor.f32()?.to_bits(), cursor.f32()?.to_bits()))
    }
    pub fn encode_wire(self, out: &mut Vec<u8>) {
        for bits in [self.min_reach_bits, self.max_reach_bits, self.min_creative_reach_bits, self.max_creative_reach_bits, self.hitbox_margin_bits, self.mob_factor_bits] { out.extend(bits.to_be_bytes()); }
    }
    pub fn encode_persistent(self) -> Result<Tag, Error> {
        let values = [self.min_reach(), self.max_reach(), self.min_creative_reach(), self.max_creative_reach(), self.hitbox_margin(), self.mob_factor()];
        let bounds = [(0.0,64.0),(0.0,64.0),(0.0,64.0),(0.0,64.0),(0.0,1.0),(0.0,2.0)];
        if values.iter().zip(bounds).any(|(v,(lo,hi))| !float_range_inclusive(*v,lo,hi)) { return Err(Error::Invalid); }
        let defaults = [0.0_f32.to_bits(),3.0_f32.to_bits(),0.0_f32.to_bits(),5.0_f32.to_bits(),0.3_f32.to_bits(),1.0_f32.to_bits()];
        let bits = [self.min_reach_bits,self.max_reach_bits,self.min_creative_reach_bits,self.max_creative_reach_bits,self.hitbox_margin_bits,self.mob_factor_bits];
        let names = ["min_reach","max_reach","min_creative_reach","max_creative_reach","hitbox_margin","mob_factor"];
        let mut fields=BTreeMap::new();
        for i in 0..6 { if bits[i] != defaults[i] { put(&mut fields,names[i],Tag::Float(bits[i])); } }
        Ok(Tag::Compound(fields))
    }
    pub fn decode_persistent(tag: &Tag) -> Result<Self, Error> {
        let fields=compound(tag)?;
        let names=["min_reach","max_reach","min_creative_reach","max_creative_reach","hitbox_margin","mob_factor"];
        reject_unknown(fields,&names)?;
        let defaults=[0.0_f32.to_bits(),3.0_f32.to_bits(),0.0_f32.to_bits(),5.0_f32.to_bits(),0.3_f32.to_bits(),1.0_f32.to_bits()];
        let bounds=[(0.0,64.0),(0.0,64.0),(0.0,64.0),(0.0,64.0),(0.0,1.0),(0.0,2.0)];
        let mut bits=defaults;
        for i in 0..6 { if let Some(value)=get(fields,names[i]) { bits[i]=float_bits(value)?; } }
        let values=bits.map(f32::from_bits);
        if values.iter().zip(bounds).any(|(v,(lo,hi))| !float_range_inclusive(*v,lo,hi)) { return Err(Error::Invalid); }
        Ok(Self::new(bits[0],bits[1],bits[2],bits[3],bits[4],bits[5]))
    }
}

fn key(s:&str)->Vec<u16>{s.encode_utf16().collect()}
fn put(map:&mut BTreeMap<Vec<u16>,Tag>,name:&str,value:Tag){map.insert(key(name),value);}
fn get<'a>(map:&'a BTreeMap<Vec<u16>,Tag>,name:&str)->Option<&'a Tag>{map.get(&key(name))}
fn compound(tag:&Tag)->Result<&BTreeMap<Vec<u16>,Tag>,Error>{if let Tag::Compound(v)=tag{Ok(v)}else{Err(Error::Invalid)}}
fn reject_unknown(fields:&BTreeMap<Vec<u16>,Tag>,allowed:&[&str])->Result<(),Error>{if fields.keys().any(|k|String::from_utf16(k).ok().map_or(true,|s|!allowed.contains(&s.as_str()))){Err(Error::Invalid)}else{Ok(())}}
fn float_bits(tag:&Tag)->Result<u32,Error>{Ok(match tag{Tag::Byte(v)=>(*v as f32).to_bits(),Tag::Short(v)=>(*v as f32).to_bits(),Tag::Int(v)=>(*v as f32).to_bits(),Tag::Long(v)=>(*v as f32).to_bits(),Tag::Float(v)=>*v,Tag::Double(v)=>(f64::from_bits(*v) as f32).to_bits(),_=>return Err(Error::Invalid)})}
fn float_range_inclusive(value:f32,min:f32,max:f32)->bool{
    value.is_finite() && value >= min && value <= max
        // Java Float.compare distinguishes -0.0 from +0.0; AttackRange lower bounds are +0.0.
        && !(value == min && min == 0.0 && value.to_bits() != min.to_bits())
}
fn write_varint(out:&mut Vec<u8>,mut value:u32){while value>=128{out.push(value as u8|0x80);value>>=7;}out.push(value as u8);}
fn write_sound(sound:&SoundEventHolder,out:&mut Vec<u8>){match sound{
    SoundEventHolder::Reference(id)=>write_varint(out,id.wrapping_add(1)),
    SoundEventHolder::Direct(sound)=>{write_varint(out,0);write_varint(out,sound.location.len() as u32);out.extend(sound.location.as_bytes());match sound.fixed_range_bits{Some(bits)=>{out.push(1);out.extend(bits.to_be_bytes());},None=>out.push(0)}}
}}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{component_ids::{ATTACK_RANGE, PIERCING_WEAPON}, Patch, Value, WireStack};
    use serde_json::{Map, Number, Value as Json};

    fn json_tag(tag:&Tag)->Json {
        match tag {
            Tag::Byte(v)=>Json::Number(Number::from(*v as i64)),
            Tag::Short(v)=>Json::Number(Number::from(*v as i64)),
            Tag::Int(v)=>Json::Number(Number::from(*v)),
            Tag::Long(v)=>Json::Number(Number::from(*v)),
            Tag::Float(bits)=>Json::Number(Number::from_f64(f32::from_bits(*bits) as f64).unwrap()),
            Tag::Double(bits)=>Json::Number(Number::from_f64(f64::from_bits(*bits)).unwrap()),
            Tag::String(value)=>Json::String(String::from_utf16(value).unwrap()),
            Tag::Bytes(values)=>Json::Array(values.iter().map(|v|Json::Number(Number::from(*v as i64))).collect()),
            Tag::Ints(values)=>Json::Array(values.iter().map(|v|Json::Number(Number::from(*v))).collect()),
            Tag::Longs(values)=>Json::Array(values.iter().map(|v|Json::Number(Number::from(*v))).collect()),
            Tag::List(_,values)=>Json::Array(values.iter().map(json_tag).collect()),
            Tag::Compound(values)=>Json::Object(values.iter().map(|(key,value)|
                (String::from_utf16(key).unwrap(),json_tag(value))).collect::<Map<_,_>>()),
        }
    }

    fn oracle_bytes(hex:&str)->Vec<u8>{
        hex.as_bytes().chunks_exact(2).map(|pair|u8::from_str_radix(std::str::from_utf8(pair).unwrap(),16).unwrap()).collect()
    }

    fn bytes_hex(bytes:&[u8])->String{use std::fmt::Write;let mut result=String::new();for byte in bytes{write!(&mut result,"{byte:02x}").unwrap();}result}

    fn sample_value(name:&str,item:u32,id:u32)->Value{
        if name.contains("default") {
            return crate::prototypes::item(item).unwrap().added_value(id).unwrap().clone();
        }
        match name {
            "piercing_override_direct_and_reference_holders" => Value::PiercingWeapon(PiercingWeapon {
                deals_knockback:false,dismounts:true,
                sound:Some(SoundEventHolder::Direct(crate::SoundEventData { location:"minecraft:test.direct_attack".into(),fixed_range_bits:Some(7.25f32.to_bits()) })),
                hit_sound:Some(SoundEventHolder::Reference(1531)),
            }),
            "attack_range_override" => Value::AttackRange(AttackRange::new(0.5f32.to_bits(),6.25f32.to_bits(),1.0f32.to_bits(),7.0f32.to_bits(),0.5f32.to_bits(),1.5f32.to_bits())),
            "attack_range_inclusive_boundaries" => Value::AttackRange(AttackRange::new(0.0f32.to_bits(),64.0f32.to_bits(),0.0f32.to_bits(),64.0f32.to_bits(),1.0f32.to_bits(),2.0f32.to_bits())),
            "attack_range_zero_boundaries" => Value::AttackRange(AttackRange::new(0.0f32.to_bits(),0.0f32.to_bits(),0.0f32.to_bits(),0.0f32.to_bits(),0.0f32.to_bits(),0.0f32.to_bits())),
            "attack_range_negative_zero_rejected" => Value::AttackRange(AttackRange::new((-0.0f32).to_bits(),3.0f32.to_bits(),0.0f32.to_bits(),5.0f32.to_bits(),0.3f32.to_bits(),1.0f32.to_bits())),
            "attack_range_over_max_rejected" => Value::AttackRange(AttackRange::new(0.0f32.to_bits(),64.01f32.to_bits(),0.0f32.to_bits(),5.0f32.to_bits(),0.3f32.to_bits(),1.0f32.to_bits())),
            _ => panic!("unhandled pinned oracle sample {name}"),
        }
    }

    fn persistent_component_json(id:u32,value:&Value,context:&crate::registry_context::RegistryContext)->Json{
        let mut patch=Patch::default();patch.set(id,value.clone());
        let Tag::Compound(fields)=crate::persistent::encode_patch(&patch,context).unwrap() else {panic!("persistent patch compound")};
        let component_name=format!("minecraft:{}",crate::component_ids::COMPONENT_PATHS[id as usize]);
        json_tag(fields.get(&key(&component_name)).unwrap())
    }

    #[test]
    fn piercing_weapon_wire_and_persistent_codecs_preserve_holders_and_defaults() {
        let value = PiercingWeapon {
            deals_knockback: true, dismounts: false,
            sound: Some(SoundEventHolder::Direct(crate::SoundEventData { location: "minecraft:test.attack".into(), fixed_range_bits: Some(4.0f32.to_bits()) })),
            hit_sound: Some(SoundEventHolder::Reference(3)),
        };
        let encoded=value.encode_wire_checked().unwrap();
        assert_eq!(PiercingWeapon::decode_wire_prefix(&encoded).unwrap(),(value.clone(),encoded.len()));
        let noncanonical_booleans=[0x02,0xff,0xff,0x01,0x02,0x01];
        assert_eq!(PiercingWeapon::decode_wire_prefix(&noncanonical_booleans),Ok((PiercingWeapon {
            deals_knockback:true,dismounts:true,sound:Some(SoundEventHolder::Reference(0)),hit_sound:Some(SoundEventHolder::Reference(0)),
        },noncanonical_booleans.len())));
        assert_eq!(PiercingWeapon::decode_wire_prefix(&[1,0,1]),Err(Error::Truncated));

        let ctx=crate::registry_context::RegistryContext::default();
        let ref_value=PiercingWeapon { sound: Some(SoundEventHolder::Reference(ctx.id_by_registry("minecraft:sound_event","minecraft:item.spear.attack").unwrap())), hit_sound: None, ..value.clone() };
        let tag=ref_value.encode_persistent(&ctx).unwrap();
        assert_eq!(PiercingWeapon::decode_persistent(&tag,&ctx).unwrap(),ref_value);
        assert_eq!(PiercingWeapon { deals_knockback:true,dismounts:false,sound:None,hit_sound:None }.encode_persistent(&ctx).unwrap(),Tag::Compound(BTreeMap::new()));
    }

    #[test]
    fn attack_range_stream_and_persistent_bounds_are_exact() {
        let range=AttackRange::spear_default();
        let mut wire=Vec::new(); range.encode_wire(&mut wire);
        assert_eq!(wire,[0x40,0,0,0,0x40,0x90,0,0,0x40,0,0,0,0x40,0xd0,0,0,0x3e,0,0,0,0x3f,0,0,0]);
        let mut cursor=crate::Cursor::new(&wire,0);
        assert_eq!(AttackRange::decode_wire(&mut cursor).unwrap(),range);
        assert_eq!(cursor.remaining(),0);
        let tag=range.encode_persistent().unwrap();
        assert_eq!(AttackRange::decode_persistent(&tag).unwrap(),range);
        let invalid=AttackRange::new((-0.1f32).to_bits(),0,0,0,0,0);
        assert_eq!(invalid.encode_persistent(),Err(Error::Invalid));
        let defaults=[0.0_f32.to_bits(),3.0_f32.to_bits(),0.0_f32.to_bits(),5.0_f32.to_bits(),0.3_f32.to_bits(),1.0_f32.to_bits()];
        let names=["min_reach","max_reach","min_creative_reach","max_creative_reach","hitbox_margin","mob_factor"];
        for index in 0..6 {
            let mut bits=defaults;bits[index]=(-0.0f32).to_bits();
            let negative_zero=AttackRange::new(bits[0],bits[1],bits[2],bits[3],bits[4],bits[5]);
            assert_eq!(negative_zero.encode_persistent(),Err(Error::Invalid),"encode {}",names[index]);
            let tag=Tag::Compound(BTreeMap::from([(key(names[index]),Tag::Float((-0.0f32).to_bits()))]));
            assert_eq!(AttackRange::decode_persistent(&tag),Err(Error::Invalid),"decode {}",names[index]);
        }
    }

    #[test]
    fn built_in_spear_prototypes_expose_typed_piercing_and_range() {
        let wood=crate::prototypes::item(1447).unwrap();
        let metal=crate::prototypes::item(1450).unwrap();
        let Value::PiercingWeapon(w)=wood.added_value(PIERCING_WEAPON).unwrap() else { panic!("wood spear piercing default") };
        let Value::PiercingWeapon(m)=metal.added_value(PIERCING_WEAPON).unwrap() else { panic!("iron spear piercing default") };
        assert!(w.deals_knockback && !w.dismounts);
        let registry=crate::registry_context::RegistryContext::default();
        assert_eq!(registry.id_by_registry("minecraft:sound_event","minecraft:item.spear.attack"),Some(1532));
        assert_eq!(registry.id_by_registry("minecraft:sound_event","minecraft:item.spear.hit"),Some(1531));
        assert_eq!(registry.id_by_registry("minecraft:sound_event","minecraft:item.spear_wood.attack"),Some(1535));
        assert_eq!(registry.id_by_registry("minecraft:sound_event","minecraft:item.spear_wood.hit"),Some(1534));
        assert_eq!(w.sound,Some(SoundEventHolder::Reference(crate::registry_context::RegistryContext::default().id_by_registry("minecraft:sound_event","minecraft:item.spear_wood.attack").unwrap())));
        assert_eq!(m.sound,Some(SoundEventHolder::Reference(crate::registry_context::RegistryContext::default().id_by_registry("minecraft:sound_event","minecraft:item.spear.attack").unwrap())));
        assert_eq!(w.encode_wire_checked().unwrap(),[1,0,1,0x80,0x0c,1,0xff,0x0b]);
        assert_eq!(m.encode_wire_checked().unwrap(),[1,0,1,0xfd,0x0b,1,0xfc,0x0b]);
        assert_eq!(wood.added_value(ATTACK_RANGE),Some(&Value::AttackRange(AttackRange::spear_default())));
        assert_eq!(crate::prototypes::item(1).unwrap().added_value(PIERCING_WEAPON),None);
        let mut patched=Patch::default();
        patched.remove(PIERCING_WEAPON);
        assert_eq!(patched.effective_from(PIERCING_WEAPON,wood),None);
    }

    #[test]
    fn checked_output_refuses_lossy_piercing_shapes() {
        let mut patch=Patch::default();
        patch.set(PIERCING_WEAPON,Value::PiercingWeapon(PiercingWeapon {
            deals_knockback:true,dismounts:false,
            sound:Some(SoundEventHolder::Reference(1532)),hit_sound:Some(SoundEventHolder::Reference(1531)),
        }));
        let stack=WireStack { item:Some(1),count:1,patch:patch.clone() };
        assert!(crate::encoded_stack_len(&stack,1658).is_ok());
        let mut out=Vec::new();
        crate::write_stack_checked(&mut out,&stack,1658).unwrap();
        let mut offset=0;
        assert_eq!(crate::read_stack(&out,&mut offset,1658).unwrap(),stack);
        patch.set(PIERCING_WEAPON,Value::Int(1));
        let invalid=WireStack { item:Some(1),count:1,patch };
        assert_eq!(crate::encoded_stack_len(&invalid,1658),Err(Error::Invalid));
        assert_eq!(crate::write_stack_checked(&mut Vec::new(),&invalid,1658),Err(Error::Invalid));
    }

    #[test]
    fn persistent_patch_round_trips_typed_weapon_components() {
        let ctx=crate::registry_context::RegistryContext::default();
        let sound=ctx.id_by_registry("minecraft:sound_event","minecraft:item.spear.attack").unwrap();
        let mut patch=Patch::default();
        patch.set(PIERCING_WEAPON,Value::PiercingWeapon(PiercingWeapon { deals_knockback:true,dismounts:false,sound:Some(SoundEventHolder::Reference(sound)),hit_sound:None }));
        patch.set(ATTACK_RANGE,Value::AttackRange(AttackRange::spear_default()));
        let tag=crate::persistent::encode_patch(&patch,&ctx).unwrap();
        let restored=crate::persistent::decode_patch(&tag,&ctx).unwrap();
        assert_eq!(restored,patch);
        for id in [PIERCING_WEAPON,ATTACK_RANGE] {
            assert_eq!(crate::value_hash::hash(id,patch.added_value(id).unwrap(),&ctx),crate::value_hash::hash(id,restored.added_value(id).unwrap(),&ctx));
        }
    }

    #[test]
    fn pinned_26_3_java_weapon_oracle_matches_prototypes_wire_persistence_hash_and_normalization() {
        let fixture:Json=serde_json::from_str(include_str!("../../work/piercing_attack_range_26_3_oracle.json")).unwrap();
        assert_eq!(fixture["pinned_server_jar_sha256"],"a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6");
        assert!(fixture["java_runtime_version"].as_str().unwrap().starts_with("25."));
        let context=crate::registry_context::RegistryContext::default();
        let values=fixture["values"].as_array().unwrap();
        assert_eq!(values.len(),20,"one Java oracle case for each spear default and override/boundary");
        for row in values {
            let name=row["name"].as_str().unwrap();
            let item_key=row["item"].as_str().unwrap();
            let item=crate::prototypes::ITEM_KEYS.iter().position(|v|*v==item_key).unwrap() as u32;
            let id=match row["component"].as_str().unwrap(){"minecraft:piercing_weapon"=>PIERCING_WEAPON,"minecraft:attack_range"=>ATTACK_RANGE,_=>panic!("unexpected oracle component")};
            let value=sample_value(name,item,id);

            let patch_wire=oracle_bytes(row["patch_wire_hex"].as_str().unwrap());
            let mut cursor=crate::Cursor::new(&patch_wire,0);
            let patch=cursor.patch().unwrap();
            assert_eq!(cursor.remaining(),0,"wire {name}");
            assert_eq!(patch.added_value(id),Some(&value),"decode {name}");
            let mut reencoded=Vec::new();crate::write_patch(&mut reencoded,&patch);
            assert_eq!(bytes_hex(&reencoded),row["patch_wire_hex"].as_str().unwrap(),"wire encode {name}");
            let stack=WireStack { item:Some(item),count:1,patch:patch.clone() };
            let mut stack_wire=Vec::new();crate::write_stack_checked(&mut stack_wire,&stack,crate::prototypes::ITEM_KEYS.len() as u32).unwrap();
            let mut offset=0;assert_eq!(crate::read_stack(&stack_wire,&mut offset,crate::prototypes::ITEM_KEYS.len() as u32).unwrap(),stack,"stack path {name}");
            assert_eq!(offset,stack_wire.len());

            match row.get("persistent_json") {
                Some(expected) => {
                    assert_eq!(persistent_component_json(id,&value,&context),*expected,"persistent {name}");
                    let hash=crate::value_hash::hash(id,&value,&context).unwrap();
                    assert_eq!(hash as i32,row["hash_crc32c"].as_i64().unwrap() as i32,"HashOps CRC32C {name}");
                    let restored=crate::persistent::decode_patch(&crate::persistent::encode_patch(&patch,&context).unwrap(),&context).unwrap();
                    assert_eq!(restored.added_value(id),Some(&value),"persistent readback {name}");
                }
                None => {
                    assert!(row["persistent_error"].as_str().is_some());
                    assert!(row["hash_error"].as_str().is_some());
                    assert!(crate::persistent::encode_patch(&patch,&context).is_err(),"persistent boundary {name}");
                    assert!(crate::value_hash::hash(id,&value,&context).is_err(),"hash boundary {name}");
                }
            }
        }

        for row in fixture["normalization"].as_array().unwrap() {
            let item_key=row["item"].as_str().unwrap();
            let item=crate::prototypes::ITEM_KEYS.iter().position(|v|*v==item_key).unwrap() as u32;
            let id=match row["component"].as_str().unwrap(){"minecraft:piercing_weapon"=>PIERCING_WEAPON,"minecraft:attack_range"=>ATTACK_RANGE,_=>panic!("unexpected normalization component")};
            let prototype=crate::prototypes::item(item).unwrap();
            let default=prototype.added_value(id).unwrap().clone();
            let mut default_add=Patch::default();default_add.set(id,default);
            default_add.normalize(prototype);
            assert_eq!(default_add.added.is_empty()&&default_add.removed.is_empty(),row["default_addition_normalized_empty"].as_bool().unwrap(),"default normalize {}",row["name"]);

            let override_value=sample_value(if id==PIERCING_WEAPON{"piercing_override_direct_and_reference_holders"}else{"attack_range_override"},item,id);
            let mut override_patch=Patch::default();override_patch.set(id,override_value);
            let before=crate::persistent::encode_patch(&override_patch,&context).unwrap();
            override_patch.normalize(prototype);
            assert_eq!(crate::persistent::encode_patch(&override_patch,&context).unwrap(),before,"override normalization {}",row["name"]);
            assert_eq!(row["override_addition_snbt"],row["override_addition_normalized_snbt"]);

            let mut removal=Patch::default();removal.remove(id);
            let before=crate::persistent::encode_patch(&removal,&context).unwrap();
            removal.normalize(prototype);
            assert!(removal.removed.contains(&id),"removal normalization {}",row["name"]);
            assert_eq!(crate::persistent::encode_patch(&removal,&context).unwrap(),before,"removal persistence {}",row["name"]);
            assert_eq!(row["removal_snbt"],row["removal_normalized_snbt"]);
        }
    }
}

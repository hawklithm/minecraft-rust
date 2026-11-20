use component_core::{Cursor,hash_ops};
fn rows()->Vec<serde_json::Value>{serde_json::from_str(include_str!("fixtures/nbt_canonical_26_3.json")).unwrap()}
fn check(name:&str){
    let cases=rows();let row=cases.iter().find(|r|r["name"]==name).unwrap();
    let input=row.get("input_wire").unwrap_or(&row["network_wire"]);
    let wire=hex::decode(input.as_str().unwrap()).unwrap();let mut cursor=Cursor::new(&wire,0);
    let tag=cursor.nbt().unwrap();assert_eq!(cursor.remaining(),0);
    assert_eq!(hash_ops::nbt(&tag).unwrap(),row["hash"].as_i64().unwrap()as u32,"{name} native NbtOps semantics");
    let mut output=Vec::new();component_core::write_nbt_checked(&mut output,&tag).unwrap();
    assert_eq!(hex::encode(output),row["network_wire"].as_str().unwrap(),"{name} native network canonical form");
}
macro_rules! case{($name:ident)=>{#[test]fn $name(){check(stringify!($name))}}}
case!(mixed_string_int);
case!(mixed_byte_string_compound);
case!(compound_empty_key_list);
case!(compound_empty_key_two_fields_mixed);
case!(nested_mixed);
case!(unpaired_string);
case!(unpaired_compound_key);
case!(float_negative_zero);
case!(double_negative_zero);
case!(float_nan_payload);
case!(double_nan_payload);
case!(empty_list_declared_long);
case!(duplicate_compound_key);
case!(wire_compound_wrapper_list);

#[test]
fn file_and_named_outputs_match_native_dataoutput_semantics(){
    use component_core::{Tag,write_nbt_file_checked,write_named_nbt_file_checked,read_named_nbt};
    let mut rewritten=Vec::new();
    for row in rows(){
        let input=hex::decode(row.get("input_wire").unwrap_or(&row["network_wire"]).as_str().unwrap()).unwrap();
        let tag=Cursor::new(&input,0).nbt().unwrap();
        let mut network=Vec::new();component_core::write_nbt_checked(&mut network,&tag).unwrap();
        let mut file=Vec::new();write_nbt_file_checked(&mut file,&tag).unwrap();
        assert_eq!(hex::encode(&file),row["file_wire"].as_str().unwrap(),"{} file",row["name"]);
        let root=Tag::Compound([("value".encode_utf16().collect(),tag)].into());
        let mut named=Vec::new();write_named_nbt_file_checked(&mut named,&[],&root).unwrap();
        assert_eq!(hex::encode(&named),row["named_file_wire"].as_str().unwrap(),"{} named",row["name"]);
        let mut offset=0;let(name,restored)=read_named_nbt(&named,&mut offset).unwrap();assert!(name.is_empty());assert_eq!(offset,named.len());
        let mut again=Vec::new();write_named_nbt_file_checked(&mut again,&name,&restored).unwrap();assert_eq!(again,named);
        rewritten.push(serde_json::json!({"name":row["name"],"wire":hex::encode(network),"file_wire":hex::encode(file),"named_file_wire":hex::encode(named)}));
    }
    if let Ok(path)=std::env::var("MC_NBT_CANONICAL_ROUNDTRIP"){std::fs::write(path,serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();}
}

#[test]
fn native_named_utf16_limits_are_transactional(){
    use component_core::{Tag,Error,write_named_nbt_file_checked,read_named_nbt};
    let fixtures:serde_json::Value=serde_json::from_str(include_str!("fixtures/nbt_named_limits_26_3.json")).unwrap();
    for row in fixtures.as_array().unwrap(){
        let name=if row["name"]=="unpaired_root"{vec![0xd800,0,0xdc00]}else{vec![0;row["units"].as_u64().unwrap()as usize]};
        let mut out=vec![42];let result=write_named_nbt_file_checked(&mut out,&name,&Tag::Compound(Default::default()));
        if row["accepted"]==false{assert_eq!(result,Err(Error::Limit));assert_eq!(out,[42]);continue;}
        result.unwrap();assert_eq!(out.len()-1,row["encoded_bytes"].as_u64().unwrap()as usize);
        if let Some(wire)=row.get("wire"){assert_eq!(hex::encode(&out[1..]),wire.as_str().unwrap());}
        let mut offset=1;let(actual,_)=read_named_nbt(&out,&mut offset).unwrap();assert_eq!(actual,name);assert_eq!(offset,out.len());
    }
    let mut out=vec![42];assert_eq!(write_named_nbt_file_checked(&mut out,&[],&Tag::Int(1)),Err(Error::Invalid));assert_eq!(out,[42]);
}

#[test]
fn named_decoder_commits_offsets_only_after_complete_bounded_roots(){
    for row in rows(){
        let bytes=hex::decode(row["named_file_wire"].as_str().unwrap()).unwrap();
        for end in 0..bytes.len(){let mut offset=0;assert!(component_core::read_named_nbt(&bytes[..end],&mut offset).is_err());assert_eq!(offset,0);}
    }
}

#[test]
fn native_list_wrappers_count_towards_wire_depth_and_byte_budgets(){
    use component_core::{Tag,Error,write_nbt_checked};
    let mut tag=Tag::Int(1);
    for _ in 0..24{tag=Tag::list(vec![Tag::Compound([(Vec::new(),tag)].into())]);}
    let mut out=vec![42];assert_eq!(write_nbt_checked(&mut out,&tag),Err(Error::Limit));assert_eq!(out,[42]);
    let malformed=Tag::List(1,vec![Tag::Int(1)]);assert_eq!(write_nbt_checked(&mut out,&malformed),Err(Error::Invalid));assert_eq!(out,[42]);
}

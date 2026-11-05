//! Ordered NBT compound with typed accessors, mirroring `net.minecraft.nbt.CompoundTag`
//! (put*/get*O* surface, L235-L401).

use crate::nbt::Tag;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Compound {
    entries: BTreeMap<String, Tag>,
}

impl Compound {
    pub fn new() -> Self {
        Self::default()
    }

    // ---- writers -------------------------------------------------------
    pub fn put(&mut self, name: &str, tag: Tag) -> &mut Self {
        self.entries.insert(name.to_string(), tag);
        self
    }
    pub fn put_byte(&mut self, n: &str, v: i8) -> &mut Self { self.put(n, Tag::Byte(v)) }
    pub fn put_short(&mut self, n: &str, v: i16) -> &mut Self { self.put(n, Tag::Short(v)) }
    pub fn put_int(&mut self, n: &str, v: i32) -> &mut Self { self.put(n, Tag::Int(v)) }
    pub fn put_long(&mut self, n: &str, v: i64) -> &mut Self { self.put(n, Tag::Long(v)) }
    pub fn put_float(&mut self, n: &str, v: f32) -> &mut Self { self.put(n, Tag::Float(v)) }
    pub fn put_double(&mut self, n: &str, v: f64) -> &mut Self { self.put(n, Tag::Double(v)) }
    pub fn put_string(&mut self, n: &str, v: &str) -> &mut Self {
        self.put(n, Tag::String(v.to_string()))
    }
    pub fn put_bool(&mut self, n: &str, v: bool) -> &mut Self {
        self.put(n, Tag::Byte(if v { 1 } else { 0 }))
    }
    pub fn put_byte_array(&mut self, n: &str, v: Vec<i8>) -> &mut Self { self.put(n, Tag::ByteArray(v)) }
    pub fn put_int_array(&mut self, n: &str, v: Vec<i32>) -> &mut Self { self.put(n, Tag::IntArray(v)) }
    pub fn put_long_array(&mut self, n: &str, v: Vec<i64>) -> &mut Self { self.put(n, Tag::LongArray(v)) }
    pub fn put_list(&mut self, n: &str, v: Vec<Tag>) -> &mut Self { self.put(n, Tag::List(v)) }
    pub fn put_compound(&mut self, n: &str, v: Compound) -> &mut Self { self.put(n, Tag::Compound(v)) }

    // ---- generic access -------------------------------------------------
    pub fn get(&self, name: &str) -> Option<&Tag> { self.entries.get(name) }
    pub fn contains(&self, name: &str) -> bool { self.entries.contains_key(name) }
    pub fn remove(&mut self, name: &str) -> Option<Tag> { self.entries.remove(name) }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Tag)> { self.entries.iter() }
    pub fn keys(&self) -> impl Iterator<Item = &String> { self.entries.keys() }

    // ---- typed access (vanilla `getXOr` semantics) ----------------------
    pub fn get_byte(&self, n: &str) -> Option<i8> {
        match self.entries.get(n) { Some(Tag::Byte(v)) => Some(*v), _ => None }
    }
    pub fn get_short(&self, n: &str) -> Option<i16> {
        match self.entries.get(n) { Some(Tag::Short(v)) => Some(*v), _ => None }
    }
    pub fn get_int(&self, n: &str) -> Option<i32> {
        match self.entries.get(n) { Some(Tag::Int(v)) => Some(*v), _ => None }
    }
    pub fn get_long(&self, n: &str) -> Option<i64> {
        match self.entries.get(n) { Some(Tag::Long(v)) => Some(*v), _ => None }
    }
    pub fn get_float(&self, n: &str) -> Option<f32> {
        match self.entries.get(n) { Some(Tag::Float(v)) => Some(*v), _ => None }
    }
    pub fn get_double(&self, n: &str) -> Option<f64> {
        match self.entries.get(n) { Some(Tag::Double(v)) => Some(*v), _ => None }
    }
    pub fn get_string(&self, n: &str) -> Option<&str> {
        match self.entries.get(n) { Some(Tag::String(v)) => Some(v.as_str()), _ => None }
    }
    pub fn get_bool(&self, n: &str) -> Option<bool> { self.get_byte(n).map(|v| v != 0) }
    pub fn get_compound(&self, n: &str) -> Option<&Compound> {
        match self.entries.get(n) { Some(Tag::Compound(v)) => Some(v), _ => None }
    }
    pub fn get_list(&self, n: &str) -> Option<&Vec<Tag>> {
        match self.entries.get(n) { Some(Tag::List(v)) => Some(v), _ => None }
    }
    pub fn get_byte_array(&self, n: &str) -> Option<&Vec<i8>> {
        match self.entries.get(n) { Some(Tag::ByteArray(v)) => Some(v), _ => None }
    }
    pub fn get_int_array(&self, n: &str) -> Option<&Vec<i32>> {
        match self.entries.get(n) { Some(Tag::IntArray(v)) => Some(v), _ => None }
    }
    pub fn get_long_array(&self, n: &str) -> Option<&Vec<i64>> {
        match self.entries.get(n) { Some(Tag::LongArray(v)) => Some(v), _ => None }
    }

    // ---- vanilla convenience defaults -----------------------------------
    pub fn get_int_or(&self, n: &str, d: i32) -> i32 { self.get_int(n).unwrap_or(d) }
    pub fn get_long_or(&self, n: &str, d: i64) -> i64 { self.get_long(n).unwrap_or(d) }
    pub fn get_string_or<'a>(&'a self, n: &str, d: &'a str) -> &'a str {
        self.get_string(n).unwrap_or(d)
    }
    pub fn get_compound_owned(&self, n: &str) -> Compound {
        self.get_compound(n).cloned().unwrap_or_default()
    }

    /// Merge `other` into self (ListTag merge appends, CompoundTag merge recurses) —
    /// mirrors `CompoundTag#merge`.
    pub fn merge(&mut self, other: &Compound) -> &mut Self {
        for (k, v) in other.iter() {
            let merged = match (self.entries.get(k), v) {
                (Some(Tag::List(a)), Tag::List(b)) => {
                    let mut out = a.clone();
                    out.extend(b.iter().cloned());
                    Tag::List(out)
                }
                (Some(Tag::Compound(a)), Tag::Compound(b)) => {
                    let mut a = a.clone();
                    a.merge(b);
                    Tag::Compound(a)
                }
                _ => v.clone(),
            };
            self.entries.insert(k.clone(), merged);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_accessors_and_defaults() {
        let mut c = Compound::new();
        c.put_int("hp", 20).put_bool("on_ground", true).put_string("id", "minecraft:stone");
        assert_eq!(c.get_int("hp"), Some(20));
        assert_eq!(c.get_int_or("missing", -1), -1);
        assert_eq!(c.get_bool("on_ground"), Some(true));
        assert_eq!(c.get_string_or("id", ""), "minecraft:stone");
        assert_eq!(c.len(), 3);
        assert!(c.contains("hp"));
        c.remove("hp");
        assert!(!c.contains("hp"));
    }

    #[test]
    fn merge_recurses_compounds_and_appends_lists() {
        let mut a = Compound::new();
        let mut inner_a = Compound::new();
        inner_a.put_int("x", 1);
        a.put_compound("n", inner_a);
        a.put_list("l", vec![Tag::Int(1)]);

        let mut b = Compound::new();
        let mut inner_b = Compound::new();
        inner_b.put_int("y", 2);
        b.put_compound("n", inner_b);
        b.put_list("l", vec![Tag::Int(2)]);

        a.merge(&b);
        let n = a.get_compound("n").unwrap();
        assert_eq!(n.get_int("x"), Some(1));
        assert_eq!(n.get_int("y"), Some(2));
        assert_eq!(a.get_list("l").unwrap().len(), 2);
    }
}
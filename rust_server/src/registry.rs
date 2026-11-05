//! Registry infrastructure, replicated from `net.minecraft.resources.Identifier`,
//! `ResourceKey`, `Registry`/`MappedRegistry` (see work/FINDINGS_LEDGER.md E16).
//!
//! `Identifier` validation (Identifier.java L246-L295):
//!   path      := `[a-z0-9_\-/.]*`  (must be non-empty when built, vanilla allows empty only internally)
//!   namespace := `[a-z0-9_.-]*`, rejected if exactly `".."`
//!   `bySeparator`: no ':' -> default namespace "minecraft"; leading ':' -> default namespace.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Eq)]
pub struct Identifier {
    namespace: String,
    path: String,
}

fn valid_path_char(c: char) -> bool {
    matches!(c, '_' | '-' | '/') || c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.'
}

fn valid_namespace_char(c: char) -> bool {
    matches!(c, '_' | '-' | '.') || c.is_ascii_lowercase() || c.is_ascii_digit()
}

pub fn is_valid_path(p: &str) -> bool {
    p.chars().all(valid_path_char)
}

pub fn is_valid_namespace(ns: &str) -> bool {
    if ns == ".." {
        return false;
    }
    ns.chars().all(valid_namespace_char)
}

impl Identifier {
    /// `Identifier.fromNamespaceAndPath` — panics on invalid input like the vanilla
    /// constructor's assertions do at call sites that pass literals.
    pub fn of(namespace: &str, path: &str) -> Result<Self, IdentifierError> {
        if !is_valid_namespace(namespace) {
            return Err(IdentifierError::BadNamespace(namespace.to_string(), path.to_string()));
        }
        if !is_valid_path(path) {
            return Err(IdentifierError::BadPath(namespace.to_string(), path.to_string()));
        }
        Ok(Identifier { namespace: namespace.to_string(), path: path.to_string() })
    }

    /// Trusted constructor for compile-time literals (no validation).
    pub fn literal(namespace: &'static str, path: &'static str) -> Self {
        Identifier { namespace: namespace.to_string(), path: path.to_string() }
    }

    /// `Identifier.parse` / `bySeparator(':')`.
    pub fn parse(s: &str) -> Result<Self, IdentifierError> {
        Self::try_parse(s).ok_or_else(|| IdentifierError::Invalid(s.to_string()))
    }

    /// `Identifier.tryParse` (L68) — returns None for invalid input.
    pub fn try_parse(s: &str) -> Option<Self> {
        match s.find(':') {
            Some(idx) => {
                let (ns, rest) = s.split_at(idx);
                let path = &rest[1..];
                if !is_valid_path(path) {
                    return None;
                }
                if idx == 0 {
                    return Some(Identifier { namespace: "minecraft".into(), path: path.into() });
                }
                if !is_valid_namespace(ns) {
                    return None;
                }
                Some(Identifier { namespace: ns.into(), path: path.into() })
            }
            None => {
                if !is_valid_path(s) {
                    return None;
                }
                Some(Identifier { namespace: "minecraft".into(), path: s.into() })
            }
        }
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn with_prefix(&self, prefix: &str) -> Identifier {
        Identifier {
            namespace: self.namespace.clone(),
            path: format!("{}/{}", prefix, self.path),
        }
    }

    pub fn with_default_namespace(&self, ns: &str) -> Identifier {
        if self.namespace == "minecraft" {
            Identifier { namespace: ns.to_string(), path: self.path.clone() }
        } else {
            self.clone()
        }
    }

    /// `toString`-derived name mangling (L187: replace(':','/') with '_').
    pub fn to_mangled(&self) -> String {
        self.to_string().replace('/', "_").replace(':', "_")
    }
}

impl fmt::Display for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.namespace, self.path)
    }
}

impl PartialEq for Identifier {
    fn eq(&self, other: &Self) -> bool {
        self.namespace == other.namespace && self.path == other.path
    }
}

impl Hash for Identifier {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.namespace.hash(state);
        self.path.hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentifierError {
    BadNamespace(String, String),
    BadPath(String, String),
    Invalid(String),
}

// ---------------------------------------------------------------------------
// ResourceKey
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResourceKey {
    registry: Identifier,
    location: Identifier,
}

impl ResourceKey {
    pub fn create(registry: Identifier, location: Identifier) -> Self {
        ResourceKey { registry, location }
    }
    /// `ResourceKey.createRegistryKey`.
    pub fn registry_key(registry: Identifier) -> Self {
        ResourceKey { location: registry.clone(), registry }
    }
    pub fn with_suffix(&self, suffix: &str) -> Identifier {
        Identifier {
            namespace: self.location.namespace.clone(),
            path: format!("{}.{}", self.location.path, suffix),
        }
    }
    pub fn registry(&self) -> &Identifier {
        &self.registry
    }
    pub fn location(&self) -> &Identifier {
        &self.location
    }
}

impl fmt::Display for ResourceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ResourceKey[{} / {}]", self.registry, self.location)
    }
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum RegistryError {
    Frozen,
    Duplicate(String),
    Missing(String),
}

/// Insertion-ordered registry with id assignment, mirroring `MappedRegistry`
/// (ids are assigned in registration order; iteration follows that order).
#[derive(Debug, Clone)]
pub struct Registry<T> {
    name: Identifier,
    entries: Vec<(Identifier, T)>,
    by_id: HashMap<Identifier, usize>,
    frozen: bool,
}

impl<T> Registry<T> {
    pub fn new(name: Identifier) -> Self {
        Registry { name, entries: Vec::new(), by_id: HashMap::new(), frozen: false }
    }

    pub fn name(&self) -> &Identifier {
        &self.name
    }

    pub fn register(&mut self, key: Identifier, value: T) -> Result<usize, RegistryError> {
        if self.frozen {
            return Err(RegistryError::Frozen);
        }
        if self.by_id.contains_key(&key) {
            return Err(RegistryError::Duplicate(key.to_string()));
        }
        let id = self.entries.len();
        self.by_id.insert(key.clone(), id);
        self.entries.push((key, value));
        Ok(id)
    }

    /// `MappedRegistry#freeze` — no further registrations allowed.
    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn get(&self, key: &Identifier) -> Option<&T> {
        self.by_id.get(key).map(|id| &self.entries[*id].1)
    }

    /// `Registry#getId` — numeric id (ordinal), `None` when absent.
    pub fn get_id(&self, key: &Identifier) -> Option<usize> {
        self.by_id.get(key).copied()
    }

    /// `Registry#getKey` — reverse lookup by value equality-free id.
    pub fn get_key(&self, id: usize) -> Option<&Identifier> {
        self.entries.get(id).map(|(k, _)| k)
    }

    /// `Registry#getValue` by numeric id.
    pub fn by_id(&self, id: usize) -> Option<&T> {
        self.entries.get(id).map(|(_, v)| v)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iteration in registration (=id) order, as `Registry#iterator` does.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &Identifier, &T)> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, (k, v))| (i, k, v))
    }

    pub fn keys(&self) -> impl Iterator<Item = &Identifier> {
        self.entries.iter().map(|(k, _)| k)
    }

    /// `Registry#containsKey`.
    pub fn contains(&self, key: &Identifier) -> bool {
        self.by_id.contains_key(key)
    }

    /// `Registry#getOptional`.
    pub fn get_optional(&self, key: &Identifier) -> Option<&T> {
        self.get(key)
    }
}

/// Holder for a dynamic (worldgen) registry set, mirroring `DynamicRegistryManager`.
#[derive(Debug, Clone, Default)]
pub struct DynamicRegistries {
    registries: HashMap<Identifier, Identifier>,
}

impl DynamicRegistries {
    pub fn empty() -> Self {
        Self::default()
    }
    pub fn insert(&mut self, registry: Identifier, payload: Identifier) {
        self.registries.insert(registry, payload);
    }
    pub fn get(&self, registry: &Identifier) -> Option<&Identifier> {
        self.registries.get(registry)
    }
    pub fn len(&self) -> usize {
        self.registries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.registries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_with_and_without_namespace() {
        let a = Identifier::parse("minecraft:stone").unwrap();
        assert_eq!((a.namespace(), a.path()), ("minecraft", "stone"));
        let b = Identifier::parse("stone").unwrap();
        assert_eq!((b.namespace(), b.path()), ("minecraft", "stone"));
        let c = Identifier::parse(":stone").unwrap();
        assert_eq!(c.namespace(), "minecraft");
        // path may contain slashes and dots
        let d = Identifier::parse("minecraft:worldgen/biome/plains.v2").unwrap();
        assert_eq!(d.path(), "worldgen/biome/plains.v2");
    }

    #[test]
    fn rejects_invalid_chars() {
        assert!(Identifier::try_parse("minecraft:Stone").is_none(), "uppercase path");
        assert!(Identifier::try_parse("Minecraft:stone").is_none(), "uppercase namespace");
        assert!(Identifier::try_parse("mine craft:stone").is_none(), "space");
        assert!(Identifier::try_parse("..:x").is_none(), "\"..\" namespace");
        assert!(Identifier::try_parse("minecraft:sto ne").is_none());
    }

    #[test]
    fn display_and_mangling() {
        let a = Identifier::parse("a:b/c").unwrap();
        assert_eq!(a.to_string(), "a:b/c");
        assert_eq!(a.to_mangled(), "a_b_c");
    }

    #[test]
    fn registry_ids_follow_registration_order_and_freeze() {
        let mut r: Registry<&str> = Registry::new(Identifier::literal("minecraft", "block"));
        r.register(Identifier::parse("minecraft:stone").unwrap(), "stone").unwrap();
        r.register(Identifier::parse("minecraft:dirt").unwrap(), "dirt").unwrap();
        assert_eq!(r.get_id(&Identifier::parse("minecraft:dirt").unwrap()), Some(1));
        assert_eq!(r.by_id(0), Some(&"stone"));
        assert_eq!(r.get_key(1).unwrap().path(), "dirt");

        r.freeze();
        assert!(r.register(Identifier::parse("minecraft:sand").unwrap(), "sand").is_err());
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn duplicate_registration_rejected() {
        let mut r: Registry<i32> = Registry::new(Identifier::literal("minecraft", "test"));
        let k = Identifier::parse("minecraft:a").unwrap();
        assert!(r.register(k.clone(), 1).is_ok());
        assert!(r.register(k, 2).is_err());
    }

    #[test]
    fn resource_key_semantics() {
        let reg = Identifier::parse("minecraft:block").unwrap();
        let loc = Identifier::parse("minecraft:stone").unwrap();
        let rk = ResourceKey::create(reg.clone(), loc);
        assert_eq!(rk.registry(), &reg);
        assert_eq!(rk.with_suffix("tag").path(), "stone.tag");
    }
}
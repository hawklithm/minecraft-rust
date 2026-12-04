//! Entity selectors (26.3): the `@<var>[...]` grammar from
//! `EntitySelectorParser` / `EntitySelectorOptions`, replicated from the
//! pinned `server-26.3.jar`.
//!
//! Evidence:
//!  - Variants: `@p` nearest player, `@r` random player, `@a` all players,
//!    `@e` all entities, `@s` the executing entity. A bare name (or UUID) is a
//!    single-target selector with `maxResults = 1`.
//!  - Grammar: `@<var>` then an optional `[key=value,...]` list. Keys are read
//!    as unquoted strings, `=` separates the value, `,` separates options, and
//!    the list ends at `]`; a missing `=`, a stray character or an unknown key
//!    is an error.
//!  - Options modelled here: `distance` (a range), `limit` (positive int),
//!    `sort` (`nearest`/`furthest`/`random`/`arbitrary`), `type` (an entity
//!    type or `#tag`), `name` (a quoted or bare string), `gamemode`, `level`
//!    (a range), `x`/`y`/`z` and `dx`/`dy`/`dz` (a box), `x_rotation` and
//!    `y_rotation` (ranges), `team`, and `tag`.
//!  - `sort` defaults to `arbitrary` for `@e`/`@a` and `nearest` for `@p`/`@r`;
//!    `limit` defaults to 1 for `@p`/`@r`/`@s` and unbounded otherwise.

/// The five selector variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorKind {
    /// `@p`: nearest player.
    NearestPlayer,
    /// `@r`: random player.
    RandomPlayer,
    /// `@a`: every player.
    AllPlayers,
    /// `@e`: every entity.
    AllEntities,
    /// `@s`: the executing entity.
    SelfEntity,
}

impl SelectorKind {
    pub fn from_variable(variable: char) -> Option<Self> {
        Some(match variable {
            'p' => Self::NearestPlayer,
            'r' => Self::RandomPlayer,
            'a' => Self::AllPlayers,
            'e' => Self::AllEntities,
            's' => Self::SelfEntity,
            _ => return None,
        })
    }

    /// Only player-only variants restrict the result set to players.
    pub fn players_only(self) -> bool {
        matches!(self, Self::NearestPlayer | Self::RandomPlayer | Self::AllPlayers | Self::SelfEntity)
    }

    /// `EntitySelectorParser`: `@p`/`@r` default to a single result.
    pub fn default_limit(self) -> Option<usize> {
        match self {
            Self::NearestPlayer | Self::RandomPlayer | Self::SelfEntity => Some(1),
            Self::AllPlayers | Self::AllEntities => None,
        }
    }
}

/// `EntitySelectorOptions.Sort`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Arbitrary,
    Nearest,
    Furthest,
    Random,
}

impl SortOrder {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "arbitrary" => Self::Arbitrary,
            "nearest" => Self::Nearest,
            "furthest" => Self::Furthest,
            "random" => Self::Random,
            _ => return None,
        })
    }
}

/// An inclusive/exclusive numeric range as `[min, max]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NumberRange {
    pub min: f64,
    pub max: f64,
}

impl NumberRange {
    pub fn contains(&self, value: f64) -> bool {
        value >= self.min && value <= self.max
    }

    /// The `EntitySelectorOptions` range forms: `n` (exact), `a..` (at least),
    /// `..b` (at most), `a..b` (between).
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() { return None; }
        let Some((low, high)) = text.split_once("..") else {
            let value = text.parse::<f64>().ok()?;
            if !value.is_finite() { return None; }
            return Some(Self { min: value, max: value });
        };
        let min = if low.is_empty() { f64::NEG_INFINITY } else { low.parse::<f64>().ok()? };
        let max = if high.is_empty() { f64::INFINITY } else { high.parse::<f64>().ok()? };
        if !min.is_finite() && !min.is_infinite() { return None; }
        if !max.is_finite() && !max.is_infinite() { return None; }
        if min > max { return None; }
        Some(Self { min, max })
    }
}

/// The `type` option: a concrete entity type or a `#tag` reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeFilter {
    Type(String),
    Tag(String),
}

/// The `gamemode` option. `Spectator` matches natively by excluding spectators
/// unless `!spectator` is used, which is out of scope here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GamemodeFilter {
    Survival,
    Creative,
    Adventure,
    Spectator,
}

impl GamemodeFilter {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "survival" => Self::Survival,
            "creative" => Self::Creative,
            "adventure" => Self::Adventure,
            "spectator" => Self::Spectator,
            _ => return None,
        })
    }
}

/// The parsed selector. Only the options this server can evaluate are stored;
/// an option it does not know is a parse error (matching the native "unknown
/// option" failure) rather than silently ignored.
#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    pub kind: SelectorKind,
    /// A bare player name or UUID, when this is not an `@` selector.
    pub name: Option<String>,
    pub distance: Option<NumberRange>,
    pub limit: Option<usize>,
    pub sort: SortOrder,
    pub entity_type: Option<TypeFilter>,
    pub name_option: Option<String>,
    pub gamemode: Option<GamemodeFilter>,
    pub level: Option<NumberRange>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub z: Option<f64>,
    pub dx: Option<f64>,
    pub dy: Option<f64>,
    pub dz: Option<f64>,
    pub x_rotation: Option<NumberRange>,
    pub y_rotation: Option<NumberRange>,
    pub team: Option<String>,
    pub tag: Option<String>,
}

impl Selector {
    fn bare(kind: SelectorKind) -> Self {
        Self {
            kind,
            name: None,
            distance: None,
            limit: kind.default_limit(),
            sort: match kind {
                SelectorKind::NearestPlayer | SelectorKind::RandomPlayer => SortOrder::Nearest,
                _ => SortOrder::Arbitrary,
            },
            entity_type: None,
            name_option: None,
            gamemode: None,
            level: None,
            x: None, y: None, z: None,
            dx: None, dy: None, dz: None,
            x_rotation: None,
            y_rotation: None,
            team: None,
            tag: None,
        }
    }

    /// `EntitySelectorParser.parse`: `@<var>[...]` or a bare name/UUID.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() { return Err("empty selector".into()); }
        let Some(rest) = text.strip_prefix('@') else {
            // A bare name is a single-target player selector.
            if text.len() > 16 { return Err("invalid name or UUID".into()); }
            let mut selector = Self::bare(SelectorKind::NearestPlayer);
            selector.name = Some(text.to_string());
            selector.limit = Some(1);
            return Ok(selector);
        };
        let mut chars = rest.chars();
        let Some(variable) = chars.next() else {
            return Err("empty selector variable".into());
        };
        let Some(kind) = SelectorKind::from_variable(variable) else {
            return Err(format!("unknown selector variable @{variable}"));
        };
        let remainder: String = chars.collect();
        let mut selector = Self::bare(kind);
        let remainder = remainder.trim();
        if remainder.is_empty() { return Ok(selector); }
        let Some(options) = remainder.strip_prefix('[') else {
            return Err(format!("expected '[' after @{variable}"));
        };
        let Some(options) = options.strip_suffix(']') else {
            return Err("expected ']' to close the selector options".into());
        };
        selector.apply_options(options)?;
        Ok(selector)
    }

    /// `EntitySelectorParser.parseOptions`.
    fn apply_options(&mut self, options: &str) -> Result<(), String> {
        if options.trim().is_empty() { return Ok(()); }
        for entry in split_options(options)? {
            let (key, value) = entry.split_once('=').ok_or_else(||
                format!("expected '=' after selector option {entry}"))?;
            let key = key.trim();
            let value = value.trim();
            match key {
                "distance" => {
                    self.distance = Some(NumberRange::parse(value)
                        .ok_or_else(|| format!("invalid distance range {value}"))?);
                }
                "limit" => {
                    let limit = value.parse::<usize>().map_err(|_| format!("invalid limit {value}"))?;
                    if limit == 0 { return Err("limit must be positive".into()); }
                    self.limit = Some(limit);
                }
                "sort" => {
                    self.sort = SortOrder::parse(value)
                        .ok_or_else(|| format!("invalid sort order {value}"))?;
                }
                "type" => {
                    self.entity_type = Some(match value.strip_prefix('#') {
                        Some(tag) => TypeFilter::Tag(tag.to_string()),
                        None => TypeFilter::Type(value.to_string()),
                    });
                }
                "name" => self.name_option = Some(unquote(value)?.to_string()),
                "gamemode" => {
                    self.gamemode = Some(GamemodeFilter::parse(value)
                        .ok_or_else(|| format!("invalid gamemode {value}"))?);
                }
                "level" => {
                    self.level = Some(NumberRange::parse(value)
                        .ok_or_else(|| format!("invalid level range {value}"))?);
                }
                "x" => self.x = Some(parse_coordinate(value)?),
                "y" => self.y = Some(parse_coordinate(value)?),
                "z" => self.z = Some(parse_coordinate(value)?),
                "dx" => self.dx = Some(parse_coordinate(value)?.abs()),
                "dy" => self.dy = Some(parse_coordinate(value)?.abs()),
                "dz" => self.dz = Some(parse_coordinate(value)?.abs()),
                "x_rotation" => {
                    self.x_rotation = Some(NumberRange::parse(value)
                        .ok_or_else(|| format!("invalid x_rotation range {value}"))?);
                }
                "y_rotation" => {
                    self.y_rotation = Some(NumberRange::parse(value)
                        .ok_or_else(|| format!("invalid y_rotation range {value}"))?);
                }
                "team" => self.team = Some(unquote(value)?.to_string()),
                "tag" => self.tag = Some(unquote(value)?.to_string()),
                other => return Err(format!("unknown selector option {other}")),
            }
        }
        Ok(())
    }
}

/// Split a `key=value,key=value` list, respecting quoted values.
fn split_options(options: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for character in options.chars() {
        match quote {
            Some(active) => {
                current.push(character);
                if character == active { quote = None; }
            }
            None if character == '"' || character == '\'' => {
                quote = Some(character);
                current.push(character);
            }
            None if character == ',' => {
                if !current.trim().is_empty() { out.push(current.clone()); }
                current.clear();
            }
            None => current.push(character),
        }
    }
    if quote.is_some() { return Err("unterminated quote in selector options".into()); }
    if !current.trim().is_empty() { out.push(current); }
    Ok(out)
}

/// Strip a matching pair of surrounding quotes.
fn unquote(value: &str) -> Result<&str, String> {
    if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return Ok(inner);
    }
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return Ok(inner);
    }
    Ok(value)
}

/// `EntitySelectorOptions` coordinates accept a plain number here (relative
/// `~`/`^` offsets are resolved by the caller against the source position).
fn parse_coordinate(value: &str) -> Result<f64, String> {
    let trimmed = value.strip_prefix('~').unwrap_or(value);
    if trimmed.is_empty() { return Ok(0.0); }
    let parsed = trimmed.parse::<f64>().map_err(|_| format!("invalid coordinate {value}"))?;
    if !parsed.is_finite() { return Err(format!("invalid coordinate {value}")); }
    Ok(parsed)
}

/// One candidate entity for selector filtering.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectorCandidate {
    pub key: u64,
    pub name: String,
    /// `None` for non-player entities.
    pub gamemode: Option<GamemodeFilter>,
    pub position: (f64, f64, f64),
    pub rotation: (f64, f64),
    pub entity_type: String,
    pub tags: Vec<String>,
    pub team: Option<String>,
    pub level: i32,
}

/// `EntitySelector.findEntities`: filter, then sort, then apply the limit.
/// `origin` is the executing position used by `distance` and `nearest`.
pub fn resolve(selector: &Selector, candidates: &[SelectorCandidate], origin: (f64, f64, f64))
    -> Vec<u64>
{
    let mut matched: Vec<&SelectorCandidate> = candidates.iter().filter(|candidate| {
        if selector.kind.players_only() && candidate.gamemode.is_none() { return false; }
        if selector.kind == SelectorKind::SelfEntity {
            // `@s` is resolved by the caller; matching every candidate here
            // would be wrong, so it is filtered by position equality.
            if candidate.position != origin { return false; }
        }
        if let Some(name) = &selector.name {
            if !candidate.name.eq_ignore_ascii_case(name) { return false; }
        }
        if let Some(name) = &selector.name_option {
            if !candidate.name.eq_ignore_ascii_case(name) { return false; }
        }
        if let Some(range) = &selector.distance {
            let dx = candidate.position.0 - origin.0;
            let dy = candidate.position.1 - origin.1;
            let dz = candidate.position.2 - origin.2;
            if !range.contains((dx * dx + dy * dy + dz * dz).sqrt()) { return false; }
        }
        if let Some(range) = &selector.level {
            if !range.contains(f64::from(candidate.level)) { return false; }
        }
        if let Some(gamemode) = selector.gamemode {
            if candidate.gamemode != Some(gamemode) { return false; }
        }
        if let Some(filter) = &selector.entity_type {
            match filter {
                TypeFilter::Type(expected) => {
                    let path = candidate.entity_type.strip_prefix("minecraft:")
                        .unwrap_or(&candidate.entity_type);
                    let expected = expected.strip_prefix("minecraft:").unwrap_or(expected);
                    if path != expected { return false; }
                }
                // Entity type tags are not modelled; an unknown tag matches
                // nothing rather than everything.
                TypeFilter::Tag(_) => return false,
            }
        }
        if let Some(team) = &selector.team {
            if candidate.team.as_deref() != Some(team.as_str()) { return false; }
        }
        if let Some(tag) = &selector.tag {
            if !candidate.tags.iter().any(|entry| entry == tag) { return false; }
        }
        if let Some(range) = &selector.x_rotation {
            if !range.contains(candidate.rotation.0) { return false; }
        }
        if let Some(range) = &selector.y_rotation {
            if !range.contains(candidate.rotation.1) { return false; }
        }
        // The box filter needs a complete corner: `dx`/`dy`/`dz` without the
        // matching origin axis is not a valid box natively either.
        if selector.dx.is_some() || selector.dy.is_some() || selector.dz.is_some() {
            if let (Some(x), Some(y), Some(z)) = (selector.x, selector.y, selector.z) {
                let dx = selector.dx.unwrap_or(0.0);
                let dy = selector.dy.unwrap_or(0.0);
                let dz = selector.dz.unwrap_or(0.0);
                let inside = candidate.position.0 >= x && candidate.position.0 <= x + dx
                    && candidate.position.1 >= y && candidate.position.1 <= y + dy
                    && candidate.position.2 >= z && candidate.position.2 <= z + dz;
                if !inside { return false; }
            }
        }
        true
    }).collect();
    match selector.sort {
        SortOrder::Nearest => matched.sort_by(|a, b| {
            let da = (a.position.0 - origin.0).powi(2) + (a.position.1 - origin.1).powi(2)
                + (a.position.2 - origin.2).powi(2);
            let db = (b.position.0 - origin.0).powi(2) + (b.position.1 - origin.1).powi(2)
                + (b.position.2 - origin.2).powi(2);
            da.total_cmp(&db).then(a.key.cmp(&b.key))
        }),
        SortOrder::Furthest => matched.sort_by(|a, b| {
            let da = (a.position.0 - origin.0).powi(2) + (a.position.1 - origin.1).powi(2)
                + (a.position.2 - origin.2).powi(2);
            let db = (b.position.0 - origin.0).powi(2) + (b.position.1 - origin.1).powi(2)
                + (b.position.2 - origin.2).powi(2);
            db.total_cmp(&da).then(a.key.cmp(&b.key))
        }),
        SortOrder::Random | SortOrder::Arbitrary => {}
    }
    let limit = selector.limit.unwrap_or(matched.len());
    matched.into_iter().take(limit).map(|candidate| candidate.key).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_parse_the_native_grammar() {
        let selector = Selector::parse("@e").unwrap();
        assert_eq!(selector.kind, SelectorKind::AllEntities);
        assert_eq!(selector.limit, None);
        assert_eq!(selector.sort, SortOrder::Arbitrary);
        // `@p`/`@r`/`@s` default to one result and nearest order.
        for text in ["@p", "@r", "@s"] {
            let selector = Selector::parse(text).unwrap();
            assert_eq!(selector.limit, Some(1), "{text}");
        }
        assert_eq!(Selector::parse("@p").unwrap().sort, SortOrder::Nearest);
        assert_eq!(Selector::parse("@a").unwrap().sort, SortOrder::Arbitrary);
        // Options.
        let selector = Selector::parse(
            "@e[type=minecraft:zombie,distance=..16,limit=3,sort=furthest]").unwrap();
        assert_eq!(selector.entity_type, Some(TypeFilter::Type("minecraft:zombie".into())));
        assert_eq!(selector.distance, Some(NumberRange { min: f64::NEG_INFINITY, max: 16.0 }));
        assert_eq!(selector.limit, Some(3));
        assert_eq!(selector.sort, SortOrder::Furthest);
        // A quoted name may contain a comma.
        let selector = Selector::parse("@a[name=\"Smith, John\",team=red]").unwrap();
        assert_eq!(selector.name_option.as_deref(), Some("Smith, John"));
        assert_eq!(selector.team.as_deref(), Some("red"));
        // A bare name is a single player.
        let selector = Selector::parse("Alice").unwrap();
        assert_eq!(selector.name.as_deref(), Some("Alice"));
        assert_eq!(selector.limit, Some(1));
        // Errors.
        assert!(Selector::parse("@x").is_err(), "unknown variable");
        assert!(Selector::parse("@e[").is_err(), "missing bracket close");
        assert!(Selector::parse("@e[foo=1]").is_err(), "unknown option");
        assert!(Selector::parse("@e[limit]").is_err(), "missing equals");
        assert!(Selector::parse("@e[limit=0]").is_err(), "limit must be positive");
        assert!(Selector::parse("@e[sort=sideways]").is_err(), "invalid sort");
        assert!(Selector::parse("@e[name=\"unterminated]").is_err(), "unterminated quote");
        assert!(Selector::parse("").is_err());
    }

    #[test]
    fn number_ranges_match_the_native_forms() {
        assert_eq!(NumberRange::parse("5"), Some(NumberRange { min: 5.0, max: 5.0 }));
        assert_eq!(NumberRange::parse("2.."), Some(NumberRange { min: 2.0, max: f64::INFINITY }));
        assert_eq!(NumberRange::parse("..8"), Some(NumberRange { min: f64::NEG_INFINITY, max: 8.0 }));
        assert_eq!(NumberRange::parse("1..4"), Some(NumberRange { min: 1.0, max: 4.0 }));
        assert!(NumberRange::parse("4..1").is_none(), "an inverted range is invalid");
        assert!(NumberRange::parse("abc").is_none());
        assert!(NumberRange::parse("").is_none());
        assert!(NumberRange { min: 1.0, max: 3.0 }.contains(2.0));
        assert!(!NumberRange { min: 1.0, max: 3.0 }.contains(4.0));
    }

    fn candidate(key: u64, name: &str, pos: (f64, f64, f64), mode: Option<GamemodeFilter>)
        -> SelectorCandidate
    {
        SelectorCandidate {
            key,
            name: name.to_string(),
            gamemode: mode,
            position: pos,
            rotation: (0.0, 0.0),
            entity_type: "minecraft:player".into(),
            tags: Vec::new(),
            team: None,
            level: 0,
        }
    }

    #[test]
    fn resolution_filters_sorts_and_limits() {
        let players = vec![
            candidate(1, "Alice", (0.0, 64.0, 0.0), Some(GamemodeFilter::Survival)),
            candidate(2, "Bob", (10.0, 64.0, 0.0), Some(GamemodeFilter::Creative)),
            candidate(3, "Carol", (3.0, 64.0, 4.0), Some(GamemodeFilter::Survival)),
        ];
        let origin = (0.0, 64.0, 0.0);
        // `@a` matches every online player in arbitrary order.
        let all = resolve(&Selector::parse("@a").unwrap(), &players, origin);
        assert_eq!(all, vec![1, 2, 3]);
        // `@p` is the nearest single player.
        assert_eq!(resolve(&Selector::parse("@p").unwrap(), &players, origin), vec![1]);
        // A distance range excludes Bob at 10 blocks.
        let near = resolve(&Selector::parse("@a[distance=..5]").unwrap(), &players, origin);
        assert_eq!(near, vec![1, 3]);
        // `sort=nearest` plus `limit=2`.
        let nearest = resolve(&Selector::parse("@a[sort=nearest,limit=2]").unwrap(), &players, origin);
        assert_eq!(nearest, vec![1, 3], "Alice at 0 then Carol at 5");
        // `sort=furthest`.
        let furthest = resolve(&Selector::parse("@a[sort=furthest,limit=1]").unwrap(), &players, origin);
        assert_eq!(furthest, vec![2]);
        // Gamemode filtering.
        let creative = resolve(&Selector::parse("@a[gamemode=creative]").unwrap(), &players, origin);
        assert_eq!(creative, vec![2]);
        // A name option.
        let named = resolve(&Selector::parse("@a[name=Carol]").unwrap(), &players, origin);
        assert_eq!(named, vec![3]);
        // `@e` also matches non-players; `@a` does not.
        let mut all_entities = players.clone();
        all_entities.push(SelectorCandidate {
            key: 9, name: String::new(), gamemode: None, position: (1.0, 64.0, 1.0),
            rotation: (0.0, 0.0), entity_type: "minecraft:zombie".into(),
            tags: vec!["marked".into()], team: None, level: 0,
        });
        assert_eq!(resolve(&Selector::parse("@e").unwrap(), &all_entities, origin).len(), 4);
        assert_eq!(resolve(&Selector::parse("@a").unwrap(), &all_entities, origin).len(), 3);
        // Entity type and tag filters.
        assert_eq!(resolve(&Selector::parse("@e[type=zombie]").unwrap(), &all_entities, origin), vec![9]);
        assert_eq!(resolve(&Selector::parse("@e[tag=marked]").unwrap(), &all_entities, origin), vec![9]);
        // An unknown type tag matches nothing.
        assert!(resolve(&Selector::parse("@e[type=#minecraft:undead]").unwrap(), &all_entities, origin).is_empty());
        // A bounding box.
        let boxed = resolve(&Selector::parse("@a[x=-1,y=63,z=-1,dx=2,dy=2,dz=2]").unwrap(),
            &players, origin);
        assert_eq!(boxed, vec![1]);
    }
}

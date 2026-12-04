//! Scoreboard rules (L4-408), replicated from `world/scores` +
//! `server/ServerScoreboard` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E31):
//!  - 26.3 moved the scoreboard to `world/scores` (Scoreboard, Score, Team,
//!    PlayerTeam, PlayerScores, ScoreboardSaveData, DisplaySlot,
//!    TeamColor, criteria/ObjectiveCriteria).
//!  - ObjectiveCriteria: 11 base criteria in registration order
//!    (dummy, trigger, deathCount, playerKillCount, totalKillCount,
//!    health[hearts], food, air, armor, xp, level) + 16 teamkill.<color> +
//!    16 killedByTeam.<color> per TeamColor — 43 total. health/food/air/
//!    armor/xp/level are readOnly.
//!  - TeamColor: 16 colors, ordinals 0..15 (black … white, classic chat
//!    palette order), serialized names dark_blue/dark_green/…/light_purple.
//!  - DisplaySlot: LIST=0, SIDEBAR=1, BELOW_NAME=2, then 16
//!    sidebar.team.<color> slots (3..18) — 19 total.

use std::collections::HashMap;

pub const BASE_CRITERIA: [&str; 11] = [
    "dummy", "trigger", "deathCount", "playerKillCount", "totalKillCount",
    "health", "food", "air", "armor", "xp", "level",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamColor {
    Black = 0, DarkBlue = 1, DarkGreen = 2, DarkAqua = 3, DarkRed = 4,
    DarkPurple = 5, Gold = 6, Gray = 7, DarkGray = 8, Blue = 9, Green = 10,
    Aqua = 11, Red = 12, LightPurple = 13, Yellow = 14, White = 15,
}

impl TeamColor {
    pub const fn serialized_name(self) -> &'static str {
        match self {
            TeamColor::Black => "black",
            TeamColor::DarkBlue => "dark_blue",
            TeamColor::DarkGreen => "dark_green",
            TeamColor::DarkAqua => "dark_aqua",
            TeamColor::DarkRed => "dark_red",
            TeamColor::DarkPurple => "dark_purple",
            TeamColor::Gold => "gold",
            TeamColor::Gray => "gray",
            TeamColor::DarkGray => "dark_gray",
            TeamColor::Blue => "blue",
            TeamColor::Green => "green",
            TeamColor::Aqua => "aqua",
            TeamColor::Red => "red",
            TeamColor::LightPurple => "light_purple",
            TeamColor::Yellow => "yellow",
            TeamColor::White => "white",
        }
    }

    pub fn by_name(name: &str) -> Option<TeamColor> {
        (0..16)
            .map(|i| i as u8)
            .filter_map(|i| TeamColor::from_ordinal(i).filter(|c| c.serialized_name() == name))
            .next()
    }

    pub const fn from_ordinal(v: u8) -> Option<TeamColor> {
        match v {
            0 => Some(TeamColor::Black),
            1 => Some(TeamColor::DarkBlue),
            2 => Some(TeamColor::DarkGreen),
            3 => Some(TeamColor::DarkAqua),
            4 => Some(TeamColor::DarkRed),
            5 => Some(TeamColor::DarkPurple),
            6 => Some(TeamColor::Gold),
            7 => Some(TeamColor::Gray),
            8 => Some(TeamColor::DarkGray),
            9 => Some(TeamColor::Blue),
            10 => Some(TeamColor::Green),
            11 => Some(TeamColor::Aqua),
            12 => Some(TeamColor::Red),
            13 => Some(TeamColor::LightPurple),
            14 => Some(TeamColor::Yellow),
            15 => Some(TeamColor::White),
            _ => None,
        }
    }
}

/// ObjectiveCriteria registration order: 11 base, then 16 `teamkill.<color>`,
/// then 16 `killedByTeam.<color>` (ObjectiveCriteria.java L24-41).
pub fn criteria_list() -> Vec<String> {
    let colors: [&str; 16] = [
        "black", "dark_blue", "dark_green", "dark_aqua", "dark_red", "dark_purple", "gold",
        "gray", "dark_gray", "blue", "green", "aqua", "red", "light_purple", "yellow", "white",
    ];
    let mut out = Vec::with_capacity(43);
    for c in BASE_CRITERIA {
        out.push(c.to_string());
    }
    for c in &colors {
        out.push(format!("teamkill.{c}"));
    }
    for c in &colors {
        out.push(format!("killedByTeam.{c}"));
    }
    out
}

/// readOnly criteria (ObjectiveCriteria.registerCustom readOnly flag, L30-35).
pub fn is_read_only(criterion: &str) -> bool {
    matches!(criterion, "health" | "food" | "air" | "armor" | "xp" | "level")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplaySlot {
    List = 0,
    Sidebar = 1,
    BelowName = 2,
    TeamBlack = 3,
    TeamDarkBlue = 4,
    TeamDarkGreen = 5,
    TeamDarkAqua = 6,
    TeamDarkRed = 7,
    TeamDarkPurple = 8,
    TeamGold = 9,
    TeamGray = 10,
    TeamDarkGray = 11,
    TeamBlue = 12,
    TeamGreen = 13,
    TeamAqua = 14,
    TeamRed = 15,
    TeamLightPurple = 16,
    TeamYellow = 17,
    TeamWhite = 18,
}

#[derive(Debug, Clone)]
pub struct Team {
    pub color: Option<TeamColor>,
    pub friendly_fire: bool,
    pub name_tag_visible: bool,
    pub members: Vec<String>,
}

impl Default for Team {
    fn default() -> Self {
        Self { color: None, friendly_fire: true, name_tag_visible: true, members: Vec::new() }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Scoreboard {
    /// objective name → criterion
    pub objectives: HashMap<String, String>,
    /// Literal display names supplied by this server for newly created objectives.
    pub objective_displays: HashMap<String, String>,
    /// holder → objective → score
    pub scores: HashMap<String, HashMap<String, i32>>,
    pub score_locks: HashMap<(String, String), bool>,
    pub teams: HashMap<String, Team>,
    /// display slot ordinal → objective name
    pub displays: HashMap<u8, String>,
}

impl Scoreboard {
    pub fn add_objective(&mut self, name: &str, criterion: &str) -> Result<(), String> {
        if !criteria_list().iter().any(|c| c == criterion) {
            return Err(format!("No scoreboard criteria with name: {criterion}"));
        }
        if self.objectives.contains_key(name) {
            return Err("duplicate objective".into());
        }
        self.objectives.insert(name.to_string(), criterion.to_string());
        Ok(())
    }

    /// Scoreboard.addScore semantics: increment (tick-idempotency guard is a
    /// runtime concern, not modeled here).
    pub fn add_score(&mut self, holder: &str, objective: &str, delta: i32) -> Result<i32, String> {
        let value = self.score_of(holder, objective).unwrap_or(0).wrapping_add(delta);
        Ok(self.set_score(holder, objective, value))
    }

    pub fn set_score(&mut self, holder: &str, objective: &str, value: i32) -> i32 {
        self.score_locks.entry((holder.to_owned(), objective.to_owned())).or_insert(true);
        self.scores
            .entry(holder.to_string())
            .or_default()
            .insert(objective.to_string(), value);
        value
    }

    pub fn reset_score(&mut self, holder: &str, objective: &str) {
        if let Some(m) = self.scores.get_mut(holder) {
            m.remove(objective);
        }
        self.score_locks.remove(&(holder.to_owned(), objective.to_owned()));
    }

    pub fn score_locked(&self, holder: &str, objective: &str) -> Option<bool> {
        self.score_of(holder, objective)?;
        Some(self.score_locks.get(&(holder.to_owned(), objective.to_owned())).copied().unwrap_or(true))
    }

    pub fn set_score_locked(&mut self, holder: &str, objective: &str, locked: bool) {
        self.score_locks.insert((holder.to_owned(), objective.to_owned()), locked);
    }

    pub fn score_of(&self, holder: &str, objective: &str) -> Option<i32> {
        self.scores.get(holder)?.get(objective).copied()
    }

    pub fn add_team(&mut self, name: &str) -> Result<(), String> {
        if self.teams.contains_key(name) {
            return Err("duplicate team".into());
        }
        self.teams.insert(name.to_string(), Team::default());
        Ok(())
    }

    pub fn team_of(&self, holder: &str) -> Option<&str> {
        self.teams.iter().find_map(|(name, team)| team.members.iter().any(|member| member == holder).then_some(name.as_str()))
    }

    pub fn join_team(&mut self, team: &str, holder: &str) -> Result<(), String> {
        if !self.teams.contains_key(team) { return Err("unknown team".into()); }
        for entry in self.teams.values_mut() { entry.members.retain(|member| member != holder); }
        self.teams.get_mut(team).unwrap().members.push(holder.to_string());
        Ok(())
    }

    /// Team friendly-fire rule: a team with friendly_fire enabled takes
    /// damage from its own members (Team.isFriendlyFire).
    pub fn can_attack(&self, attacker_team: Option<&str>, victim_team: Option<&str>) -> bool {
        match (attacker_team, victim_team) {
            (Some(a), Some(v)) if a == v => self.teams.get(a).map(|t| t.friendly_fire).unwrap_or(false),
            _ => true,
        }
    }
}

const DISPLAY_SLOT_NAMES: [&str; 19] = ["list", "sidebar", "below_name", "sidebar.team.black",
    "sidebar.team.dark_blue", "sidebar.team.dark_green", "sidebar.team.dark_aqua", "sidebar.team.dark_red",
    "sidebar.team.dark_purple", "sidebar.team.gold", "sidebar.team.gray", "sidebar.team.dark_gray",
    "sidebar.team.blue", "sidebar.team.green", "sidebar.team.aqua", "sidebar.team.red",
    "sidebar.team.light_purple", "sidebar.team.yellow", "sidebar.team.white"];

pub fn display_slot_id(name: &str) -> Option<u8> {
    DISPLAY_SLOT_NAMES.iter().position(|slot| *slot == name).map(|slot| slot as u8)
}

/// Retain the full Native scoreboard document while updating supported team fields.
#[derive(Debug, Clone)]
pub struct TeamSavedData {
    root: crate::nbt::Compound,
    present: bool,
    unrepresentable: Option<String>,
}

impl Default for TeamSavedData {
    fn default() -> Self {
        let mut root = crate::nbt::Compound::new();
        root.put_int("DataVersion", 5023).put_compound("data", crate::nbt::Compound::new());
        Self { root, present: false, unrepresentable: None }
    }
}

impl TeamSavedData {
    pub fn path(root: &std::path::Path) -> std::path::PathBuf { root.join("data/minecraft/scoreboard.dat") }

    pub fn read(root: &std::path::Path) -> Result<(Self, Scoreboard), String> {
        use crate::nbt::{Compound, Tag};
        let path = Self::path(root);
        let bytes = crate::clock_saved_data::read_bounded(&path, "scoreboard")?;
        let (document, unrepresentable, present) = if let Some(bytes) = bytes {
            let (document, loss) = crate::clock_saved_data::decode_gzip_root(&bytes, "scoreboard")?;
            (document, loss, true)
        } else {
            let mut document = Compound::new();
            document.put_int("DataVersion", 5023).put_compound("data", Compound::new());
            (document, None, false)
        };
        if document.get_int("DataVersion") != Some(5023) { return Err("unsupported scoreboard DataVersion".into()); }
        let data = document.get_compound("data").ok_or("scoreboard lacks data compound")?;
        let mut teams = HashMap::new();
        let mut players = std::collections::HashSet::new();
        if let Some(tag) = data.get("Teams") {
            let Tag::List(entries) = tag else { return Err("scoreboard Teams must be a list".into()) };
            for entry in entries {
                let Tag::Compound(entry) = entry else { return Err("scoreboard team must be a compound".into()) };
                let name = entry.get_string("Name").ok_or("scoreboard team lacks Name")?;
                let friendly_fire = match entry.get("AllowFriendlyFire") { None => true, Some(Tag::Byte(v)) => *v != 0, _ => return Err("invalid AllowFriendlyFire".into()) };
                let mut team = Team { friendly_fire, ..Team::default() };
                if let Some(tag) = entry.get("Players") {
                    let Tag::List(members) = tag else { return Err("team Players must be a list".into()) };
                    for member in members {
                        let Tag::String(name) = member else { return Err("team player must be a string".into()) };
                        if !players.insert(name.clone()) { return Err("duplicate scoreboard team member".into()); }
                        team.members.push(name.clone());
                    }
                }
                if teams.insert(name.to_owned(), team).is_some() { return Err("duplicate scoreboard team".into()); }
            }
        }
        let mut board = Scoreboard { teams, ..Scoreboard::default() };
        if let Some(tag) = data.get("Objectives") {
            let Tag::List(entries) = tag else { return Err("scoreboard Objectives must be a list".into()) };
            for entry in entries {
                let Tag::Compound(entry) = entry else { return Err("objective must be a compound".into()) };
                let name = entry.get_string("Name").ok_or("objective lacks Name")?;
                let criterion = match entry.get("CriteriaName") {
                    None => "dummy", Some(Tag::String(value)) => value, _ => return Err("invalid CriteriaName".into()),
                };
                if !entry.contains("DisplayName") { return Err("objective lacks DisplayName".into()); }
                if board.objectives.insert(name.into(), criterion.into()).is_some() { return Err("duplicate objective".into()); }
                if let Some(Tag::String(display)) = entry.get("DisplayName") { board.objective_displays.insert(name.into(), display.clone()); }
            }
        }
        if let Some(tag) = data.get("PlayerScores") {
            let Tag::List(entries) = tag else { return Err("PlayerScores must be a list".into()) };
            for entry in entries {
                let Tag::Compound(entry) = entry else { return Err("score must be a compound".into()) };
                let name = entry.get_string("Name").ok_or("score lacks Name")?;
                let objective = entry.get_string("Objective").ok_or("score lacks Objective")?;
                let value = match entry.get("Score") { None => 0, Some(Tag::Int(value)) => *value, _ => return Err("invalid Score".into()) };
                let locked = match entry.get("Locked") { None => false, Some(Tag::Byte(value)) => *value != 0, _ => return Err("invalid score Locked".into()) };
                if board.scores.entry(name.into()).or_default().insert(objective.into(), value).is_some() { return Err("duplicate score".into()); }
                board.score_locks.insert((name.into(), objective.into()), locked);
            }
        }
        if let Some(tag) = data.get("DisplaySlots") {
            let Tag::Compound(slots) = tag else { return Err("DisplaySlots must be a compound".into()) };
            for (index, name) in DISPLAY_SLOT_NAMES.iter().enumerate() {
                if let Some(tag) = slots.get(name) {
                    let Tag::String(objective) = tag else { return Err("invalid display slot objective".into()) };
                    board.displays.insert(index as u8, objective.clone());
                }
            }
        }
        Ok((Self { root: document, present, unrepresentable }, board))
    }

    pub fn forget_objective(&mut self, name: &str) {
        use crate::nbt::Tag;
        if let Some(mut data) = self.root.get_compound("data").cloned() {
            for (list, field) in [("Objectives", "Name"), ("PlayerScores", "Objective")] {
                if let Some(entries) = data.get_list(list) {
                    let retained = entries.iter().filter(|entry| !matches!(entry,
                        Tag::Compound(record) if record.get_string(field) == Some(name))).cloned().collect();
                    data.put_list(list, retained);
                }
            }
            self.root.put_compound("data", data);
        }
    }

    pub fn forget_scores(&mut self, holder: &str, objective: Option<&str>) {
        use crate::nbt::Tag;
        if let Some(mut data) = self.root.get_compound("data").cloned() {
            if let Some(entries) = data.get_list("PlayerScores") {
                let retained = entries.iter().filter(|entry| !matches!(entry,
                    Tag::Compound(record) if record.get_string("Name") == Some(holder)
                        && objective.is_none_or(|name| record.get_string("Objective") == Some(name)))).cloned().collect();
                data.put_list("PlayerScores", retained);
                self.root.put_compound("data", data);
            }
        }
    }

    pub fn forget_team(&mut self, name: &str) {
        use crate::nbt::Tag;
        if let Some(mut data) = self.root.get_compound("data").cloned() {
            if let Some(entries) = data.get_list("Teams") {
                let retained = entries.iter().filter(|entry| !matches!(entry,
                    Tag::Compound(record) if record.get_string("Name") == Some(name))).cloned().collect();
                data.put_list("Teams", retained);
                self.root.put_compound("data", data);
            }
        }
    }

    pub fn validate_writable(&self) -> Result<(), String> {
        if let Some(reason) = &self.unrepresentable { return Err(format!("scoreboard cannot be written losslessly: {reason}")); }
        Ok(())
    }

    pub fn save(&mut self, root: &std::path::Path, board: &Scoreboard) -> Result<(), String> {
        let teams = &board.teams;
        use crate::nbt::{Compound, Tag};
        self.validate_writable()?;
        if board.displays.keys().any(|slot| *slot as usize >= DISPLAY_SLOT_NAMES.len()) { return Err("invalid scoreboard display slot".into()); }
        if !self.present && teams.is_empty() && board.objectives.is_empty() && board.scores.is_empty() && board.displays.is_empty() { return Ok(()); }
        let mut data = self.root.get_compound("data").ok_or("scoreboard lacks data")?.clone();
        let original = data.get_list("Teams").cloned().unwrap_or_default();
        let mut names: Vec<_> = teams.keys().collect(); names.sort();
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            let team = &teams[name];
            let mut entry = original.iter().find_map(|tag| match tag {
                Tag::Compound(entry) if entry.get_string("Name") == Some(name.as_str()) => Some(entry.clone()),
                _ => None,
            }).unwrap_or_else(Compound::new);
            entry.put_string("Name", name);
            entry.put_bool("AllowFriendlyFire", team.friendly_fire);
            entry.put_list("Players", team.members.iter().cloned().map(Tag::String).collect());
            entries.push(Tag::Compound(entry));
        }
        data.put_list("Teams", entries);
        let original_objectives = data.get_list("Objectives").cloned().unwrap_or_default();
        let mut names: Vec<_> = board.objectives.keys().collect(); names.sort();
        let mut objectives = Vec::with_capacity(names.len());
        for name in names {
            let existing = original_objectives.iter().find_map(|tag| match tag {
                Tag::Compound(entry) if entry.get_string("Name") == Some(name.as_str()) => Some(entry.clone()), _ => None,
            });
            let is_new = existing.is_none();
            let mut entry = existing.unwrap_or_else(Compound::new);
            entry.put_string("Name", name).put_string("CriteriaName", &board.objectives[name]);
            if is_new {
                entry.put_string("DisplayName", board.objective_displays.get(name).map(String::as_str).unwrap_or(name));
            }
            objectives.push(Tag::Compound(entry));
        }
        if !objectives.is_empty() || data.contains("Objectives") { data.put_list("Objectives", objectives); }
        let original_scores = data.get_list("PlayerScores").cloned().unwrap_or_default();
        let mut scores = Vec::new();
        let mut holders: Vec<_> = board.scores.keys().collect(); holders.sort();
        for holder in holders {
            let mut names: Vec<_> = board.scores[holder].keys().collect(); names.sort();
            for name in names {
                let existing = original_scores.iter().find_map(|tag| match tag {
                    Tag::Compound(entry) if entry.get_string("Name") == Some(holder.as_str()) && entry.get_string("Objective") == Some(name.as_str()) => Some(entry.clone()), _ => None,
                });
                let mut entry = existing.unwrap_or_else(Compound::new);
                entry.put_string("Name", holder).put_string("Objective", name).put_int("Score", board.scores[holder][name]);
                let locked = board.score_locks.get(&(holder.clone(), name.clone())).copied().unwrap_or(true);
                entry.put_bool("Locked", locked);
                scores.push(Tag::Compound(entry));
            }
        }
        if !scores.is_empty() || data.contains("PlayerScores") { data.put_list("PlayerScores", scores); }
        if !board.displays.is_empty() || data.contains("DisplaySlots") {
            let mut slots = data.get_compound("DisplaySlots").cloned().unwrap_or_default();
            for (index, name) in DISPLAY_SLOT_NAMES.iter().enumerate() {
                if let Some(objective) = board.displays.get(&(index as u8)) { slots.put_string(name, objective); }
                else { slots.remove(name); }
            }
            data.put_compound("DisplaySlots", slots);
        }
        let mut next = self.root.clone(); next.put_compound("data", data);
        let bytes = crate::clock_saved_data::encode_gzip_root(&next, "scoreboard")?;
        crate::clock_saved_data::install_same_directory(&Self::path(root), &bytes)?;
        self.root = next; self.present = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn criteria_registry() {
        let list = criteria_list();
        assert_eq!(list.len(), 43);
        assert_eq!(&list[0..11], BASE_CRITERIA);
        assert_eq!(list[11], "teamkill.black");
        assert_eq!(list[26], "teamkill.white");
        assert_eq!(list[27], "killedByTeam.black");
        assert_eq!(list[42], "killedByTeam.white");
        assert!(is_read_only("health"));
        assert!(is_read_only("level"));
        assert!(!is_read_only("dummy"));
        assert!(!is_read_only("trigger"));
    }

    #[test]
    fn team_color_ordinals_and_names() {
        assert_eq!(TeamColor::Red as u8, 12);
        assert_eq!(TeamColor::Gold as u8, 6);
        assert_eq!(TeamColor::by_name("light_purple"), Some(TeamColor::LightPurple));
        assert_eq!(TeamColor::by_name("bogus"), None);
        assert_eq!(TeamColor::from_ordinal(15), Some(TeamColor::White));
        assert_eq!(TeamColor::from_ordinal(16), None);
    }

    #[test]
    fn scoreboard_score_ops() {
        let mut sb = Scoreboard::default();
        sb.add_objective("kills", "dummy").unwrap();
        assert!(sb.add_objective("kills", "dummy").is_err());
        assert!(sb.add_objective("bad", "bogus_criterion").is_err());
        assert_eq!(sb.add_score("Steve", "kills", 3).unwrap(), 3);
        assert_eq!(sb.add_score("Steve", "kills", 2).unwrap(), 5);
        assert_eq!(sb.set_score("Steve", "kills", 10), 10);
        assert_eq!(sb.score_of("Steve", "kills"), Some(10));
        sb.reset_score("Steve", "kills");
        assert_eq!(sb.score_of("Steve", "kills"), None);
    }

    #[test]
    fn team_saved_data_cold_reopens_and_preserves_unmodeled_scoreboard_fields() {
        use crate::nbt::{Compound, Tag};
        let dir = std::env::temp_dir().join(format!("mc_scoreboard_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut team = Compound::new();
        team.put_string("Name", "red").put_bool("AllowFriendlyFire", false)
            .put_string("CollisionRule", "never").put_list("Players", vec![Tag::String("Alice".into())]);
        let mut data = Compound::new();
        data.put_string("OtherData", "preserve").put_list("Teams", vec![Tag::Compound(team)]);
        let mut root = Compound::new(); root.put_int("DataVersion", 5023).put_compound("data", data);
        let bytes = crate::clock_saved_data::encode_gzip_root(&root, "scoreboard").unwrap();
        crate::clock_saved_data::install_same_directory(&super::TeamSavedData::path(&dir), &bytes).unwrap();
        let context = std::sync::Arc::new(component_core::registry_context::RegistryContext::default());
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        assert_eq!(world.scoreboard.team_of("Alice"), Some("red"));
        assert!(!world.scoreboard.teams["red"].friendly_fire);
        world.scoreboard.join_team("red", "Bob").unwrap();
        world.save_world().unwrap();
        drop(world);
        let mut reopened = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context).unwrap();
        assert_eq!(reopened.scoreboard.team_of("Bob"), Some("red"));
        assert!(!reopened.scoreboard.teams["red"].friendly_fire);
        let bytes = std::fs::read(super::TeamSavedData::path(&dir)).unwrap();
        let (saved, loss) = crate::clock_saved_data::decode_gzip_root(&bytes, "scoreboard").unwrap();
        assert!(loss.is_none());
        let data = saved.get_compound("data").unwrap();
        assert_eq!(data.get_string("OtherData"), Some("preserve"));
        let Tag::Compound(team) = &data.get_list("Teams").unwrap()[0] else { panic!("team compound") };
        assert_eq!(team.get_string("CollisionRule"), Some("never"));
        reopened.scoreboard.teams.remove("red");
        reopened.team_saved_data.forget_team("red");
        reopened.scoreboard.add_team("red").unwrap();
        reopened.save_world().unwrap();
        let bytes = std::fs::read(super::TeamSavedData::path(&dir)).unwrap();
        let (saved, _) = crate::clock_saved_data::decode_gzip_root(&bytes, "scoreboard").unwrap();
        let Tag::Compound(recreated) = &saved.get_compound("data").unwrap().get_list("Teams").unwrap()[0] else { panic!("team compound") };
        assert!(!recreated.contains("CollisionRule"), "recreated teams do not inherit deleted data");
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scoreboard_objectives_scores_and_slots_cold_reopen_without_losing_extra_fields() {
        use crate::nbt::{Compound, Tag};
        let dir = std::env::temp_dir().join(format!("mc_score_save_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut objective = Compound::new();
        objective.put_string("Name", "points").put_string("CriteriaName", "dummy")
            .put_string("DisplayName", "Points").put_string("RenderType", "hearts");
        let mut score = Compound::new();
        score.put_string("Name", "Alice").put_string("Objective", "points").put_int("Score", 5).put_bool("Locked", true);
        let mut slots = Compound::new(); slots.put_string("sidebar", "points").put_string("custom_slot", "keep");
        let mut data = Compound::new(); data.put_list("Objectives", vec![Tag::Compound(objective)])
            .put_list("PlayerScores", vec![Tag::Compound(score)]).put_compound("DisplaySlots", slots);
        let mut root = Compound::new(); root.put_int("DataVersion", 5023).put_compound("data", data);
        let bytes = crate::clock_saved_data::encode_gzip_root(&root, "scoreboard").unwrap();
        crate::clock_saved_data::install_same_directory(&super::TeamSavedData::path(&dir), &bytes).unwrap();
        let context = std::sync::Arc::new(component_core::registry_context::RegistryContext::default());
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        assert_eq!(world.scoreboard.score_of("Alice", "points"), Some(5));
        assert_eq!(world.scoreboard.displays.get(&1).map(String::as_str), Some("points"));
        world.scoreboard.set_score("Alice", "points", 13);
        world.scoreboard.add_objective("other", "dummy").unwrap();
        world.scoreboard.objective_displays.insert("other".into(), "Other".into());
        world.scoreboard.set_score("Bob", "other", 7);
        world.scoreboard.displays.insert(2, "other".into());
        world.save_world().unwrap(); drop(world);
        let reopened = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context).unwrap();
        assert_eq!(reopened.scoreboard.score_of("Alice", "points"), Some(13));
        assert_eq!(reopened.scoreboard.score_of("Bob", "other"), Some(7));
        assert_eq!(reopened.scoreboard.displays.get(&2).map(String::as_str), Some("other"));
        let bytes = std::fs::read(super::TeamSavedData::path(&dir)).unwrap();
        let (saved, _) = crate::clock_saved_data::decode_gzip_root(&bytes, "scoreboard").unwrap();
        let data = saved.get_compound("data").unwrap();
        assert_eq!(data.get_compound("DisplaySlots").unwrap().get_string("custom_slot"), Some("keep"));
        let alice = data.get_list("PlayerScores").unwrap().iter().find_map(|tag| match tag {
            Tag::Compound(c) if c.get_string("Name") == Some("Alice") => Some(c), _ => None,
        }).unwrap();
        assert_eq!(alice.get_bool("Locked"), Some(true));
        let bob = data.get_list("PlayerScores").unwrap().iter().find_map(|tag| match tag {
            Tag::Compound(c) if c.get_string("Name") == Some("Bob") => Some(c), _ => None,
        }).unwrap();
        assert_eq!(bob.get_bool("Locked"), Some(true), "new Native Score instances start locked");
        let points = data.get_list("Objectives").unwrap().iter().find_map(|tag| match tag {
            Tag::Compound(c) if c.get_string("Name") == Some("points") => Some(c), _ => None,
        }).unwrap();
        assert_eq!(points.get_string("RenderType"), Some("hearts"));
        drop(reopened); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_scoreboard_refuses_world_open_without_replacing_file() {
        let dir = std::env::temp_dir().join(format!("mc_bad_scoreboard_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let path = super::TeamSavedData::path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"invalid scoreboard").unwrap();
        let context = std::sync::Arc::new(component_core::registry_context::RegistryContext::default());
        assert!(crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid scoreboard");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn team_friendly_fire_rule() {
        let mut sb = Scoreboard::default();
        sb.add_team("alpha").unwrap();
        assert!(sb.can_attack(Some("alpha"), Some("alpha")));
        sb.teams.get_mut("alpha").unwrap().friendly_fire = false;
        assert!(!sb.can_attack(Some("alpha"), Some("alpha")));
        assert!(sb.can_attack(Some("alpha"), Some("beta")));
        assert!(sb.can_attack(None, Some("alpha")));
    }

    #[test]
    fn display_slots() {
        assert_eq!(DisplaySlot::List as u8, 0);
        assert_eq!(DisplaySlot::Sidebar as u8, 1);
        assert_eq!(DisplaySlot::BelowName as u8, 2);
        assert_eq!(DisplaySlot::TeamRed as u8, 15);
        assert_eq!(DisplaySlot::TeamWhite as u8, 18);
        let mut sb = Scoreboard::default();
        sb.add_objective("s", "dummy").unwrap();
        sb.displays.insert(1, "s".into());
        assert_eq!(sb.displays[&1], "s");
    }
}

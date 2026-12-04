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
    /// holder → objective → score
    pub scores: HashMap<String, HashMap<String, i32>>,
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
        self.scores
            .entry(holder.to_string())
            .or_default()
            .entry(objective.to_string())
            .and_modify(|v| *v += delta)
            .or_insert(delta);
        Ok(self.scores[holder][objective])
    }

    pub fn set_score(&mut self, holder: &str, objective: &str, value: i32) -> i32 {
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

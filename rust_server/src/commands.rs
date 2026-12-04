//! Command registry surface (L4-407), replicated from
//! `server/commands/*.java` root registrations (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E30):
//!  - 26.3 commands live in `server/commands/` (113 files, 407 literals);
//!    88 root command names (aliases included: tp, tell, w, tm, xp).
//!  - The old int permission levels 0-4 survived as an enum:
//!    PermissionLevel { ALL=0, MODERATORS=1, GAMEMASTERS=2, ADMINS=3,
//!    OWNERS=4 } (server/permissions/PermissionLevel.java L6-10), but the
//!    check mechanism is now PermissionSet/Permission (Permission.Atom ids
//!    like "commands/entity_selectors", chat atoms "chat/send_messages"... —
//!    Permissions.java). Commands without a LEVEL_* requires use chat
//!    permission atoms or player permission sets ("Player" rows here).
//!  - COMMAND_PREFIX = "/" (Commands.java L16); the dispatcher is a
//!    Brigadier CommandDispatcher built at server load
//!    (ReloadableServerResources L39).
//!  - Execution/parsing semantics (argument types, redirects, predicates)
//!    are the full command pipeline — beyond the registry surface this
//!    module fixes.

use crate::commands_data::ROOT_COMMANDS;
use std::sync::LazyLock;

/// PermissionLevel (server/permissions/PermissionLevel.java L6-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PermissionLevel {
    All = 0,
    Moderators = 1,
    Gamemasters = 2,
    Admins = 3,
    Owners = 4,
    /// Row marker: no LEVEL_* requires found — chat atoms / permission sets.
    Player = 5,
}

impl PermissionLevel {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::All,
            1 => Self::Moderators,
            2 => Self::Gamemasters,
            3 => Self::Admins,
            4 => Self::Owners,
            _ => Self::Player,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Moderators => "moderators",
            Self::Gamemasters => "gamemasters",
            Self::Admins => "admins",
            Self::Owners => "owners",
            Self::Player => "player",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RootCommand {
    pub name: &'static str,
    pub required_level: PermissionLevel,
}

#[derive(Debug, Clone)]
pub struct CommandRegistry {
    commands: Vec<RootCommand>,
}

impl CommandRegistry {
    pub fn builtin() -> Self {
        let commands = ROOT_COMMANDS
            .iter()
            .map(|(name, lvl)| RootCommand { name, required_level: PermissionLevel::from_u8(*lvl) })
            .collect();
        CommandRegistry { commands }
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn get(&self, name: &str) -> Option<&RootCommand> {
        self.commands.iter().find(|c| c.name == name)
    }

    /// Permission level required to run `name` (None when unknown).
    pub fn required_level(&self, name: &str) -> Option<PermissionLevel> {
        self.get(name).map(|c| c.required_level)
    }

    pub fn iter(&self) -> impl Iterator<Item = &RootCommand> {
        self.commands.iter()
    }
}

pub static COMMANDS: LazyLock<CommandRegistry> = LazyLock::new(CommandRegistry::builtin);

/// COMMAND_PREFIX (Commands.java L16).
pub const COMMAND_PREFIX: &str = "/";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_size() {
        assert_eq!(COMMANDS.len(), 88);
        assert_eq!(ROOT_COMMANDS.len(), 88);
    }

    #[test]
    fn known_command_levels() {
        assert_eq!(COMMANDS.required_level("stop"), Some(PermissionLevel::Owners));
        assert_eq!(COMMANDS.required_level("ban"), Some(PermissionLevel::Admins));
        assert_eq!(COMMANDS.required_level("say"), Some(PermissionLevel::Gamemasters));
        assert_eq!(COMMANDS.required_level("give"), Some(PermissionLevel::Gamemasters));
        assert_eq!(COMMANDS.required_level("scoreboard"), Some(PermissionLevel::Gamemasters));
        assert_eq!(COMMANDS.required_level("time"), Some(PermissionLevel::Gamemasters));
        assert_eq!(COMMANDS.required_level("gamemode"), Some(PermissionLevel::Gamemasters));
        assert_eq!(COMMANDS.required_level("jfr"), Some(PermissionLevel::Owners));
        assert_eq!(COMMANDS.required_level("whitelist"), Some(PermissionLevel::Admins));
    }

    #[test]
    fn chat_commands_have_no_level_requirement() {
        // msg/tell/w and friends gate on chat permission atoms, not LEVEL_*
        assert_eq!(COMMANDS.required_level("tell"), Some(PermissionLevel::Player));
        assert_eq!(COMMANDS.required_level("w"), Some(PermissionLevel::Player));
        assert_eq!(COMMANDS.required_level("tm"), Some(PermissionLevel::Player));
        assert_eq!(COMMANDS.required_level("list"), Some(PermissionLevel::Player));
        assert_eq!(COMMANDS.required_level("trigger"), Some(PermissionLevel::Player));
    }

    #[test]
    fn aliases_resolve_to_registered_entries() {
        assert!(COMMANDS.get("tp").is_some());
        assert!(COMMANDS.get("teleport").is_some());
        assert!(COMMANDS.get("xp").is_some());
        assert!(COMMANDS.get("experience").is_some());
        assert!(COMMANDS.get("bogus").is_none());
        assert_eq!(COMMANDS.required_level("tp"), COMMANDS.required_level("teleport"));
    }

    #[test]
    fn permission_level_ids_and_names() {
        assert_eq!(PermissionLevel::All as u8, 0);
        assert_eq!(PermissionLevel::Owners as u8, 4);
        assert_eq!(PermissionLevel::from_u8(3), PermissionLevel::Admins);
        assert_eq!(PermissionLevel::from_u8(9), PermissionLevel::Player); // clamps to marker
        assert_eq!(PermissionLevel::Gamemasters.name(), "gamemasters");
    }

    #[test]
    fn command_prefix() {
        assert_eq!(COMMAND_PREFIX, "/");
    }
}

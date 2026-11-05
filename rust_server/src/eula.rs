//! `eula.txt` handling replicated from `net.minecraft.server.Eula` (L16-85):
//!  - file missing/unreadable -> write the default template and refuse to start;
//!  - template: `#By changing the setting below to TRUE you are indicating your agreement
//!     to our EULA (https://aka.ms/minecraft-eula).` + `eula=false`.

const EULA_TEMPLATE: &str = "By changing the setting below to TRUE you are indicating your agreement to our EULA (https://aka.ms/minecraft-eula).";

/// Load the EULA flag; on any read failure write defaults and return `false`.
pub fn load_eula(path: &std::path::Path) -> bool {
    match std::fs::read_to_string(path) {
        Ok(content) => content
            .lines()
            .find_map(|l| l.trim().strip_prefix("eula="))
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false),
        Err(_) => {
            save_eula_defaults(path);
            false
        }
    }
}

fn save_eula_defaults(path: &std::path::Path) {
    use time::macros::format_description;
    let fmt = format_description!("[year]/[month]/[day] [hour]:[minute]:[second]");
    let now = time::OffsetDateTime::now_utc();
    let ts = now.format(&fmt).unwrap_or_else(|_| now.to_string());
    let body = format!("#{}\n# {}\neula=false\n", ts, EULA_TEMPLATE);
    if let Err(e) = std::fs::write(path, body) {
        eprintln!("Failed to save {}", path.display());
    }
}

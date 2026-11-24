//! Locale lookup and `TranslatableContents` argument substitution (26.3).
//!
//! The client used to render a translatable chat component by emitting its
//! `translate` key verbatim and concatenating its `with` arguments, so a server
//! death message showed up as
//! `death.attack.arrowE398Playentity.minecraft.pillager` instead of
//! `E398Play was shot by Pillager`.
//!
//! Vanilla resolves a translatable component through `Language#getOrDefault`
//! and formats it with the component's arguments.  The formatting rules below
//! follow `StringDecomposer`/`TranslatableContents`:
//!
//!  - `%s` consumes the next positional argument.
//!  - `%1$s` takes argument 1 explicitly (1-based); the index may repeat and
//!    may go backwards.
//!  - `%%` is a literal `%`.
//!  - A malformed specifier is left in the output verbatim rather than dropping
//!    text, which matches vanilla's forgiving behaviour for bad translations.
//!
//! The table itself is generated from the pinned 26.3 jar by
//! `work/gen_lang_data.py`; nothing here is hand-written.

use crate::lang_data::{LANG_KEYS, LANG_VALUES};

/// `Language#getOrDefault`: the translation for `key`, or the key itself.
pub fn translate(key: &str) -> Option<&'static str> {
    match LANG_KEYS.binary_search(&key) {
        Ok(index) => Some(LANG_VALUES[index]),
        Err(_) => None,
    }
}

/// Resolve `key` and substitute `args`.
///
/// Returns `None` when the key is unknown, so the caller can preserve the
/// component's `fallback` (or the key) rather than inventing text.
pub fn translate_with_args(key: &str, args: &[String]) -> Option<String> {
    let template = translate(key)?;
    Some(format_template(template, args))
}

/// Apply `%s` / `%N$s` / `%%` substitution.
///
/// Arguments are 1-based in the explicit form and consumed left-to-right in the
/// implicit form, exactly as `String.format` behaves for these specifiers.  A
/// specifier with no matching argument renders as the raw specifier text rather
/// than panicking, so a mismatched translation degrades visibly instead of
/// crashing the client.
pub fn format_template(template: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut next_implicit = 0usize;
    let bytes: Vec<char> = template.chars().collect();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = bytes[i];
        if ch != '%' {
            out.push(ch);
            i += 1;
            continue;
        }
        // `%%` -> literal percent
        if i + 1 < bytes.len() && bytes[i + 1] == '%' {
            out.push('%');
            i += 2;
            continue;
        }
        // Try `%N$s`
        if let Some((index, consumed)) = parse_explicit_specifier(&bytes[i..]) {
            match args.get(index) {
                Some(arg) => out.push_str(arg),
                None => out.extend(bytes[i..i + consumed].iter()),
            }
            i += consumed;
            continue;
        }
        // Try `%s`
        if i + 1 < bytes.len() && bytes[i + 1] == 's' {
            match args.get(next_implicit) {
                Some(arg) => {
                    out.push_str(arg);
                    next_implicit += 1;
                }
                None => out.push_str("%s"),
            }
            i += 2;
            continue;
        }
        // Anything else: keep the `%` and continue, like vanilla does for text
        // that is not a valid format string.
        out.push('%');
        i += 1;
    }
    out
}

/// Parse `%N$s` starting at `buf[0] == '%'`.  Returns `(zero_based_index, len)`.
fn parse_explicit_specifier(buf: &[char]) -> Option<(usize, usize)> {
    debug_assert_eq!(buf.first(), Some(&'%'));
    let mut i = 1usize;
    let mut value: usize = 0;
    let mut digits = 0usize;
    while i < buf.len() && buf[i].is_ascii_digit() {
        value = value.checked_mul(10)?.checked_add(buf[i].to_digit(10)? as usize)?;
        i += 1;
        digits += 1;
        if digits > 6 {
            return None;
        }
    }
    if digits == 0 || value == 0 {
        return None;
    }
    // Expect `$s`
    if i + 1 < buf.len() && buf[i] == '$' && buf[i + 1] == 's' {
        return Some((value - 1, i + 2));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn table_came_from_the_pinned_jar() {
        // The two keys the T3 screenshot exposed must resolve to real English.
        assert_eq!(translate("death.attack.arrow"), Some("%1$s was shot by %2$s"));
        assert_eq!(translate("entity.minecraft.pillager"), Some("Pillager"));
        assert!(translate("this.key.does.not.exist").is_none());
    }

    #[test]
    fn death_message_renders_like_vanilla() {
        // Exactly the T3 case: `death.attack.arrow` with (player, mob).
        let out = translate_with_args(
            "death.attack.arrow",
            &args(&["E398Play", "Pillager"]),
        );
        assert_eq!(out.as_deref(), Some("E398Play was shot by Pillager"));
    }

    #[test]
    fn implicit_and_explicit_specifiers_both_work() {
        assert_eq!(format_template("%s and %s", &args(&["a", "b"])), "a and b");
        assert_eq!(format_template("%2$s then %1$s", &args(&["a", "b"])), "b then a");
        // A position may be reused.
        assert_eq!(format_template("%1$s/%1$s", &args(&["x"])), "x/x");
    }

    #[test]
    fn percent_escape_is_literal() {
        assert_eq!(format_template("100%% sure", &args(&[])), "100% sure");
        // The official escape torture key `translation.test.escape` is the
        // literal text `"%%s %%%s %%%%s %%%%%s"`.  Derive the expected output
        // from Java's String.format rules rather than guessing:
        //   `%%s`     -> `%s`            `%%` is literal, the `s` is plain text, no arg
        //   `%%%s`    -> `%` + arg0      `%%` literal, then `%s` consumes arg0 = "a"
        //   `%%%%s`   -> `%%s`           two literal percents then plain `s`, no arg
        //   `%%%%%s`  -> `%%` + arg1     two literal percents, then `%s` consumes arg1 = "b"
        // so the result is `%s %a %%s %%b`.  Only two arguments are consumed.
        assert_eq!(
            translate_with_args("translation.test.escape", &args(&["a", "b", "c", "d"])),
            Some("%s %a %%s %%b".to_string())
        );
    }

    #[test]
    fn missing_arguments_degrade_visibly_instead_of_panicking() {
        assert_eq!(format_template("%s and %s", &args(&["only"])), "only and %s");
        assert_eq!(format_template("%3$s", &args(&["a"])), "%3$s");
    }

    #[test]
    fn malformed_percent_text_is_preserved() {
        // `translation.test.invalid` is "hi %" and `invalid2` is "hi %  s".
        assert_eq!(
            translate_with_args("translation.test.invalid", &args(&[])),
            Some("hi %".to_string())
        );
        assert_eq!(
            translate_with_args("translation.test.invalid2", &args(&[])),
            Some("hi %  s".to_string())
        );
    }

    #[test]
    fn unknown_key_returns_none_so_the_caller_can_use_fallback() {
        assert_eq!(translate_with_args("no.such.key", &args(&["a"])), None);
    }
}

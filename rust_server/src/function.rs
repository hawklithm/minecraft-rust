//! Datapack functions and macros (`net.minecraft.commands.functions.*` and
//! `net.minecraft.server.ServerFunctionLibrary` / `ServerFunctionManager`,
//! server-26.3.jar).
//!
//! This module owns the load / parse / execute / macro-substitute / recursion
//! path that the flat command registry and the line parser in `packs.rs` were
//! missing:
//!
//! * `CommandFunction.fromLines` line handling — `#` comments, `\` line
//!   continuation, the `//` and leading-`/` diagnostics, and the 2,000,000
//!   character command-line limit (`CommandFunction.java:25-85`);
//! * the macro split: a line starting with `$` becomes a `StringTemplate`
//!   (`CommandFunction.java:65-66`, `StringTemplate.java:42-101`), every other
//!   line stays a plain command. Once a function contains a macro template it
//!   is a `MacroFunction` and **all** entries become `MacroFunction.Entry`s
//!   (`FunctionBuilder.java:20-26,45-59`);
//! * `StringTemplate.fromString` / `substitute`: `$(name)` placeholders, names
//!   restricted to `Character.isLetterOrDigit || '_'`, an unterminated `$(` and
//!   a variable-free `$` line are hard errors, and substitution re-checks the
//!   command-line limit after every append;
//! * `MacroFunction.stringify`'s NBT-to-text rules (float/double through a
//!   15-fraction-digit decimal format, byte/short/long as integers, string
//!   verbatim) and the "missing arguments"/"missing argument" errors;
//! * `ServerFunctionLibrary` discovery: `<namespace>/function/*.mcfunction`
//!   under `data/`, ids `namespace:path`, with later packs shadowing earlier
//!   ones (the same rule as `PackSet::read`);
//! * the `#minecraft:tick` / `#minecraft:load` function tags
//!   (`ServerFunctionManager.TICK_FUNCTION_TAG` / `LOAD_FUNCTION_TAG`).
//!
//! ## Boundaries
//! - Execution is modelled as an ordered list of command strings handed back to
//!   the caller, which runs them through the existing command dispatcher. The
//!   native Brigadier `ContextChain`/`ExecutionContext` queue is not rebuilt.
//! - The recursion guard is a depth limit plus a call-stack cycle check; the
//!   native `MAX_QUEUE_DEPTH = 10_000_000` command-queue overflow guard
//!   (`ExecutionContext.java:20`) is not reproduced.
//! - `with`/`execute` argument sources (`NbtPathArgument` over block/entity
//!   data) are not modelled; macro arguments come from the `/function <id>
//!   {compound}` form only.

use std::collections::BTreeMap;

use crate::nbt::Tag;

/// `CommandFunction.checkCommandLineLength`: > 2,000,000 characters is fatal.
pub const MAX_FUNCTION_COMMAND_LENGTH: usize = 2_000_000;

/// The tag vanilla runs once after a resource reload.
pub const LOAD_FUNCTION_TAG: &str = "minecraft:load";

/// The tag vanilla runs every server tick.
pub const TICK_FUNCTION_TAG: &str = "minecraft:tick";

/// The native recursion budget used by this runtime. Vanilla bounds the command
/// queue instead (10,000,000 entries); a per-call depth limit is the
/// tractable equivalent here.
pub const MAX_FUNCTION_CALL_DEPTH: usize = 32;

/// `CommandFunction.checkCommandLineLength`.
pub fn check_command_line_length(line: &str) -> Result<(), String> {
    if line.chars().count() > MAX_FUNCTION_COMMAND_LENGTH {
        return Err(format!(
            "Command too long: {} characters",
            line.chars().count()
        ));
    }
    Ok(())
}

/// One parsed function line: either a literal command or a macro template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FunctionEntry {
    /// A plain command, already stripped of the leading `$` when it had none.
    Plain(String),
    /// `$`-prefixed line with `$(name)` placeholders.
    Macro(StringTemplate),
}

/// `net.minecraft.commands.functions.StringTemplate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringTemplate {
    /// `segments.len() == variables.len() + 1` (the trailing segment may be
    /// empty and is then omitted from the native `segments` list).
    pub segments: Vec<String>,
    pub variables: Vec<String>,
}

impl StringTemplate {
    /// `StringTemplate.fromString` (`StringTemplate.java:42-77`).
    ///
    /// `input` is the line **with** the leading `$` already removed.
    pub fn from_string(input: &str) -> Result<StringTemplate, String> {
        let chars: Vec<char> = input.chars().collect();
        let length = chars.len();
        let mut segments: Vec<String> = Vec::new();
        let mut variables: Vec<String> = Vec::new();
        let mut start = 0usize;
        let mut search = 0usize;
        loop {
            // `input.indexOf('$', search)`
            let Some(index) = (search..length).find(|&i| chars[i] == '$') else {
                if start == 0 {
                    return Err("No variables in macro".into());
                }
                if start != length {
                    segments.push(chars[start..].iter().collect());
                }
                return Ok(StringTemplate { segments, variables });
            };
            if index == length - 1 || chars[index + 1] != '(' {
                search = index + 1;
                continue;
            }
            // `segments.add(input.substring(start, index))`
            segments.push(chars[start..index].iter().collect());
            let Some(variable_end) = ((index + 1)..length).find(|&i| chars[i] == ')') else {
                return Err("Unterminated macro variable".into());
            };
            let variable: String = chars[index + 2..variable_end].iter().collect();
            if !is_valid_variable_name(&variable) {
                return Err(format!("Invalid macro variable name '{variable}'"));
            }
            variables.push(variable);
            start = variable_end + 1;
            search = start;
        }
    }

    /// `StringTemplate.substitute` (`StringTemplate.java:89-100`).
    pub fn substitute(&self, arguments: &[String]) -> Result<String, String> {
        let mut out = String::new();
        for (index, variable) in self.variables.iter().enumerate() {
            let Some(value) = arguments.get(index) else {
                return Err(format!("Missing substitution for '{variable}'"));
            };
            out.push_str(&self.segments[index]);
            out.push_str(value);
            check_command_line_length(&out)?;
        }
        if self.segments.len() > self.variables.len() {
            if let Some(last) = self.segments.last() {
                out.push_str(last);
            }
        }
        check_command_line_length(&out)?;
        Ok(out)
    }
}

/// `StringTemplate.isValidVariableName`: `Character.isLetterOrDigit || '_'`.
pub fn is_valid_variable_name(variable: &str) -> bool {
    !variable.is_empty() && variable.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// One loaded function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandFunction {
    /// The resource id, `namespace:path`.
    pub id: String,
    pub entries: Vec<FunctionEntry>,
    /// Distinct macro parameter names in first-appearance order
    /// (`FunctionBuilder.macroArguments`).
    pub parameters: Vec<String>,
}

impl CommandFunction {
    /// `CommandFunction.fromLines` (`CommandFunction.java:31-78`).
    ///
    /// `lines` is the raw file split on newlines; blank and `#` lines are
    /// skipped, `\`-terminated lines are concatenated, and a leading `$` turns
    /// the line into a macro template.
    pub fn from_lines(id: &str, lines: &[&str]) -> Result<CommandFunction, String> {
        let mut entries: Vec<FunctionEntry> = Vec::new();
        let mut parameters: Vec<String> = Vec::new();
        let mut index = 0usize;
        while index < lines.len() {
            let line_number = index + 1;
            let mut line = lines[index].trim().to_string();
            // Line continuation: a trailing `\` joins the next trimmed line.
            while line.ends_with('\\') {
                index += 1;
                if index == lines.len() {
                    return Err("Line continuation at end of file".into());
                }
                line.pop();
                line.push_str(lines[index].trim());
                check_command_line_length(&line)?;
            }
            check_command_line_length(&line)?;
            index += 1;
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with("//") {
                return Err(format!(
                    "Unknown or invalid command '{line}' on line {line_number} \
                     (if you intended to make a comment, use '#' not '//')"
                ));
            }
            if line.starts_with('/') {
                let name: String = line
                    .chars()
                    .skip(1)
                    .take_while(|c| !c.is_whitespace())
                    .collect();
                return Err(format!(
                    "Unknown or invalid command '{line}' on line {line_number} \
                     (did you mean '{name}'? Do not use a preceding forwards slash.)"
                ));
            }
            if let Some(template) = line.strip_prefix('$') {
                let template = StringTemplate::from_string(template).map_err(|error| {
                    format!("Can't parse function line {line_number}: '{line}': {error}")
                })?;
                // `FunctionBuilder.getArgumentIndex`: first-appearance order.
                for variable in &template.variables {
                    if !parameters.contains(variable) {
                        parameters.push(variable.clone());
                    }
                }
                entries.push(FunctionEntry::Macro(template));
            } else {
                entries.push(FunctionEntry::Plain(line));
            }
        }
        // `FunctionBuilder.build`: a function with any macro line becomes a
        // `MacroFunction` whose plain entries are wrapped `PlainTextEntry`s.
        Ok(CommandFunction {
            id: id.to_string(),
            entries,
            parameters,
        })
    }

    pub fn is_macro(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry, FunctionEntry::Macro(_)))
    }

    /// `MacroFunction.instantiate` + `substituteAndParse`: resolve every
    /// template against `arguments` and return the executable command list.
    ///
    /// A macro function with `arguments == None` fails with the native
    /// "missing arguments" error; a plain function ignores `arguments`.
    pub fn instantiate(
        &self,
        arguments: Option<&crate::nbt::Compound>,
    ) -> Result<Vec<String>, String> {
        if !self.is_macro() {
            return Ok(self
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    FunctionEntry::Plain(command) => Some(command.clone()),
                    FunctionEntry::Macro(_) => None,
                })
                .collect());
        }
        let Some(arguments) = arguments else {
            return Err(format!("Missing arguments for {}", self.id));
        };
        // `MacroFunction.instantiate`: every declared parameter must be present.
        let mut values: Vec<String> = Vec::with_capacity(self.parameters.len());
        for parameter in &self.parameters {
            let Some(value) = arguments.get(parameter) else {
                return Err(format!(
                    "Missing argument '{parameter}' for {}",
                    self.id
                ));
            };
            values.push(stringify(value));
        }
        let mut commands = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            match entry {
                FunctionEntry::Plain(command) => commands.push(command.clone()),
                FunctionEntry::Macro(template) => {
                    // Resolve through the declared parameter order so a
                    // template reusing a parameter sees the same value.
                    let resolved: Vec<String> = template
                        .variables
                        .iter()
                        .map(|variable| {
                            let index = self
                                .parameters
                                .iter()
                                .position(|p| p == variable)
                                .ok_or_else(|| {
                                    format!("Unknown macro parameter '{variable}'")
                                })?;
                            Ok(values[index].clone())
                        })
                        .collect::<Result<_, String>>()?;
                    commands.push(template.substitute(&resolved)?);
                }
            }
        }
        Ok(commands)
    }
}

/// `MacroFunction.stringify` (`MacroFunction.java:89-141`).
///
/// The native switch covers Float/Double/Byte/Short/Long/String explicitly and
/// falls back to `tag.toString()` for every other tag type; NBT's
/// `Tag.toString()` renders primitives as their bare value and compound types
/// as SNBT, so the integer types are rendered numerically here.
pub fn stringify(tag: &Tag) -> String {
    match tag {
        Tag::Float(value) => format_decimal(*value as f64),
        Tag::Double(value) => format_decimal(*value),
        Tag::Byte(value) => (*value as i32).to_string(),
        Tag::Short(value) => (*value as i32).to_string(),
        Tag::Int(value) => value.to_string(),
        Tag::Long(value) => value.to_string(),
        Tag::String(value) => value.clone(),
        Tag::ByteArray(values) => format!(
            "[B;{}]",
            values
                .iter()
                .map(|v| format!("{v}B"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::IntArray(values) => format!(
            "[I;{}]",
            values
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::LongArray(values) => format!(
            "[L;{}]",
            values
                .iter()
                .map(|v| format!("{v}L"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::List(values) => format!(
            "[{}]",
            values
                .iter()
                .map(stringify)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::Compound(compound) => {
            let body = compound
                .entries()
                .map(|(key, value)| format!("{key}:{}", stringify(value)))
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{body}}}")
        }
        Tag::String16(units) => String::from_utf16_lossy(units),
        Tag::NativeList(_) => String::new(),
    }
}

/// `DecimalFormat` with `setMaximumFractionDigits(15)` under `Locale.ROOT`:
/// at most 15 fraction digits, trailing zeros trimmed, and `-0` normalised.
fn format_decimal(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let mut text = format!("{value:.15}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" {
        "0".to_string()
    } else {
        text
    }
}

/// `ServerFunctionLibrary`: every loaded function plus the two function tags.
#[derive(Debug, Clone, Default)]
pub struct FunctionLibrary {
    functions: BTreeMap<String, CommandFunction>,
    tags: BTreeMap<String, Vec<String>>,
}

impl FunctionLibrary {
    /// Discover `data/<namespace>/function/*.mcfunction` from a pack set.
    ///
    /// Later packs shadow earlier ones, so the set's priority order is applied
    /// by walking it from lowest to highest. Unparsable functions are reported
    /// rather than aborting the whole load (`ServerFunctionLibrary.reload` logs
    /// and drops a failed function).
    pub fn load(set: &crate::packs::PackSet) -> (FunctionLibrary, Vec<String>) {
        let mut library = FunctionLibrary::default();
        let mut errors = Vec::new();
        for pack in set.packs() {
            let namespaces = pack.list_dir("data");
            for namespace in namespaces {
                let dir = format!("data/{namespace}/function");
                for entry in list_mcfunction_files(pack, &dir) {
                    let path = format!("{dir}/{entry}");
                    let Some(bytes) = pack.read(&path) else { continue };
                    let Ok(text) = String::from_utf8(bytes) else {
                        errors.push(format!("{namespace}:{entry} is not valid UTF-8"));
                        continue;
                    };
                    let lines: Vec<&str> = text.lines().collect();
                    let id = format!("{namespace}:{}", entry.trim_end_matches(".mcfunction"));
                    match CommandFunction::from_lines(&id, &lines) {
                        Ok(function) => {
                            library.functions.insert(id, function);
                        }
                        Err(error) => errors.push(format!("{id}: {error}")),
                    }
                }
            }
        }
        library.rebuild_tag_placeholders();
        (library, errors)
    }

    /// Vanilla's `#minecraft:load` / `#minecraft:tick` always exist as tags
    /// (`getTag` returns an empty collection when no tag file declares them).
    fn rebuild_tag_placeholders(&mut self) {
        self.tags.clear();
        self.tags
            .insert(LOAD_FUNCTION_TAG.to_string(), Vec::new());
        self.tags
            .insert(TICK_FUNCTION_TAG.to_string(), Vec::new());
    }

    /// Apply one `data/minecraft/tags/function/<name>.json` value
    /// (`TagLoader` shape: `{"values": ["ns:path", {"id": "ns:path",
    /// "required": bool}]}`).
    pub fn apply_tag_json(&mut self, tag: &str, value: &serde_json::Value) {
        let mut ids = Vec::new();
        if let Some(values) = value.get("values").and_then(|v| v.as_array()) {
            for entry in values {
                let id = match entry {
                    serde_json::Value::String(id) => Some(id.clone()),
                    serde_json::Value::Object(map) => {
                        map.get("id").and_then(|v| v.as_str()).map(str::to_string)
                    }
                    _ => None,
                };
                if let Some(id) = id {
                    ids.push(normalise_id(&id));
                }
            }
        }
        self.tags.insert(normalise_id(tag), ids);
    }

    /// Load the `data/*/tags/function/*.json` files from a pack set.
    pub fn load_tags(&mut self, set: &crate::packs::PackSet) -> Vec<String> {
        let mut errors = Vec::new();
        for pack in set.packs() {
            for namespace in pack.list_dir("data") {
                let dir = format!("data/{namespace}/tags/function");
                for entry in pack.list_dir(&dir) {
                    if !entry.ends_with(".json") {
                        continue;
                    }
                    let path = format!("{dir}/{entry}");
                    let Some(bytes) = pack.read(&path) else { continue };
                    let Ok(text) = String::from_utf8(bytes) else {
                        errors.push(format!("{namespace}:{entry} is not valid UTF-8"));
                        continue;
                    };
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                        errors.push(format!("{namespace}:{entry} is not valid JSON"));
                        continue;
                    };
                    let name = entry.trim_end_matches(".json");
                    let tag = format!("{namespace}:{name}");
                    self.apply_tag_json(&tag, &value);
                }
            }
        }
        errors
    }

    pub fn get(&self, id: &str) -> Option<&CommandFunction> {
        self.functions.get(&normalise_id(id))
    }

    /// `ServerFunctionManager.getTag`.
    pub fn tag(&self, tag: &str) -> Vec<&CommandFunction> {
        self.tags
            .get(&normalise_id(tag))
            .map(|ids| ids.iter().filter_map(|id| self.get(id)).collect())
            .unwrap_or_default()
    }

    /// Every loaded function id, sorted.
    pub fn ids(&self) -> Vec<String> {
        self.functions.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.functions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
    }
}

/// `FileToIdConverter.listMatchingResources` reduced to the flat `function/`
/// directory: every `*.mcfunction` entry is a function.
fn list_mcfunction_files(pack: &crate::packs::Pack, dir: &str) -> Vec<String> {
    pack.list_dir(dir)
        .into_iter()
        .filter(|name| name.ends_with(".mcfunction"))
        .collect()
}

/// `ResourceLocation` without a namespace defaults to `minecraft`.
pub fn normalise_id(id: &str) -> String {
    if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    }
}

/// One function call frame, used to detect runaway recursion.
#[derive(Debug, Clone, Default)]
pub struct CallStack {
    frames: Vec<String>,
}

impl CallStack {
    pub fn new() -> Self {
        CallStack { frames: Vec::new() }
    }

    /// Push `id`, refusing a frame that would exceed
    /// `MAX_FUNCTION_CALL_DEPTH` or re-enter a function already on the stack
    /// (an unguarded cycle).
    pub fn push(&mut self, id: &str) -> Result<(), String> {
        if self.frames.len() >= MAX_FUNCTION_CALL_DEPTH {
            return Err(format!(
                "Function call depth exceeded {MAX_FUNCTION_CALL_DEPTH} at {id}"
            ));
        }
        if self.frames.iter().any(|frame| frame == id) {
            return Err(format!("Recursive function call detected at {id}"));
        }
        self.frames.push(id.to_string());
        Ok(())
    }

    pub fn pop(&mut self) {
        self.frames.pop();
    }

    pub fn depth(&self) -> usize {
        self.frames.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_template_parses_and_substitutes() {
        let template = StringTemplate::from_string("say $(a) and $(b)!").unwrap();
        assert_eq!(template.variables, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            template
                .substitute(&["hello".to_string(), "world".to_string()])
                .unwrap(),
            "say hello and world!"
        );
        // The same variable may appear twice.
        let repeated = StringTemplate::from_string("tp @s $(x) 64 $(x)").unwrap();
        assert_eq!(repeated.variables, vec!["x".to_string(), "x".to_string()]);
        assert_eq!(
            repeated
                .substitute(&["8".to_string(), "8".to_string()])
                .unwrap(),
            "tp @s 8 64 8"
        );
    }

    #[test]
    fn string_template_rejects_the_native_error_cases() {
        assert_eq!(
            StringTemplate::from_string("say hello").unwrap_err(),
            "No variables in macro"
        );
        assert_eq!(
            StringTemplate::from_string("say $(unterminated").unwrap_err(),
            "Unterminated macro variable"
        );
        assert!(StringTemplate::from_string("say $(bad name)")
            .unwrap_err()
            .contains("Invalid macro variable name"));
        // A `$` not followed by `(` is not a placeholder, so the line has no
        // variables at all.
        assert_eq!(
            StringTemplate::from_string("say $ not a var").unwrap_err(),
            "No variables in macro"
        );
    }

    #[test]
    fn from_lines_skips_comments_and_joins_continuations() {
        let lines = [
            "# a comment",
            "",
            "say one",
            "say two \\",
            "  and three",
            "   ",
        ];
        let function = CommandFunction::from_lines("test:joined", &lines).unwrap();
        assert_eq!(
            function.entries,
            vec![
                FunctionEntry::Plain("say one".into()),
                FunctionEntry::Plain("say two and three".into()),
            ]
        );
        assert!(!function.is_macro());
        assert!(function.parameters.is_empty());
    }

    #[test]
    fn from_lines_rejects_forwards_slash_and_double_slash() {
        let error = CommandFunction::from_lines("test:slash", &["/say hi"]).unwrap_err();
        assert!(
            error.contains("Do not use a preceding forwards slash"),
            "{error}"
        );
        assert!(error.contains("did you mean 'say'"), "{error}");
        let error = CommandFunction::from_lines("test:comment", &["// say hi"]).unwrap_err();
        assert!(error.contains("use '#' not '//'"), "{error}");
        // A continuation at end of file is fatal.
        assert!(CommandFunction::from_lines("test:eof", &["say hi \\"])
            .unwrap_err()
            .contains("Line continuation at end of file"));
    }

    #[test]
    fn a_macro_line_makes_the_whole_function_a_macro() {
        let lines = [
            "say before",
            "$say $(message)",
            "$tp @s $(x) 64 $(z)",
        ];
        let function = CommandFunction::from_lines("test:macro", &lines).unwrap();
        assert!(function.is_macro());
        assert_eq!(
            function.parameters,
            vec![
                "message".to_string(),
                "x".to_string(),
                "z".to_string()
            ]
        );
        // Plain entries survive alongside macro entries.
        assert_eq!(
            function.entries[0],
            FunctionEntry::Plain("say before".into())
        );

        let mut arguments = crate::nbt::Compound::new();
        arguments.put_string("message", "hello there");
        arguments.put_int("x", 8);
        arguments.put_int("z", -3);
        let commands = function.instantiate(Some(&arguments)).unwrap();
        assert_eq!(
            commands,
            vec![
                "say before".to_string(),
                "say hello there".to_string(),
                "tp @s 8 64 -3".to_string(),
            ]
        );
    }

    #[test]
    fn macro_instantiation_reports_missing_arguments() {
        let function = CommandFunction::from_lines("test:needs", &["$say $(a)"]).unwrap();
        // No argument compound at all.
        let error = function.instantiate(None).unwrap_err();
        assert!(error.contains("Missing arguments"), "{error}");
        // A compound that lacks the parameter.
        let mut arguments = crate::nbt::Compound::new();
        arguments.put_string("other", "x");
        let error = function.instantiate(Some(&arguments)).unwrap_err();
        assert!(error.contains("Missing argument 'a'"), "{error}");
    }

    #[test]
    fn a_plain_function_ignores_arguments() {
        let function = CommandFunction::from_lines("test:plain", &["say hi"]).unwrap();
        assert_eq!(
            function.instantiate(None).unwrap(),
            vec!["say hi".to_string()]
        );
        assert_eq!(
            function
                .instantiate(Some(&crate::nbt::Compound::new()))
                .unwrap(),
            vec!["say hi".to_string()]
        );
    }

    #[test]
    fn nbt_values_stringify_like_the_native_macro_formatter() {
        assert_eq!(stringify(&Tag::Float(1.5)), "1.5");
        assert_eq!(stringify(&Tag::Double(1.0)), "1");
        assert_eq!(stringify(&Tag::Double(-0.0)), "0");
        assert_eq!(stringify(&Tag::Float(1.0 / 3.0)), "0.333333343267441");
        assert_eq!(stringify(&Tag::Byte(7)), "7");
        assert_eq!(stringify(&Tag::Short(-2)), "-2");
        assert_eq!(stringify(&Tag::Long(9_000_000_000)), "9000000000");
        assert_eq!(stringify(&Tag::String("text".into())), "text");
    }

    #[test]
    fn call_stack_guards_depth_and_cycles() {
        let mut stack = CallStack::new();
        stack.push("a:b").unwrap();
        stack.push("a:c").unwrap();
        assert_eq!(stack.depth(), 2);
        // Re-entering a frame already on the stack is refused.
        assert!(stack
            .push("a:b")
            .unwrap_err()
            .contains("Recursive function call"));
        stack.pop();
        assert_eq!(stack.depth(), 1);
        // The depth budget is enforced.
        let mut deep = CallStack::new();
        for index in 0..MAX_FUNCTION_CALL_DEPTH {
            deep.push(&format!("a:f{index}")).unwrap();
        }
        assert!(deep
            .push("a:overflow")
            .unwrap_err()
            .contains("depth exceeded"));
    }

    #[test]
    fn library_loads_functions_from_folder_packs_with_shadowing() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_functions_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let low = root.join("low");
        let high = root.join("high");
        for (dir, body) in [(&low, "say low"), (&high, "say high")] {
            std::fs::create_dir_all(dir.join("data/mypack/function")).unwrap();
            std::fs::write(
                dir.join("pack.mcmeta"),
                r#"{"pack":{"description":"t","pack_format":1}}"#,
            )
            .unwrap();
            std::fs::write(dir.join("data/mypack/function/hello.mcfunction"), body).unwrap();
        }
        // A function only the high pack has.
        std::fs::write(
            high.join("data/mypack/function/only_high.mcfunction"),
            "say unique",
        )
        .unwrap();
        // A malformed function is reported, not fatal.
        std::fs::write(
            high.join("data/mypack/function/broken.mcfunction"),
            "/say nope",
        )
        .unwrap();

        let mut set = crate::packs::PackSet::new();
        set.add(crate::packs::Pack::new_folder(&low).unwrap());
        set.add(crate::packs::Pack::new_folder(&high).unwrap());

        let (library, errors) = FunctionLibrary::load(&set);
        assert_eq!(
            library.len(),
            2,
            "hello is shadowed into one entry, plus only_high"
        );
        assert!(library.get("mypack:hello").is_some());
        assert!(library.get("mypack:only_high").is_some());
        assert_eq!(errors.len(), 1, "broken.mcfunction is reported");
        assert!(errors[0].contains("mypack:broken"), "{errors:?}");
        // The later (higher priority) pack wins.
        assert_eq!(
            library.get("mypack:hello").unwrap().entries,
            vec![FunctionEntry::Plain("say high".into())]
        );
        // An unqualified id defaults to `minecraft`.
        assert_eq!(normalise_id("hello"), "minecraft:hello");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn function_tags_accept_strings_and_id_objects() {
        let mut library = FunctionLibrary::default();
        library.apply_tag_json(
            "minecraft:tick",
            &serde_json::json!({
                "values": ["mypack:hello", {"id": "mypack:only_high", "required": true}]
            }),
        );
        // The tag resolves only ids that actually loaded; here none did, so the
        // list is empty but the tag itself exists.
        assert!(library.tag("minecraft:tick").is_empty());
        assert!(library.tag("minecraft:load").is_empty());
        assert_eq!(library.tag("mypack:unknown").len(), 0);
    }

    #[test]
    fn tag_json_resolves_loaded_functions() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_functags_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("data/mypack/function")).unwrap();
        std::fs::create_dir_all(root.join("data/minecraft/tags/function")).unwrap();
        std::fs::write(
            root.join("pack.mcmeta"),
            r#"{"pack":{"description":"t","pack_format":1}}"#,
        )
        .unwrap();
        std::fs::write(root.join("data/mypack/function/tick_me.mcfunction"), "say tick").unwrap();
        std::fs::write(
            root.join("data/minecraft/tags/function/tick.json"),
            r#"{"values":["mypack:tick_me"]}"#,
        )
        .unwrap();

        let mut set = crate::packs::PackSet::new();
        set.add(crate::packs::Pack::new_folder(&root).unwrap());
        let (mut library, errors) = FunctionLibrary::load(&set);
        assert!(errors.is_empty(), "{errors:?}");
        let tag_errors = library.load_tags(&set);
        assert!(tag_errors.is_empty(), "{tag_errors:?}");
        let ticking = library.tag("minecraft:tick");
        assert_eq!(ticking.len(), 1);
        assert_eq!(ticking[0].id, "mypack:tick_me");

        let _ = std::fs::remove_dir_all(&root);
    }
}

//! Chat component system, replicated from `net.minecraft.network.chat.*`
//! (see work/FINDINGS_LEDGER.md E17).
//!
//! JSON shape (ComponentSerialization L176-L201, Style L33-L53):
//!   literal      : `{"text":"...", ...style, "extra":[...]}`
//!   translatable : `{"translate":"key","fallback":?,"with":[...],"extra":[..]}`
//!   keybind      : `{"keybind":"key.jump"}`
//!   score        : `{"score":{"name":"..","objective":"..","value":?}}`
//!   selector     : `{"selector":"@p","separator":?}`
//!   nbt          : `{"nbt":"path","interpret":?,"separator":?,"block"/"entity"/"storage":...}`
//! Style keys: color, shadow_color, bold, italic, underlined, strikethrough,
//!             obfuscated, click_event, hover_event, insertion, font.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

// ---------------------------------------------------------------------------
// TextColor (16 named colors + #RRGGBB + legacy §-codes)
// ---------------------------------------------------------------------------

pub const BASIC_COLORS: [(&str, u32); 16] = [
    ("black", 0x000000),
    ("dark_blue", 0x0000AA),
    ("dark_green", 0x00AA00),
    ("dark_aqua", 0x00AAAA),
    ("dark_red", 0xAA0000),
    ("dark_purple", 0xAA00AA),
    ("gold", 0xFFAA00),
    ("gray", 0xAAAAAA),
    ("dark_gray", 0x555555),
    ("blue", 0x5555FF),
    ("green", 0x55FF55),
    ("aqua", 0x55FFFF),
    ("red", 0xFF5555),
    ("light_purple", 0xFF55FF),
    ("yellow", 0xFFFF55),
    ("white", 0xFFFFFF),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TextColor {
    Named(String),
    Rgb(u32),
}

impl TextColor {
    pub fn named(name: &str) -> Option<Self> {
        if BASIC_COLORS.iter().any(|(n, _)| *n == name) {
            Some(TextColor::Named(name.to_string()))
        } else {
            None
        }
    }
    /// Resolve to 24-bit RGB (named colors or explicit RGB).
    pub fn rgb(&self) -> u32 {
        match self {
            TextColor::Rgb(v) => *v & 0xFFFFFF,
            TextColor::Named(n) => BASIC_COLORS
                .iter()
                .find(|(name, _)| name == n)
                .map(|(_, v)| *v)
                .unwrap_or(0xFFFFFF),
        }
    }
    /// Legacy `§x` formatting code char (None for RGB colors).
    pub fn legacy_code(&self) -> Option<char> {
        const CODES: [char; 16] = [
            '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f',
        ];
        match self {
            TextColor::Named(n) => BASIC_COLORS
                .iter()
                .position(|(name, _)| name == n)
                .map(|i| CODES[i]),
            TextColor::Rgb(_) => None,
        }
    }
    pub fn to_json(&self) -> Value {
        match self {
            TextColor::Named(n) => Value::String(n.clone()),
            TextColor::Rgb(v) => Value::String(format!("#{:06X}", v & 0xFFFFFF)),
        }
    }
    pub fn from_json(v: &Value) -> Option<Self> {
        let s = v.as_str()?;
        if let Some(hex) = s.strip_prefix('#') {
            u32::from_str_radix(hex, 16).ok().map(TextColor::Rgb)
        } else {
            TextColor::named(s)
        }
    }
}

// ---------------------------------------------------------------------------
// Style
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Style {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<TextColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underlined: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strikethrough: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub obfuscated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insertion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click_event: Option<ClickEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hover_event: Option<HoverEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
}

impl Style {
    pub fn empty() -> Self {
        Self::default()
    }
    pub fn color(mut self, c: TextColor) -> Self {
        self.color = Some(c);
        self
    }
    pub fn bold(mut self, v: bool) -> Self {
        self.bold = Some(v);
        self
    }
    pub fn italic(mut self, v: bool) -> Self {
        self.italic = Some(v);
        self
    }
    /// Style inheritance: `parent` first, non-None entries of `child` override.
    pub fn apply_parent(&self, parent: &Style) -> Style {
        Style {
            color: self.color.clone().or_else(|| parent.color.clone()),
            bold: self.bold.or(parent.bold),
            italic: self.italic.or(parent.italic),
            underlined: self.underlined.or(parent.underlined),
            strikethrough: self.strikethrough.or(parent.strikethrough),
            obfuscated: self.obfuscated.or(parent.obfuscated),
            insertion: self.insertion.clone().or_else(|| parent.insertion.clone()),
            click_event: self.click_event.clone().or_else(|| parent.click_event.clone()),
            hover_event: self.hover_event.clone().or_else(|| parent.hover_event.clone()),
            font: self.font.clone().or_else(|| parent.font.clone()),
        }
    }
    pub fn to_json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if let Some(c) = &self.color {
            m.insert("color".into(), c.to_json());
        }
        for (k, v) in [
            ("bold", self.bold),
            ("italic", self.italic),
            ("underlined", self.underlined),
            ("strikethrough", self.strikethrough),
            ("obfuscated", self.obfuscated),
        ] {
            if let Some(v) = v {
                m.insert(k.into(), Value::Bool(v));
            }
        }
        if let Some(i) = &self.insertion {
            m.insert("insertion".into(), Value::String(i.clone()));
        }
        if let Some(f) = &self.font {
            m.insert("font".into(), Value::String(f.clone()));
        }
        if let Some(c) = &self.click_event {
            m.insert("click_event".into(), c.to_json());
        }
        if let Some(h) = &self.hover_event {
            m.insert("hover_event".into(), h.to_json());
        }
        m
    }
    pub fn from_json(m: &Map<String, Value>) -> Self {
        let flag = |k: &str| m.get(k).and_then(|v| v.as_bool());
        Style {
            color: m.get("color").and_then(TextColor::from_json),
            bold: flag("bold"),
            italic: flag("italic"),
            underlined: flag("underlined"),
            strikethrough: flag("strikethrough"),
            obfuscated: flag("obfuscated"),
            insertion: m.get("insertion").and_then(|v| v.as_str()).map(str::to_string),
            font: m.get("font").and_then(|v| v.as_str()).map(str::to_string),
            click_event: m.get("click_event").and_then(ClickEvent::from_json),
            hover_event: m.get("hover_event").and_then(HoverEvent::from_json),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClickEvent {
    pub action: String,
    pub value: String,
}

impl ClickEvent {
    pub fn open_url(url: &str) -> Self {
        Self { action: "open_url".into(), value: url.into() }
    }
    pub fn run_command(cmd: &str) -> Self {
        Self { action: "run_command".into(), value: cmd.into() }
    }
    pub fn suggest_command(cmd: &str) -> Self {
        Self { action: "suggest_command".into(), value: cmd.into() }
    }
    pub fn copy_to_clipboard(s: &str) -> Self {
        Self { action: "copy_to_clipboard".into(), value: s.into() }
    }
    pub fn to_json(&self) -> Value {
        json!({ "action": self.action, "value": self.value })
    }
    pub fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            action: v.get("action")?.as_str()?.to_string(),
            value: v.get("value")?.as_str()?.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HoverEvent {
    pub action: String,
    pub contents: Value,
}

impl HoverEvent {
    pub fn show_text(c: Component) -> Self {
        Self { action: "show_text".into(), contents: c.to_json() }
    }
    pub fn to_json(&self) -> Value {
        json!({ "action": self.action, "contents": self.contents })
    }
    pub fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            action: v.get("action")?.as_str()?.to_string(),
            contents: v.get("contents")?.clone(),
        })
    }
}

// ---------------------------------------------------------------------------
// Component
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Component {
    Literal { text: String, style: Style, extra: Vec<Component> },
    Translatable { key: String, fallback: Option<String>, args: Vec<Component>, style: Style, extra: Vec<Component> },
    Keybind { key: String, style: Style, extra: Vec<Component> },
    Score { name: String, objective: String, value: Option<String>, style: Style, extra: Vec<Component> },
    Selector { selector: String, separator: Option<Box<Component>>, style: Style, extra: Vec<Component> },
    Nbt { path: String, interpret: bool, separator: Option<Box<Component>>, source: Value, style: Style, extra: Vec<Component> },
}

impl Component {
    pub fn literal(text: impl Into<String>) -> Self {
        Component::Literal { text: text.into(), style: Style::empty(), extra: Vec::new() }
    }
    pub fn translatable(key: impl Into<String>) -> Self {
        Component::Translatable {
            key: key.into(),
            fallback: None,
            args: Vec::new(),
            style: Style::empty(),
            extra: Vec::new(),
        }
    }
    pub fn translatable_args(key: impl Into<String>, args: Vec<Component>) -> Self {
        Component::Translatable {
            key: key.into(),
            fallback: None,
            args,
            style: Style::empty(),
            extra: Vec::new(),
        }
    }
    pub fn keybind(k: impl Into<String>) -> Self {
        Component::Keybind { key: k.into(), style: Style::empty(), extra: Vec::new() }
    }
    pub fn score(name: impl Into<String>, objective: impl Into<String>) -> Self {
        Component::Score {
            name: name.into(),
            objective: objective.into(),
            value: None,
            style: Style::empty(),
            extra: Vec::new(),
        }
    }
    pub fn selector(sel: impl Into<String>) -> Self {
        Component::Selector {
            selector: sel.into(),
            separator: None,
            style: Style::empty(),
            extra: Vec::new(),
        }
    }
    /// `Component#empty` — an empty literal.
    pub fn empty() -> Self {
        Component::literal("")
    }

    pub fn style(&self) -> &Style {
        match self {
            Component::Literal { style, .. }
            | Component::Translatable { style, .. }
            | Component::Keybind { style, .. }
            | Component::Score { style, .. }
            | Component::Selector { style, .. }
            | Component::Nbt { style, .. } => style,
        }
    }

    pub fn extra(&self) -> &[Component] {
        match self {
            Component::Literal { extra, .. }
            | Component::Translatable { extra, .. }
            | Component::Keybind { extra, .. }
            | Component::Score { extra, .. }
            | Component::Selector { extra, .. }
            | Component::Nbt { extra, .. } => extra,
        }
    }

    pub fn set_style(mut self, s: Style) -> Self {
        match &mut self {
            Component::Literal { style, .. }
            | Component::Translatable { style, .. }
            | Component::Keybind { style, .. }
            | Component::Score { style, .. }
            | Component::Selector { style, .. }
            | Component::Nbt { style, .. } => *style = s,
        }
        self
    }

    /// `MutableComponent#append` — appends a sibling.
    pub fn append(mut self, child: Component) -> Self {
        match &mut self {
            Component::Literal { extra, .. }
            | Component::Translatable { extra, .. }
            | Component::Keybind { extra, .. }
            | Component::Score { extra, .. }
            | Component::Selector { extra, .. }
            | Component::Nbt { extra, .. } => extra.push(child),
        }
        self
    }

    pub fn with_color(self, c: TextColor) -> Self {
        let s = self.style().clone().color(c);
        self.set_style(s)
    }

    pub fn with_bold(self, v: bool) -> Self {
        let s = self.style().clone().bold(v);
        self.set_style(s)
    }

    // ---- JSON -----------------------------------------------------------

    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        match self {
            Component::Literal { text, style, extra } => {
                m.insert("text".into(), Value::String(text.clone()));
                extend(&mut m, style, extra);
            }
            Component::Translatable { key, fallback, args, style, extra } => {
                m.insert("translate".into(), Value::String(key.clone()));
                if let Some(f) = fallback {
                    m.insert("fallback".into(), Value::String(f.clone()));
                }
                if !args.is_empty() {
                    m.insert("with".into(), Value::Array(args.iter().map(|a| a.to_json()).collect()));
                }
                extend(&mut m, style, extra);
            }
            Component::Keybind { key, style, extra } => {
                m.insert("keybind".into(), Value::String(key.clone()));
                extend(&mut m, style, extra);
            }
            Component::Score { name, objective, value, style, extra } => {
                let mut inner = Map::new();
                inner.insert("name".into(), Value::String(name.clone()));
                inner.insert("objective".into(), Value::String(objective.clone()));
                if let Some(v) = value {
                    inner.insert("value".into(), Value::String(v.clone()));
                }
                m.insert("score".into(), Value::Object(inner));
                extend(&mut m, style, extra);
            }
            Component::Selector { selector, separator, style, extra } => {
                m.insert("selector".into(), Value::String(selector.clone()));
                if let Some(sep) = separator {
                    m.insert("separator".into(), sep.to_json());
                }
                extend(&mut m, style, extra);
            }
            Component::Nbt { path, interpret, separator, source, style, extra } => {
                m.insert("nbt".into(), Value::String(path.clone()));
                if *interpret {
                    m.insert("interpret".into(), Value::Bool(true));
                }
                if let Some(sep) = separator {
                    m.insert("separator".into(), sep.to_json());
                }
                if let Value::Object(src) = source {
                    for (k, v) in src {
                        m.insert(k.clone(), v.clone());
                    }
                }
                extend(&mut m, style, extra);
            }
        }
        Value::Object(m)
    }

    pub fn to_json_string(&self) -> String {
        self.to_json().to_string()
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        if let Some(s) = v.as_str() {
            return Some(Component::literal(s));
        }
        let m = v.as_object()?;
        let style = Style::from_json(m);
        let extra: Vec<Component> = m
            .get("extra")
            .and_then(|e| e.as_array())
            .map(|a| a.iter().filter_map(Component::from_json).collect())
            .unwrap_or_default();

        if let Some(t) = m.get("text") {
            let text = t.as_str().map(str::to_string).or_else(|| t.as_i64().map(|n| n.to_string()))?;
            return Some(Component::Literal { text, style, extra });
        }
        if let Some(k) = m.get("translate") {
            return Some(Component::Translatable {
                key: k.as_str()?.to_string(),
                fallback: m.get("fallback").and_then(|f| f.as_str()).map(str::to_string),
                args: m
                    .get("with")
                    .and_then(|w| w.as_array())
                    .map(|a| a.iter().filter_map(Component::from_json).collect())
                    .unwrap_or_default(),
                style,
                extra,
            });
        }
        if let Some(k) = m.get("keybind") {
            return Some(Component::Keybind { key: k.as_str()?.to_string(), style, extra });
        }
        if let Some(sc) = m.get("score").and_then(|s| s.as_object()) {
            return Some(Component::Score {
                name: sc.get("name")?.as_str()?.to_string(),
                objective: sc.get("objective")?.as_str()?.to_string(),
                value: sc.get("value").and_then(|v| v.as_str()).map(str::to_string),
                style,
                extra,
            });
        }
        if let Some(s) = m.get("selector") {
            return Some(Component::Selector {
                selector: s.as_str()?.to_string(),
                separator: m.get("separator").and_then(Component::from_json).map(Box::new),
                style,
                extra,
            });
        }
        if let Some(p) = m.get("nbt") {
            let mut src = Map::new();
            for k in ["block", "entity", "storage"] {
                if let Some(v) = m.get(k) {
                    src.insert(k.to_string(), v.clone());
                }
            }
            return Some(Component::Nbt {
                path: p.as_str()?.to_string(),
                interpret: m.get("interpret").and_then(|i| i.as_bool()).unwrap_or(false),
                separator: m.get("separator").and_then(Component::from_json).map(Box::new),
                source: Value::Object(src),
                style,
                extra,
            });
        }
        // `{"extra":[...]}` only — treat as empty literal with children.
        if !extra.is_empty() {
            return Some(Component::Literal { text: String::new(), style, extra });
        }
        None
    }

    // ---- rendering ------------------------------------------------------

    /// Flatten to plain text (translation keys resolved via `translate`, unknown
    /// keys fall back to their key or the provided fallback).
    pub fn to_plain_text<F>(&self, translate: &F) -> String
    where
        F: Fn(&str, &[String]) -> Option<String>,
    {
        let mut out = String::new();
        self.render(&mut out, translate, &Style::empty());
        out
    }

    fn render<F>(&self, out: &mut String, translate: &F, parent: &Style)
    where
        F: Fn(&str, &[String]) -> Option<String>,
    {
        let style = self.style().apply_parent(parent);
        match self {
            Component::Literal { text, .. } => out.push_str(text),
            Component::Translatable { key, fallback, args, .. } => {
                let rendered: Vec<String> = args.iter().map(|a| a.to_plain_text(translate)).collect();
                match translate(key, &rendered) {
                    Some(s) => out.push_str(&s),
                    None => match fallback {
                        Some(f) => {
                            out.push_str(f);
                            for r in &rendered {
                                out.push_str(r);
                            }
                        }
                        None => {
                            out.push_str(key);
                            for r in &rendered {
                                out.push_str(r);
                            }
                        }
                    },
                }
            }
            Component::Keybind { key, .. } => out.push_str(key),
            Component::Score { name, objective, value, .. } => {
                out.push_str(&format!("{}: {}", name, value.as_deref().unwrap_or(objective)))
            }
            Component::Selector { selector, .. } => out.push_str(selector),
            Component::Nbt { path, .. } => out.push_str(path),
        }
        for e in self.extra() {
            e.render(out, translate, &style);
        }
    }

    /// Legacy `§`-coded string (vanilla `Component.getString` with formatting).
    pub fn to_legacy<F>(&self, translate: &F) -> String
    where
        F: Fn(&str, &[String]) -> Option<String>,
    {
        let mut out = String::new();
        self.render_legacy(&mut out, translate, &Style::empty());
        out
    }

    fn render_legacy<F>(&self, out: &mut String, translate: &F, parent: &Style)
    where
        F: Fn(&str, &[String]) -> Option<String>,
    {
        let style = self.style().apply_parent(parent);
        if let Some(c) = &style.color {
            if let Some(code) = c.legacy_code() {
                out.push('\u{00A7}');
                out.push(code);
            }
        }
        for (flag, code) in [
            (style.bold, 'l'),
            (style.italic, 'o'),
            (style.underlined, 'n'),
            (style.strikethrough, 'm'),
            (style.obfuscated, 'k'),
        ] {
            if flag == Some(true) {
                out.push('\u{00A7}');
                out.push(code);
            }
        }
        let saved = out.len();
        match self {
            Component::Literal { text, .. } => out.push_str(text),
            _ => {
                let plain = self.to_plain_text(translate);
                out.push_str(&plain);
            }
        }
        let _ = saved;
        for e in self.extra() {
            e.render_legacy(out, translate, &style);
        }
    }
}

fn extend(m: &mut Map<String, Value>, style: &Style, extra: &[Component]) {
    for (k, v) in style.to_json() {
        m.insert(k, v);
    }
    if !extra.is_empty() {
        m.insert("extra".into(), Value::Array(extra.iter().map(|e| e.to_json()).collect()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(k: &str, args: &[String]) -> Option<String> {
        if k == "chat.type.text" {
            // vanilla: "%1$s: %2$s" — the translator returns the fully formatted line
            Some(format!("{}: {}", args.first().unwrap_or(&String::new()), args.get(1).unwrap_or(&String::new())))
        } else {
            None
        }
    }

    #[test]
    fn literal_json_roundtrip() {
        let c = Component::literal("hello").with_color(TextColor::Named("red".into())).with_bold(true);
        let j = c.to_json();
        assert_eq!(j["text"], "hello");
        assert_eq!(j["color"], "red");
        assert_eq!(j["bold"], true);
        assert_eq!(Component::from_json(&j).unwrap(), c);
    }

    #[test]
    fn plain_string_is_literal() {
        let c = Component::from_json(&json!("hi")).unwrap();
        assert_eq!(c, Component::literal("hi"));
    }

    #[test]
    fn translatable_with_args() {
        let c = Component::translatable_args(
            "chat.type.text",
            vec![Component::literal("Alice"), Component::literal("hi all")],
        );
        let j = c.to_json();
        assert_eq!(j["translate"], "chat.type.text");
        assert_eq!(j["with"].as_array().unwrap().len(), 2);
        assert_eq!(Component::from_json(&j).unwrap(), c);
        assert_eq!(c.to_plain_text(&identity), "Alice: hi all");
    }

    #[test]
    fn extra_children_and_inheritance() {
        let c = Component::literal("a")
            .with_color(TextColor::Named("gold".into()))
            .append(Component::literal("b"));
        assert_eq!(c.to_plain_text(&identity), "ab");
        let legacy = c.to_legacy(&identity);
        assert!(legacy.contains('\u{00A7}'));
    }

    #[test]
    fn style_apply_parent_prefers_child() {
        let parent = Style::empty().color(TextColor::Named("red".into())).bold(true);
        let child = Style::empty().color(TextColor::Named("blue".into()));
        let merged = child.apply_parent(&parent);
        assert_eq!(merged.color, Some(TextColor::Named("blue".into())));
        assert_eq!(merged.bold, Some(true), "inherits bold from parent");
    }

    #[test]
    fn all_content_types_roundtrip() {
        for c in [
            Component::keybind("key.jump"),
            Component::score("Steve", "kills"),
            Component::selector("@p"),
        ] {
            let j = c.to_json();
            assert_eq!(Component::from_json(&j).unwrap(), c, "json={}", j);
        }
    }

    #[test]
    fn click_and_hover_events() {
        let s = Style::empty()
            .color(TextColor::Rgb(0xFF8800))
            .clone();
        let mut s = s;
        s.click_event = Some(ClickEvent::run_command("/spawn"));
        s.hover_event = Some(HoverEvent::show_text(Component::literal("tip")));
        let c = Component::literal("x").set_style(s);
        let j = c.to_json();
        assert_eq!(j["click_event"]["action"], "run_command");
        assert_eq!(j["hover_event"]["contents"]["text"], "tip");
        assert_eq!(Component::from_json(&j).unwrap(), c);
    }

    #[test]
    fn rgb_color_json_form() {
        let c = Component::literal("x").with_color(TextColor::Rgb(0x123ABC));
        assert_eq!(c.to_json()["color"], "#123ABC");
    }
}
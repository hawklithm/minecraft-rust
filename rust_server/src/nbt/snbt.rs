//! SNBT (stringified NBT) serializer + parser, covering vanilla command-argument
//! syntax: `{k:v,...}`, `[a,b]`, `[I;1,2]`, `[B;1b]`, `[L;1L]`, quoted strings,
//! and the b/s/L/f/d numeric suffixes.

use crate::nbt::{Compound, Tag};

pub fn to_snbt(tag: &Tag) -> String {
    match tag {
        Tag::Byte(v) => format!("{}b", v),
        Tag::Short(v) => format!("{}s", v),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => format!("{}L", v),
        Tag::Float(v) => format!("{}f", v),
        Tag::Double(v) => format!("{}d", v),
        Tag::ByteArray(v) => format!(
            "[B;{}]",
            v.iter().map(|b| format!("{}b", b)).collect::<Vec<_>>().join(",")
        ),
        Tag::String(s) => format!("\"{}\"", escape(s)),
        Tag::String16(units)=>quote_utf16(units),
        Tag::List(items) => format!(
            "[{}]",
            items.iter().map(to_snbt).collect::<Vec<_>>().join(",")
        ),
        // SNBT cannot express the declared element type of an empty list;
        // this is a diagnostic rendering only, not a lossless representation.
        Tag::NativeList(items) => format!(
            "[{}]",
            items.items().iter().map(to_snbt).collect::<Vec<_>>().join(",")
        ),
        Tag::Compound(c) => {
            let body: Vec<String> = c
                .iter_utf16()
                .map(|(k, v)| format!("{}:{}", String::from_utf16(&k).map(|s|quote_key(&s)).unwrap_or_else(|_|quote_utf16(&k)), to_snbt(v)))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        Tag::IntArray(v) => format!(
            "[I;{}]",
            v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")
        ),
        Tag::LongArray(v) => format!(
            "[L;{}]",
            v.iter().map(|x| format!("{}L", x)).collect::<Vec<_>>().join(",")
        ),
    }
}

fn quote_utf16(units:&[u16])->String{
    let mut out=String::from("\"");
    for unit in units{out.push_str(&format!("\\u{unit:04x}"));}out.push('"');out
}
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn quote_key(k: &str) -> String {
    let safe = !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'));
    if safe {
        k.to_string()
    } else {
        format!("\"{}\"", escape(k))
    }
}

pub struct SnbtParser<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> SnbtParser<'a> {
    pub fn new(s: &'a str) -> Self {
        SnbtParser { s: s.as_bytes(), i: 0 }
    }

    fn skip_ws(&mut self) {
        while self.i < self.s.len() && (self.s[self.i] as char).is_whitespace() {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    pub fn parse_tag(&mut self) -> Option<Tag> {
        match self.peek()? {
            b'{' => self.parse_compound().map(Tag::Compound),
            b'[' => self.parse_list(),
            b'"' | b'\'' => self.parse_quoted().map(Tag::String),
            _ => self.parse_scalar(),
        }
    }

    fn parse_quoted(&mut self) -> Option<String> {
        let q = self.peek()?;
        self.i += 1;
        let mut out = String::new();
        let mut buf = Vec::new();
        while self.i < self.s.len() {
            let b = self.s[self.i];
            if b == b'\\' && self.i + 1 < self.s.len() {
                self.i += 1;
                buf.push(self.s[self.i]);
                self.i += 1;
            } else if b == q {
                self.i += 1;
                out.push_str(&String::from_utf8_lossy(&buf));
                return Some(out);
            } else {
                buf.push(b);
                self.i += 1;
            }
        }
        out.push_str(&String::from_utf8_lossy(&buf));
        Some(out)
    }

    fn parse_compound(&mut self) -> Option<Compound> {
        if !self.eat(b'{') {
            return None;
        }
        let mut c = Compound::new();
        loop {
            if self.eat(b'}') {
                return Some(c);
            }
            self.skip_ws();
            let key = if matches!(self.peek(), Some(b'"') | Some(b'\'')) {
                self.parse_quoted()?
            } else {
                let start = self.i;
                while self.i < self.s.len() && self.s[self.i] != b':' {
                    self.i += 1;
                }
                String::from_utf8_lossy(&self.s[start..self.i]).trim().to_string()
            };
            if !self.eat(b':') {
                return Some(c);
            }
            let v = self.parse_tag()?;
            c.put(&key, v);
            self.eat(b',');
        }
    }

    fn parse_list(&mut self) -> Option<Tag> {
        if !self.eat(b'[') {
            return None;
        }
        self.skip_ws();
        // typed-array prefix: B; I; L;
        if self.i + 1 < self.s.len() && self.s[self.i + 1] == b';' {
            let t = self.s[self.i];
            if matches!(t, b'B' | b'I' | b'L') {
                self.i += 2;
                let mut raw: Vec<String> = Vec::new();
                loop {
                    if self.eat(b']') {
                        break;
                    }
                    self.skip_ws();
                    if self.i >= self.s.len() {
                        break;
                    }
                    let start = self.i;
                    while self.i < self.s.len() && self.s[self.i] != b',' && self.s[self.i] != b']' {
                        self.i += 1;
                    }
                    raw.push(String::from_utf8_lossy(&self.s[start..self.i]).trim().to_string());
                    self.eat(b',');
                }
                let strip = |x: &str| -> String {
                    x.trim_end_matches(|c| matches!(c, 'b' | 'B' | 's' | 'S' | 'L' | 'l')).to_string()
                };
                return Some(match t {
                    b'B' => Tag::ByteArray(
                        raw.iter().filter_map(|x| strip(x).parse::<i8>().ok()).collect(),
                    ),
                    b'I' => Tag::IntArray(
                        raw.iter().filter_map(|x| strip(x).parse::<i32>().ok()).collect(),
                    ),
                    _ => Tag::LongArray(
                        raw.iter().filter_map(|x| strip(x).parse::<i64>().ok()).collect(),
                    ),
                });
            }
        }
        let mut items = Vec::new();
        loop {
            if self.eat(b']') {
                break;
            }
            if self.i >= self.s.len() {
                break;
            }
            match self.parse_tag() {
                Some(t) => items.push(t),
                None => break,
            }
            self.eat(b',');
        }
        Some(Tag::List(items))
    }

    fn parse_scalar(&mut self) -> Option<Tag> {
        let start = self.i;
        while self.i < self.s.len()
            && !matches!(self.s[self.i], b',' | b'}' | b']' | b':' | b' ' | b'\n' | b'\t')
        {
            self.i += 1;
        }
        let txt = String::from_utf8_lossy(&self.s[start..self.i]).to_string();
        let t = txt.trim();
        if t.eq_ignore_ascii_case("true") {
            return Some(Tag::Byte(1));
        }
        if t.eq_ignore_ascii_case("false") {
            return Some(Tag::Byte(0));
        }
        if t.is_empty() {
            return None;
        }
        let (num, suffix) = t.split_at(t.len() - 1);
        match suffix {
            "b" | "B" => num.parse().ok().map(Tag::Byte).or(Some(Tag::Byte(0))),
            "s" | "S" => num.parse().ok().map(Tag::Short).or(Some(Tag::Short(0))),
            "L" | "l" => num.parse().ok().map(Tag::Long).or(Some(Tag::Long(0))),
            "f" | "F" => num.parse().ok().map(Tag::Float).or(Some(Tag::Float(0.0))),
            "d" | "D" => num.parse().ok().map(Tag::Double).or(Some(Tag::Double(0.0))),
            _ => {
                if t.contains('.') || t.contains('e') || t.contains('E') {
                    t.parse().ok().map(Tag::Double)
                } else if let Ok(v) = t.parse::<i32>() {
                    Some(Tag::Int(v))
                } else if let Ok(v) = t.parse::<i64>() {
                    Some(Tag::Long(v))
                } else {
                    Some(Tag::String(t.to_string()))
                }
            }
        }
    }
}

pub fn parse_snbt(s: &str) -> Option<Tag> {
    let mut p = SnbtParser::new(s);
    p.parse_tag()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_compound() {
        let mut c = Compound::new();
        c.put_int("a", 1);
        c.put_string("b", "x");
        c.put_list("l", vec![Tag::Byte(1)]);
        let s = to_snbt(&Tag::Compound(c.clone()));
        assert_eq!(parse_snbt(&s), Some(Tag::Compound(c)));
    }

    #[test]
    fn typed_arrays() {
        assert_eq!(parse_snbt("[I;1,2,3]"), Some(Tag::IntArray(vec![1, 2, 3])));
        assert_eq!(parse_snbt("[B;1b,2b]"), Some(Tag::ByteArray(vec![1, 2])));
        assert_eq!(parse_snbt("[L;5L]"), Some(Tag::LongArray(vec![5])));
    }

    #[test]
    fn numeric_suffixes() {
        assert_eq!(parse_snbt("{a:1b}"), Some(Tag::Compound({
            let mut c = Compound::new();
            c.put_byte("a", 1);
            c
        })));
        assert_eq!(parse_snbt("{a:1.5d}"), Some(Tag::Compound({
            let mut c = Compound::new();
            c.put_double("a", 1.5);
            c
        })));
    }

    #[test]
    fn quoted_and_escaped() {
        assert_eq!(parse_snbt(r#"{"a b":"x\"y"}"#), Some(Tag::Compound({
            let mut c = Compound::new();
            c.put_string("a b", "x\"y");
            c
        })));
    }
}

//! A small path language for JSON saves.
//!
//! Accepted forms: `$.party.gold`, `party.gold`, `$.actors[0].hp`,
//! `$["key with.dots"][2]`, and RFC 6901 pointers (`/actors/0/hp`).

use lodestone_core::{Error, Result};
use serde_json::Value as J;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Key(String),
    Index(usize),
}

pub fn parse(path: &str) -> Result<Vec<Seg>> {
    let p = path.trim();
    if p.starts_with('/') {
        return Ok(parse_pointer(p));
    }
    let chars: Vec<char> = p.chars().collect();
    let n = chars.len();
    let bad = |msg: &str, at: usize| Error::Parse(format!("bad path `{path}`: {msg} at position {at}"));

    let mut i = 0usize;
    if i < n && chars[i] == '$' {
        i += 1;
    }
    let mut segs: Vec<Seg> = Vec::new();
    while i < n {
        let c = chars[i];
        if c == '.' {
            i += 1;
            let start = i;
            let key = read_key(&chars, &mut i);
            if key.is_empty() {
                return Err(bad("empty key", start));
            }
            if key.contains(']') {
                return Err(bad("unexpected `]`", start));
            }
            segs.push(Seg::Key(key));
        } else if c == '[' {
            i += 1;
            if i < n && (chars[i] == '"' || chars[i] == '\'') {
                let quote = chars[i];
                i += 1;
                let mut key = String::new();
                loop {
                    if i >= n {
                        return Err(bad("unterminated quoted key", i));
                    }
                    let ch = chars[i];
                    i += 1;
                    if ch == '\\' {
                        if i >= n {
                            return Err(bad("dangling escape", i));
                        }
                        key.push(chars[i]);
                        i += 1;
                    } else if ch == quote {
                        break;
                    } else {
                        key.push(ch);
                    }
                }
                if i >= n || chars[i] != ']' {
                    return Err(bad("expected `]`", i));
                }
                i += 1;
                segs.push(Seg::Key(key));
            } else {
                let start = i;
                while i < n && chars[i] != ']' {
                    i += 1;
                }
                if i >= n {
                    return Err(bad("missing `]`", i));
                }
                let digits: String = chars[start..i].iter().collect();
                let idx = digits
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| bad("array index must be a non-negative integer", start))?;
                i += 1;
                segs.push(Seg::Index(idx));
            }
        } else if segs.is_empty() {
            // Bare leading key: `party.gold`.
            let start = i;
            let key = read_key(&chars, &mut i);
            if key.contains(']') {
                return Err(bad("unexpected `]`", start));
            }
            segs.push(Seg::Key(key));
        } else {
            return Err(bad("unexpected character", i));
        }
    }
    Ok(segs)
}

/// Read a key up to the next `.` or `[`.
fn read_key(chars: &[char], i: &mut usize) -> String {
    let start = *i;
    while *i < chars.len() && chars[*i] != '.' && chars[*i] != '[' {
        *i += 1;
    }
    chars[start..*i].iter().collect()
}

fn parse_pointer(p: &str) -> Vec<Seg> {
    p.split('/')
        .skip(1)
        .map(|raw| Seg::Key(raw.replace("~1", "/").replace("~0", "~")))
        .collect()
}

/// Resolve `segs` under `root`. A `Key` that parses as a number also indexes arrays.
pub fn get<'a>(root: &'a J, segs: &[Seg]) -> Option<&'a J> {
    let mut cur = root;
    for s in segs {
        cur = match (s, cur) {
            (Seg::Key(k), J::Object(m)) => m.get(k)?,
            (Seg::Key(k), J::Array(a)) => a.get(k.parse::<usize>().ok()?)?,
            (Seg::Index(i), J::Array(a)) => a.get(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

pub fn get_mut<'a>(root: &'a mut J, segs: &[Seg]) -> Option<&'a mut J> {
    let mut cur = root;
    for s in segs {
        cur = match (s, cur) {
            (Seg::Key(k), J::Object(m)) => m.get_mut(k)?,
            (Seg::Key(k), J::Array(a)) => a.get_mut(k.parse::<usize>().ok()?)?,
            (Seg::Index(i), J::Array(a)) => a.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Canonical text form, e.g. `$.actors[0].hp`.
pub fn fmt_path(segs: &[Seg]) -> String {
    let mut s = String::from("$");
    for seg in segs {
        match seg {
            Seg::Key(k)
                if !k.is_empty()
                    && k.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') =>
            {
                s.push('.');
                s.push_str(k);
            }
            Seg::Key(k) => {
                s.push_str("[\"");
                s.push_str(&k.replace('\\', "\\\\").replace('"', "\\\""));
                s.push_str("\"]");
            }
            Seg::Index(i) => {
                s.push('[');
                s.push_str(&i.to_string());
                s.push(']');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(s: &str) -> Seg {
        Seg::Key(s.to_string())
    }

    #[test]
    fn parses_common_forms() {
        assert_eq!(parse("$.party.gold").unwrap(), vec![k("party"), k("gold")]);
        assert_eq!(parse("party.gold").unwrap(), vec![k("party"), k("gold")]);
        assert_eq!(
            parse("$.actors[0].hp").unwrap(),
            vec![k("actors"), Seg::Index(0), k("hp")]
        );
        assert_eq!(
            parse("$[\"a.b\"][2]").unwrap(),
            vec![k("a.b"), Seg::Index(2)]
        );
        assert_eq!(parse("/actors/0/hp").unwrap(), vec![k("actors"), k("0"), k("hp")]);
        assert_eq!(parse("$").unwrap(), vec![]);
    }

    #[test]
    fn rejects_malformed_paths() {
        assert!(parse("$.").is_err());
        assert!(parse("$.a[").is_err());
        assert!(parse("$.a[x]").is_err());
        assert!(parse("$.a[\"oops").is_err());
        assert!(parse("$.a]").is_err());
    }

    #[test]
    fn get_and_format_roundtrip() {
        let doc: J = serde_json::from_str(r#"{"actors":[{"hp":64}],"a.b":{"c":1}}"#).unwrap();
        let segs = parse("$.actors[0].hp").unwrap();
        assert_eq!(get(&doc, &segs).unwrap(), &serde_json::json!(64));
        assert_eq!(fmt_path(&segs), "$.actors[0].hp");
        let weird = vec![k("a.b"), k("c")];
        assert_eq!(fmt_path(&weird), "$[\"a.b\"].c");
        assert_eq!(parse(&fmt_path(&weird)).unwrap(), weird);
        assert!(get(&doc, &parse("$.actors[5]").unwrap()).is_none());
        // Pointer-style numeric key indexes arrays.
        assert!(get(&doc, &parse("/actors/0/hp").unwrap()).is_some());
    }

    #[test]
    fn get_mut_allows_in_place_edit() {
        let mut doc: J = serde_json::from_str(r#"{"a":{"b":1}}"#).unwrap();
        *get_mut(&mut doc, &parse("a.b").unwrap()).unwrap() = serde_json::json!(2);
        assert_eq!(doc["a"]["b"], serde_json::json!(2));
    }
}

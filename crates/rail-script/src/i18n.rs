//! Translations: `tr("KEY")` in scripts, and Label/Button texts that are
//! keys shown in the chosen language.
//!
//! Files: every `.csv` in the project's `translations/` folder. The first
//! line names the languages (`key,en,tr,de`); each other line is a key and
//! its texts. Fields may be quoted (`"Hello, world"`, `""` for a quote);
//! `\n` in a text is a new line. Later files add to and replace earlier
//! keys.

use std::collections::HashMap;
use std::path::Path;

/// Folder (in the project) the translation files are read from.
pub const FOLDER: &str = "translations";

#[derive(Clone, Debug, Default)]
pub struct Translations {
    /// Language codes, in column order (`en`, `tr`, ...).
    pub langs: Vec<String>,
    /// Key → its text in each language (empty: not translated).
    rows: HashMap<String, Vec<String>>,
    /// The chosen language (index into `langs`).
    current: usize,
}

/// Split one CSV line into fields (quotes, `""` inside quotes).
fn fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' | ';' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|f| f.trim().replace("\\n", "\n")).collect()
}

impl Translations {
    /// Add one file's lines. Errors say the line.
    pub fn add_csv(&mut self, src: &str) -> Result<(), String> {
        let mut lines = src.lines().enumerate().filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
        let Some((_, head)) = lines.next() else { return Ok(()) };
        let head = fields(head.trim_start_matches('\u{feff}'));
        if head.len() < 2 {
            return Err("first line must be: key,en,tr,... (the languages)".into());
        }
        // Columns of this file → our language indices.
        let cols: Vec<usize> = head[1..]
            .iter()
            .map(|l| {
                let l = l.to_ascii_lowercase();
                match self.langs.iter().position(|x| *x == l) {
                    Some(i) => i,
                    None => {
                        self.langs.push(l);
                        for r in self.rows.values_mut() {
                            r.push(String::new());
                        }
                        self.langs.len() - 1
                    }
                }
            })
            .collect();
        for (n, line) in lines {
            let f = fields(line);
            let key = f[0].clone();
            if key.is_empty() {
                return Err(format!("line {}: no key", n + 1));
            }
            let langs = self.langs.len();
            let row = self.rows.entry(key).or_insert_with(|| vec![String::new(); langs]);
            for (c, text) in cols.iter().zip(f.iter().skip(1)) {
                if !text.is_empty() {
                    row[*c] = text.clone();
                }
            }
        }
        Ok(())
    }

    /// Every `.csv` in `dir/translations` (sorted by name). Errors are
    /// returned with the file name; good files are still read.
    pub fn load(dir: &Path) -> (Translations, Vec<String>) {
        let mut t = Translations::default();
        let mut errors = Vec::new();
        let mut files: Vec<_> = std::fs::read_dir(dir.join(FOLDER)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("csv"))).collect();
        files.sort();
        for f in files {
            match std::fs::read_to_string(&f) {
                Ok(src) => {
                    if let Err(e) = t.add_csv(&src) {
                        errors.push(format!("{}: {e}", f.display()));
                    }
                }
                Err(e) => errors.push(format!("{}: {e}", f.display())),
            }
        }
        (t, errors)
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn has_key(&self, key: &str) -> bool {
        self.rows.contains_key(key)
    }

    /// The chosen language's code ("" without translations).
    pub fn locale(&self) -> &str {
        self.langs.get(self.current).map_or("", String::as_str)
    }

    /// Choose a language by code (`tr`, or `tr_TR` falls back to `tr`).
    /// False when there is no such column.
    pub fn set_locale(&mut self, code: &str) -> bool {
        let code = code.trim().to_ascii_lowercase().replace('-', "_");
        let short = code.split('_').next().unwrap_or("").to_string();
        match self.langs.iter().position(|l| *l == code).or_else(|| self.langs.iter().position(|l| *l == short)) {
            Some(i) => {
                self.current = i;
                true
            }
            None => false,
        }
    }

    /// The text of `key` in the chosen language; the first language that
    /// has one when it is missing; the key itself when it is not known.
    pub fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        let Some(row) = self.rows.get(key) else { return key };
        if let Some(t) = row.get(self.current).filter(|t| !t.is_empty()) {
            return t;
        }
        row.iter().find(|t| !t.is_empty()).map_or(key, String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_files_pick_texts_by_language() {
        let mut t = Translations::default();
        t.add_csv("key,en,tr\nPLAY,Play,Oyna\nHELLO,\"Hello, you\",\"Merhaba \"\"sen\"\"\"\nTWO,Line 1\\nLine 2,\n# comment\n").unwrap();
        assert_eq!(t.locale(), "en");
        assert_eq!((t.tr("PLAY"), t.tr("HELLO"), t.tr("NOPE")), ("Play", "Hello, you", "NOPE"));
        assert!(t.set_locale("tr-TR"));
        assert_eq!((t.tr("PLAY"), t.tr("HELLO")), ("Oyna", "Merhaba \"sen\""));
        assert_eq!(t.tr("TWO"), "Line 1\nLine 2", "missing in tr: the first language that has it");
        assert!(!t.set_locale("de"));
        // A second file adds a language and replaces a key.
        t.add_csv("key;de;tr\nPLAY;Spielen;Başla\n").unwrap();
        assert_eq!(t.langs, vec!["en", "tr", "de"]);
        assert_eq!(t.tr("PLAY"), "Başla");
        assert!(t.set_locale("de"));
        assert_eq!((t.tr("PLAY"), t.tr("HELLO")), ("Spielen", "Hello, you"));
        assert!(t.add_csv("key\n").is_err());
    }
}

//! Translations. Only the selected language and the English fallback are ever loaded; the
//! language list reads just the first line of each file.
//!
//! File format (`lang/<code>.lang` in any mod or pack): `key = value` per line, `#` comments, the
//! first entry should be `language.name`. An indented line continues the previous value on a new
//! line. Values are templates, see `text.rs`.

use std::cell::RefCell;
use std::path::Path;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::assets::Assets;

pub const FALLBACK: &str = "en_us";

#[derive(Clone)]
pub struct Lang {
    pub code: String,
    entries: FxHashMap<String, String>,
    fallback: FxHashMap<String, String>,
    pub dev: bool,
    reported: RefCell<FxHashSet<String>>,
}

fn parse(src: &str, into: &mut FxHashMap<String, String>) {
    for (_, k, v) in crate::kv::long_pairs(src) {
        into.insert(k.to_string(), v.replace("\\n", "\n"));
    }
}

fn parse_prefixed(src: &str, prefix: &str, into: &mut FxHashMap<String, String>) {
    for (_, k, v) in crate::kv::long_pairs(src) {
        if k.starts_with(prefix) {
            into.insert(k.to_string(), v.replace("\\n", "\n"));
        }
    }
}

/// Every mod's file for `code`, then the packs' on top: a pack's file changes only the keys it has.
/// Turned-off mods contribute only their own `mod.<id>.*` metadata keys so the mods screen can
/// display their translated name, description, author, and URL without letting disabled mods alter
/// running game translations or colors.
fn load_code(assets: &Assets, disabled: &[(&str, &Path)], code: &str) -> FxHashMap<String, String> {
    let mut map = FxHashMap::default();
    let file = format!("{code}.lang");
    for &(id, root) in disabled {
        if let Ok(src) = std::fs::read_to_string(root.join("lang").join(&file)) {
            parse_prefixed(&src, &format!("mod.{id}."), &mut map);
        }
    }
    for (name, path) in assets.layers("lang", "lang") {
        if name.ends_with(&format!(":{code}")) {
            if let Ok(src) = std::fs::read_to_string(&path) {
                parse(&src, &mut map);
            }
        }
    }
    for pack in assets.packs().iter().rev() {
        for &(id, _) in disabled {
            if let Ok(src) = std::fs::read_to_string(pack.join(id).join("lang").join(&file)) {
                parse_prefixed(&src, &format!("mod.{id}."), &mut map);
            }
        }
    }
    map
}

impl Lang {
    pub fn load(assets: &Assets, code: &str, dev: bool) -> Lang {
        let disabled: Vec<(&str, &Path)> = crate::modloader::turned_off()
            .iter()
            .map(|m| (m.id.as_str(), m.assets.as_path()))
            .collect();
        Self::load_with_disabled(assets, &disabled, code, dev)
    }

    pub(crate) fn load_with_disabled(assets: &Assets, disabled: &[(&str, &Path)], code: &str, dev: bool) -> Lang {
        let fallback = load_code(assets, disabled, FALLBACK);
        let entries = if code == FALLBACK { FxHashMap::default() } else { load_code(assets, disabled, code) };
        Lang { code: code.to_string(), entries, fallback, dev, reported: RefCell::new(FxHashSet::default()) }
    }

    /// Template for a key. A missing key falls back to English; if that is missing too, the key
    /// itself shows (and is logged once).
    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        if let Some(v) = self.entries.get(key).or_else(|| self.fallback.get(key)) {
            return v;
        }
        if self.reported.borrow_mut().insert(key.to_string()) {
            log::warn!("missing translation: {key}");
        }
        key
    }

    /// A color a key holds (`color.button = {#d8dceb}`; `#d8dceb` or eight digits with alpha
    /// too): the engine's and mods' named colors, which packs change like any translation.
    /// `0xRRGGBBAA`, `None` when missing or not a color.
    pub fn color(&self, key: &str) -> Option<u32> {
        let v = self.entries.get(key).or_else(|| self.fallback.get(key))?;
        let h = v
            .trim()
            .trim_start_matches('{')
            .trim_end_matches('}')
            .strip_prefix('#')?;
        let c = u32::from_str_radix(h, 16).ok()?;
        match h.len() {
            6 => Some(c << 8 | 0xFF),
            8 => Some(c),
            _ => None,
        }
    }

    /// Every `color.<name>` key: (name, color) and the names set to `none`.
    pub fn colors(&self) -> (FxHashMap<String, u32>, FxHashSet<String>) {
        let (mut colors, mut nones) = (FxHashMap::default(), FxHashSet::default());
        for k in self.fallback.keys().chain(self.entries.keys()) {
            let Some(name) = k.strip_prefix("color.") else { continue };
            match self.color(k) {
                Some(c) => {
                    colors.insert(name.to_string(), c);
                }
                None if self.get(k).trim() == "none" => {
                    nones.insert(name.to_string());
                }
                None => {}
            }
        }
        (colors, nones)
    }

    pub fn has(&self, key: &str) -> bool {
        self.entries.contains_key(key) || self.fallback.contains_key(key)
    }

    /// (code, display name) for every language any mod ships, reading only the first line.
    pub fn available(assets: &Assets) -> Vec<(String, String)> {
        let mut out: FxHashMap<String, String> = FxHashMap::default();
        for (name, path) in assets.list("lang", "lang") {
            let code = name.rsplit(':').next().unwrap_or("").to_string();
            if out.get(&code).is_some_and(|n| n != &code) {
                continue;
            }
            let first = std::fs::read_to_string(&path).ok().and_then(|s| {
                s.lines()
                    .find(|l| l.trim_start().starts_with("language.name"))
                    .and_then(|l| l.split_once('='))
                    .map(|(_, v)| v.trim().to_string())
            });
            out.insert(code.clone(), first.unwrap_or(code));
        }
        let mut v: Vec<_> = out.into_iter().collect();
        v.sort();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indented_lines_continue_the_value() {
        let mut m = FxHashMap::default();
        parse("# c\na = one\n    two\n\n\tthree\nb = x\\ny\n", &mut m);
        assert_eq!(m["a"], "one\ntwo\nthree");
        assert_eq!(m["b"], "x\ny");
    }

    #[test]
    fn disabled_mods_contribute_only_their_own_metadata() {
        let root = std::env::temp_dir().join(format!("weft-lang-disabled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let active_lang = root.join("active/lang");
        let disabled_lang = root.join("disabled/lang");
        let pack_disabled_lang = root.join("pack/offmod/lang");
        std::fs::create_dir_all(&active_lang).unwrap();
        std::fs::create_dir_all(&disabled_lang).unwrap();
        std::fs::create_dir_all(&pack_disabled_lang).unwrap();

        std::fs::write(active_lang.join("en_us.lang"), "block.base.dirt = Dirt\nmod.active.name = Active Mod\n").unwrap();
        std::fs::write(
            disabled_lang.join("en_us.lang"),
            "mod.offmod.name = Off Mod\nmod.offmod.description = Disabled desc\nmod.offmod.authors = Author A\nmod.offmod.url = https://example.com\nblock.base.dirt = Hijacked\ncolor.default = {#ff0000}\nmod.active.name = Hijacked Active\n",
        )
        .unwrap();
        std::fs::write(disabled_lang.join("fr_fr.lang"), "mod.offmod.name = Mod Desactive\n").unwrap();
        std::fs::write(pack_disabled_lang.join("fr_fr.lang"), "mod.offmod.description = Description Pack\nblock.base.dirt = Pack Hijack\n")
            .unwrap();

        let assets = Assets::new([("active".to_string(), root.join("active"))], vec![root.join("pack")]);
        let disabled = [("offmod", root.join("disabled"))];
        let refs: Vec<(&str, &Path)> = disabled.iter().map(|(id, p)| (*id, p.as_path())).collect();
        let lang = Lang::load_with_disabled(&assets, &refs, "fr_fr", false);

        assert_eq!(lang.get("mod.offmod.name"), "Mod Desactive");
        assert_eq!(lang.get("mod.offmod.description"), "Description Pack");
        assert_eq!(lang.get("mod.offmod.authors"), "Author A");
        assert_eq!(lang.get("mod.offmod.url"), "https://example.com");
        assert_eq!(lang.get("block.base.dirt"), "Dirt");
        assert_eq!(lang.get("mod.active.name"), "Active Mod");
        assert!(!lang.has("color.default"));

        let _ = std::fs::remove_dir_all(&root);
    }
}

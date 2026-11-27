use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

static LOCALES: OnceLock<BTreeMap<String, Value>> = OnceLock::new();
static CURRENT_LANG: OnceLock<RwLock<String>> = OnceLock::new();

fn embedded_locales() -> BTreeMap<String, Value> {
    let raw: [(&str, &str); 10] = [
        ("de_DE", include_str!("../resources/locales/de_DE.json")),
        ("en_NEKO", include_str!("../resources/locales/en_NEKO.json")),
        ("en_US", include_str!("../resources/locales/en_US.json")),
        ("es_ES", include_str!("../resources/locales/es_ES.json")),
        ("pl_PL", include_str!("../resources/locales/pl_PL.json")),
        ("ru_RU", include_str!("../resources/locales/ru_RU.json")),
        ("uk_UA", include_str!("../resources/locales/uk_UA.json")),
        ("zh_Hans_CN", include_str!("../resources/locales/zh_Hans_CN.json")),
        ("zh_Hant_HK", include_str!("../resources/locales/zh_Hant_HK.json")),
        ("zh_Hant_TW", include_str!("../resources/locales/zh_Hant_TW.json")),
    ];
    let mut map = BTreeMap::new();
    for (code, json_str) in raw {
        if let Ok(val) = serde_json::from_str::<Value>(json_str) {
            map.insert(code.to_string(), val);
        }
    }
    map
}

fn locales_map() -> &'static BTreeMap<String, Value> {
    LOCALES.get_or_init(embedded_locales)
}

fn current_lang_lock() -> &'static RwLock<String> {
    CURRENT_LANG.get_or_init(|| RwLock::new("en_US".to_string()))
}

pub fn set_language(code: &str) {
    let map = locales_map();
    let target = if map.contains_key(code) {
        code.to_string()
    } else {
        "en_US".to_string()
    };
    if let Ok(mut guard) = current_lang_lock().write() {
        *guard = target;
    }
}

pub fn current_language() -> String {
    current_lang_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| "en_US".to_string())
}

pub fn available_locales() -> Vec<(String, String)> {
    locales_map()
        .iter()
        .map(|(code, val)| {
            let label = val
                .get("metadata")
                .and_then(|m| m.get("display_name"))
                .and_then(|d| d.as_str())
                .unwrap_or(code)
                .to_string();
            (code.clone(), label)
        })
        .collect()
}

fn lookup_nested<'a>(obj: &'a Value, key: &str) -> Option<&'a str> {
    if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
        return Some(s);
    }
    let mut cur = obj;
    let mut rem = key;
    loop {
        if let Some(s) = cur.get(rem).and_then(|v| v.as_str()) {
            return Some(s);
        }
        let dot = rem.find('.')?;
        let head = &rem[..dot];
        let tail = &rem[dot + 1..];
        cur = cur.get(head)?;
        if let Some(s) = cur.get(tail).and_then(|v| v.as_str()) {
            return Some(s);
        }
        rem = tail;
    }
}

pub fn tr(key: &str) -> String {
    let map = locales_map();
    let lang = current_language();
    if let Some(lang_val) = map.get(&lang) {
        if let Some(s) = lookup_nested(lang_val, key) {
            return s.to_string();
        }
    }
    if let Some(fb_val) = map.get("en_US") {
        if let Some(s) = lookup_nested(fb_val, key) {
            return s.to_string();
        }
    }
    key.to_string()
}

pub fn tr_vars(key: &str, vars: &[(&str, &str)]) -> String {
    let mut text = tr(key);
    for (k, v) in vars {
        let placeholder = format!("{{{k}}}");
        text = text.replace(&placeholder, v);
    }
    text
}

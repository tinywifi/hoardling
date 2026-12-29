//! Reads a file in `lang`. For `build.rs`, which makes the tables of the program from them, and for the
//! check of the files.

use std::collections::BTreeMap;
use toml_edit::{DocumentMut, TableLike, TomlError};

pub type Texts = BTreeMap<String, String>;

/// The texts of a file, and the keys whose value is not text.
pub fn parse(file: &str) -> Result<(Texts, Vec<String>), TomlError> {
    let (mut texts, mut not_text) = (Texts::new(), Vec::new());
    let document = file.parse::<DocumentMut>()?;
    flatten("", document.as_table(), &mut texts, &mut not_text);
    Ok((texts, not_text))
}

/// Turns `[help.paste] text = "..."` into the key `help.paste.text`.
fn flatten(prefix: &str, from: &dyn TableLike, into: &mut Texts, not_text: &mut Vec<String>) {
    for (name, item) in from.iter() {
        let key = format!("{prefix}{name}");
        if let Some(table) = item.as_table_like() {
            flatten(&format!("{key}."), table, into, not_text);
        } else if let Some(text) = item.as_str() {
            into.insert(key, text.to_string());
        } else {
            not_text.push(key);
        }
    }
}

/// All keys and texts in one string, and for each key in their order where it starts and where its text
/// starts and ends.
pub fn packed(texts: &Texts) -> (String, Vec<(u32, u32, u32)>) {
    let mut words = String::new();
    let mut add = |part: &str| {
        words.push_str(part);
        words.len() as u32
    };
    let mut start = 0;
    let places = texts.iter().map(|(key, text)| {
        let place = (start, add(key), add(text));
        start = place.2;
        place
    });
    let places = places.collect();
    (words, places)
}

use std::path::{Path, PathBuf};
use std::{env, error::Error, fs, process};

/// Where the translations are, one file for each language, as for the rest of the program.
const LANGUAGES: &str = "../app/lang";

fn main() {
    if let Err(error) = build() {
        eprintln!("{error}");
        process::exit(1);
    }
}

fn build() -> Result<(), Box<dyn Error>> {
    // The tests find elements through Slint's debug info, which a release build has no use for.
    let debug = env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    let words = PathBuf::from(env::var("OUT_DIR")?).join("words");
    write_catalogues(&words)?;
    let config = slint_build::CompilerConfiguration::new()
        .with_debug_info(debug)
        .with_bundled_translations(&words)
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("slint-project.json", config)?;
    Ok(())
}

/// Slint takes the words of `@tr` from gettext catalogues. They are the `[english]` table of each
/// language file.
fn write_catalogues(folder: &Path) -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={LANGUAGES}");
    for file in fs::read_dir(LANGUAGES)? {
        let path = file?.path();
        let code = path.file_stem().and_then(|name| name.to_str());
        let Some(code) = code.filter(|code| *code != "en") else {
            continue;
        };
        let text = fs::read_to_string(&path)?;
        let document = text.parse::<toml_edit::DocumentMut>()?;
        let Some(words) = document
            .get("english")
            .and_then(|item| item.as_table_like())
        else {
            continue;
        };
        let mut catalogue =
            String::from("msgid \"\"\nmsgstr \"Content-Type: text/plain; charset=UTF-8\\n\"\n\n");
        for (english, item) in words.iter() {
            let said = item.as_str().unwrap_or_default();
            catalogue += &format!("msgid {}\nmsgstr {}\n\n", quoted(english), quoted(said));
        }
        let into = folder.join(code).join("LC_MESSAGES");
        fs::create_dir_all(&into)?;
        fs::write(into.join("hoardling-ui.po"), catalogue)?;
    }
    Ok(())
}

fn quoted(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('\n', "\\n"))
}

use std::{env, fs, io, path::Path};

#[path = "src/lang_file.rs"]
mod lang_file;

fn main() {
    // The tests that draw their own window find elements through Slint's debug info.
    if env::var("PROFILE").is_ok_and(|profile| profile == "debug") {
        println!("cargo:rustc-env=SLINT_EMIT_DEBUG_INFO=1");
    }
    write_update_key();
    write_languages();
}

// Puts packaging/update.pub, the public key for updates, into the program. A
// build made while the owner has not added that file has no update check.
fn write_update_key() {
    // The folder, so that adding or removing the file is noticed.
    println!("cargo:rerun-if-changed=../../packaging");
    let file = match fs::read_to_string("../../packaging/update.pub") {
        Ok(text) => Some(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => panic!("cannot read packaging/update.pub: {e}"),
    };
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    fs::write(Path::new(&out).join("update_key.rs"), format!("{file:?}"))
        .expect("cannot write to OUT_DIR");
}

/// The texts of each language as a `Table` of `lang.rs`.
fn write_languages() {
    println!("cargo:rerun-if-changed=lang");
    println!("cargo:rerun-if-changed=src/lang_file.rs");
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    for file in fs::read_dir("lang").expect("cannot read the folder lang") {
        let path = file.expect("cannot read the folder lang").path();
        // An editor can leave a copy beside it.
        if path.extension().is_none_or(|end| end != "toml") {
            continue;
        }
        let text = fs::read_to_string(&path).expect("a language file is not UTF-8");
        let texts = lang_file::parse(&text)
            .unwrap_or_else(|e| panic!("{} is not valid TOML: {e}", path.display()))
            .0;
        let (words, places) = lang_file::packed(&texts);
        let table = format!("Table {{ words: {words:?}, places: &{places:?} }}");
        let name = path.with_extension("rs");
        let name = name.file_name().expect("a file has a name");
        fs::write(Path::new(&out).join(name), table).expect("cannot write to OUT_DIR");
    }
}

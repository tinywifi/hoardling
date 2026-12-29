use std::path::{Path, PathBuf};
use std::{env, error::Error, fs};

/// What each folder of the payload has to hold.
const FILES: [&str; 4] = [
    "hoardling.exe",
    "LICENSE.txt",
    "THIRD-PARTY-NOTICES.txt",
    "uninstall.exe",
];

fn main() -> Result<(), Box<dyn Error>> {
    slint_build::compile("slint-project.json")?;
    build_in_payload(Path::new(&env::var("OUT_DIR")?))
}

/// Writes the lists `X64` and `ARM64` for `src/payload.rs`. A list is empty if its variable is not
/// set, and with neither of them the program can only uninstall.
fn build_in_payload(out: &Path) -> Result<(), Box<dyn Error>> {
    let mut code = String::new();
    // Both folders have the same licences and the same uninstaller, which are built in once.
    let mut contents: Vec<Vec<u8>> = Vec::new();
    for list in ["X64", "ARM64"] {
        let variable = format!("HOARDLING_SETUP_PAYLOAD_{list}");
        println!("cargo::rerun-if-env-changed={variable}");
        let mut entries = String::new();
        if let Some(folder) = env::var_os(variable) {
            for name in FILES {
                let path = PathBuf::from(&folder).join(name);
                println!("cargo::rerun-if-changed={}", path.display());
                let bytes =
                    fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                let known = contents.iter().position(|content| *content == bytes);
                let at = known.unwrap_or(contents.len());
                if known.is_none() {
                    contents.push(bytes);
                }
                entries += &format!("({name:?}, CONTENT_{at}), ");
            }
        }
        code += &format!("static {list}: &[(&str, &[u8])] = &[{entries}];\n");
    }
    for (at, content) in contents.into_iter().enumerate() {
        #[cfg(feature = "packed")]
        let content = miniz_oxide::deflate::compress_to_vec_zlib(&content, 9);
        let file = out.join(format!("content-{at}"));
        fs::write(&file, content)?;
        code += &format!("const CONTENT_{at}: &[u8] = include_bytes!({file:?});\n");
    }
    Ok(fs::write(out.join("payload.rs"), code)?)
}

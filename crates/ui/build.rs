use std::{env, process};

fn main() {
    // The tests find elements through Slint's debug info, which a release build has no use for.
    let debug = env::var("PROFILE").is_ok_and(|profile| profile == "debug");
    let config = slint_build::CompilerConfiguration::new().with_debug_info(debug);
    if let Err(error) = slint_build::compile_with_config("slint-project.json", config) {
        eprintln!("{error}");
        process::exit(1);
    }
}

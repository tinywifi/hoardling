fn main() {
    // TODO(lead): build in the payload from HOARDLING_SETUP_PAYLOAD_X64 and _ARM64, and on
    // Windows the icon, the version information and the manifest.
    println!("cargo:rerun-if-env-changed=HOARDLING_SETUP_PAYLOAD_X64");
    println!("cargo:rerun-if-env-changed=HOARDLING_SETUP_PAYLOAD_ARM64");
    slint_build::compile("ui/setup.slint").expect("the pages compile");
}

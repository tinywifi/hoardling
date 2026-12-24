/// Without the sentence macOS 15 gives no reason when it asks, or refuses.
#[test]
fn the_app_says_why_it_uses_the_local_network() {
    let plist = include_str!("../../../packaging/macos/Info.plist");
    let after = plist
        .split_once("<key>NSLocalNetworkUsageDescription</key>")
        .map(|(_, rest)| rest.trim_start());
    assert!(after.is_some_and(|rest| rest.starts_with("<string>Hoardling ")));
}

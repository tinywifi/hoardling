// The systems' own modules are the only callers, and neither exists elsewhere.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

pub(crate) const MAX_TITLE: usize = 500;
const MAX_ADDRESS: usize = 2_000;

/// Where a copy came from. It can hold private text, so never log it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    /// The program that owns the clipboard: its file name on Windows, the
    /// app's name on macOS.
    pub program: Option<String>,
    /// Full path of the program on Windows, bundle identifier on macOS.
    pub path: Option<String>,
    pub window_title: Option<String>,
    /// Only `http` and `https` addresses, without user name and password.
    pub page_address: Option<String>,
    /// The owner is unknown or has no titled window, and what it could not tell
    /// was taken from the window in front: the title alone when the owner is
    /// known, `program` and `path` too when it is not.
    pub guessed: bool,
}

impl Origin {
    pub(crate) fn settle(owner: Option<Origin>, front: Option<Origin>) -> Origin {
        let Some(owner) = owner else {
            return front.map_or_else(Origin::default, |front| Origin {
                guessed: true,
                ..front
            });
        };
        if owner.window_title.is_some() {
            return owner;
        }
        let window_title = front.and_then(|front| front.window_title);
        Origin {
            guessed: window_title.is_some(),
            window_title,
            ..owner
        }
    }
}

pub(crate) fn clean_title(title: &str) -> Option<String> {
    let title: String = title.trim().chars().take(MAX_TITLE).collect();
    (!title.is_empty()).then_some(title)
}

pub(crate) fn clean_address(address: &str) -> Option<String> {
    // Browsers skip control characters and take any number of slashes, either
    // way round, so a password must be found behind those too.
    let address: String = address.chars().filter(|c| !c.is_control()).collect();
    let (scheme, rest) = address.trim().split_once(':')?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let rest = rest.trim_start_matches(['/', '\\']);
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let (host, page) = rest.split_at(end);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    if host.is_empty() {
        return None;
    }
    let clean = format!("{scheme}://{host}{page}");
    Some(clean.chars().take(MAX_ADDRESS).collect())
}

/// The address in the header of the Windows `HTML Format`.
#[cfg(any(windows, test))]
pub(crate) fn address_in_html(data: &[u8]) -> Option<String> {
    data.split(|b| matches!(b, b'\r' | b'\n'))
        .filter(|line| !line.is_empty())
        .map_while(|line| {
            // The page itself begins at the first line that is not `Name:value`.
            let colon = line.iter().position(|b| *b == b':')?;
            let (name, value) = (&line[..colon], &line[colon + 1..]);
            name.iter()
                .all(u8::is_ascii_alphabetic)
                .then_some((name, value))
        })
        .find(|(name, _)| name.eq_ignore_ascii_case(b"SourceURL"))
        .and_then(|(_, value)| clean_address(&String::from_utf8_lossy(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(name: &str, title: Option<&str>) -> Origin {
        Origin {
            program: Some(name.to_string()),
            path: Some(format!("C:\\Apps\\{name}")),
            window_title: title.map(str::to_string),
            ..Origin::default()
        }
    }

    #[test]
    fn an_owner_with_a_window_is_not_mixed_with_the_window_in_front() {
        let remote = program("mstsc.exe", Some("office - Remote Desktop"));
        let front = program("notepad.exe", Some("notes.txt"));
        assert_eq!(Origin::settle(Some(remote.clone()), Some(front)), remote);
    }

    #[test]
    fn a_helper_without_a_window_keeps_its_name_and_guesses_the_title() {
        let helper = program("dictation.exe", None);
        let front = program("winword.exe", Some("Letter"));
        let origin = Origin::settle(Some(helper), Some(front));
        assert_eq!(origin.program.as_deref(), Some("dictation.exe"));
        assert_eq!(origin.path.as_deref(), Some("C:\\Apps\\dictation.exe"));
        assert_eq!(origin.window_title.as_deref(), Some("Letter"));
        assert!(origin.guessed);
    }

    #[test]
    fn an_unknown_owner_is_guessed_from_the_window_in_front() {
        let front = program("winword.exe", Some("Letter"));
        let origin = Origin::settle(None, Some(front.clone()));
        assert_eq!(
            origin,
            Origin {
                guessed: true,
                ..front
            }
        );
    }

    #[test]
    fn with_nothing_in_front_nothing_is_guessed() {
        assert_eq!(Origin::settle(None, None), Origin::default());
        let helper = program("dictation.exe", None);
        assert_eq!(Origin::settle(Some(helper.clone()), None), helper);
    }

    #[test]
    fn titles_are_trimmed_and_cut_between_characters() {
        assert_eq!(clean_title("  Inbox \n").as_deref(), Some("Inbox"));
        assert_eq!(clean_title(" \t"), None);
        let long = "\u{1F600}".repeat(MAX_TITLE + 1);
        assert_eq!(clean_title(&long), Some("\u{1F600}".repeat(500)));
    }

    #[test]
    fn user_name_and_password_are_removed() {
        for (address, clean) in [
            ("https://ann:secret@example.com/a", "https://example.com/a"),
            ("https://ann@example.com:8080", "https://example.com:8080"),
            (
                "https://ann:p@ss@example.com?q=1",
                "https://example.com?q=1",
            ),
            ("HTTP://ann:secret@example.com#x", "http://example.com#x"),
            // Browsers accept all of these as the same kind of address.
            ("https:ann:secret@example.com/", "https://example.com/"),
            ("https:///ann:secret@example.com/", "https://example.com/"),
            (
                "https:\\\\ann:secret@example.com\\a",
                "https://example.com\\a",
            ),
            (
                "https:/\t/ann:sec\nret@example.com/",
                "https://example.com/",
            ),
        ] {
            assert_eq!(clean_address(address).as_deref(), Some(clean), "{address}");
        }
    }

    #[test]
    fn an_at_sign_after_the_host_stays() {
        for address in [
            "https://example.com/@ann",
            "https://example.com?to=ann@example.com",
            "https://example.com#a@b",
        ] {
            assert_eq!(clean_address(address).as_deref(), Some(address));
        }
    }

    #[test]
    fn only_web_pages_have_an_address() {
        for address in [
            "",
            "about:blank",
            "file:///C:/Users/ann/letter.html",
            "blob:https://ann:secret@example.com/1",
            "example.com",
            "https://",
            "https://ann:secret@/a",
        ] {
            assert_eq!(clean_address(address), None, "{address}");
        }
    }

    #[test]
    fn long_addresses_are_cut_after_the_password_is_gone() {
        let address = format!(
            "https://ann:{}@example.com/{}",
            "s".repeat(MAX_ADDRESS),
            "\u{e9}".repeat(MAX_ADDRESS)
        );
        let clean = clean_address(&address).unwrap();
        assert!(clean.starts_with("https://example.com/\u{e9}"));
        assert_eq!(clean.chars().count(), 2_000);
    }

    #[test]
    fn the_address_is_read_from_the_html_header() {
        let html = b"Version:0.9\r\nStartHTML:0000000105\r\nEndHTML:0000000200\r\n\
            SourceURL:https://ann:secret@example.com/page\r\n<html><body>hi</body></html>\0";
        let page = Some("https://example.com/page".to_string());
        assert_eq!(address_in_html(html), page);
        let html = b"Version:1.0\nStartHTML:-1\nSourceURL:https://example.com/page\0";
        assert_eq!(address_in_html(html), page);
    }

    #[test]
    fn page_content_is_not_mistaken_for_the_header() {
        let html = b"Version:0.9\r\nStartHTML:0000000105\r\n<html><body>\r\n\
            SourceURL:https://example.com/\r\n</body></html>";
        assert_eq!(address_in_html(html), None);
        assert_eq!(address_in_html(b""), None);
        assert_eq!(address_in_html(b"\xff\xfe\0\0"), None);
        assert_eq!(address_in_html(b"SourceURL:\xff\xfe\r\n"), None);
    }
}

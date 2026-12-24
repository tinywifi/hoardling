use super::TransformError;
use super::encode::url_decode;
use super::lines::split_break;

const FILE_URL: &str = "file://";

/// Converts one path per line. Spaces, quotes and line breaks around a path stay.
pub(super) fn convert_paths(
    input: &str,
    convert: fn(&str) -> String,
) -> Result<String, TransformError> {
    let mut out = String::with_capacity(input.len());
    for (index, (line, ending)) in input.split_inclusive('\n').map(split_break).enumerate() {
        let indent = line.len() - line.trim_start().len();
        let quoted = line.trim();
        let path = unquote(quoted);
        let start = indent + (quoted.len() - path.len()) / 2;
        out.push_str(&line[..start]);
        match path.get(..FILE_URL.len()) {
            Some(scheme) if scheme.eq_ignore_ascii_case(FILE_URL) => {
                let url = start + FILE_URL.len();
                let local = file_url_path(&path[FILE_URL.len()..]).map_err(|e| match e {
                    TransformError::InvalidPercent { column, .. } => {
                        TransformError::InvalidPercent {
                            line: index + 1,
                            column: line[..url].chars().count() + column,
                        }
                    }
                    other => other,
                })?;
                out.push_str(&convert(&local));
            }
            _ => out.push_str(&convert(path)),
        }
        out.push_str(&line[start + path.len()..]);
        out.push_str(ending);
    }
    Ok(out)
}

fn unquote(text: &str) -> &str {
    ['"', '\'']
        .into_iter()
        .find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(text)
}

// Takes what follows `file://`: an optional server name, then the encoded path.
fn file_url_path(url: &str) -> Result<String, TransformError> {
    let path = url_decode(url.split(['?', '#']).next().unwrap_or(url))?;
    let path = match path.strip_prefix("localhost") {
        Some(rest) if rest.starts_with('/') => rest,
        _ => &path,
    };
    let bare = path.strip_prefix('/').unwrap_or(path);
    Ok(if drive(bare).is_some() {
        bare.to_string()
    } else if path.starts_with('/') {
        path.to_string()
    } else {
        format!("//{path}")
    })
}

fn drive(path: &str) -> Option<(char, &str)> {
    let mut chars = path.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    let rest = chars.as_str().strip_prefix(':')?;
    Some((letter, rest))
}

/// `C:\work` becomes `/mnt/c/work`, the form that Linux on Windows uses, and
/// `\\server\share` becomes `//server/share`. Any other path only has its slashes turned.
pub(super) fn to_posix(path: &str) -> String {
    if path.starts_with('/') || path.starts_with("~/") {
        return path.to_string();
    }
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", share.replace('\\', "/"));
    }
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    match drive(path) {
        Some((letter, rest)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let letter = letter.to_ascii_lowercase();
            format!("/mnt/{letter}{}", rest.replace('\\', "/"))
        }
        Some(_) => path.to_string(),
        None => path.replace('\\', "/"),
    }
}

/// `/mnt/c/work`, `/cygdrive/c/work` and `/c/work` become `C:\work`, and
/// `//server/share` becomes `\\server\share`. Any other path only has its slashes turned.
pub(super) fn to_windows(path: &str) -> String {
    if path.contains("://") {
        return path.to_string();
    }
    for root in ["/mnt/", "/cygdrive/", "/"] {
        let Some(rest) = path.strip_prefix(root) else {
            continue;
        };
        let (letter, rest) = rest.split_once('/').unwrap_or((rest, ""));
        if letter.len() == 1 && letter.bytes().all(|b| b.is_ascii_alphabetic()) {
            let letter = letter.to_ascii_uppercase();
            return format!(r"{letter}:\{}", rest.replace('/', "\\"));
        }
    }
    path.replace('/', "\\")
}

#[cfg(test)]
mod tests {
    use super::super::tests::run;
    use super::super::{Transform, TransformError};

    fn posix(input: &str) -> String {
        run(Transform::PosixPath, input)
    }

    fn windows(input: &str) -> String {
        run(Transform::WindowsPath, input)
    }

    #[test]
    fn drives_map_to_mnt_and_back() {
        for (win, unix) in [
            (r"C:\work\a b.txt", "/mnt/c/work/a b.txt"),
            (r"D:\", "/mnt/d/"),
            (r"C:\שלום\Привет\é👩‍👧", "/mnt/c/שלום/Привет/é👩‍👧"),
            (r"\\server\share\dir", "//server/share/dir"),
            (r"src\main.rs", "src/main.rs"),
            (r"..\a", "../a"),
        ] {
            assert_eq!(posix(win), unix);
            assert_eq!(windows(unix), win);
        }
    }

    #[test]
    fn posix_takes_other_ways_to_write_a_windows_path() {
        assert_eq!(posix("c:/work\\x"), "/mnt/c/work/x");
        assert_eq!(posix("C:"), "/mnt/c");
        assert_eq!(posix(r"\\?\C:\work"), "/mnt/c/work");
        assert_eq!(posix(r"\\?\UNC\server\share"), "//server/share");
    }

    #[test]
    fn windows_takes_other_ways_to_write_a_drive() {
        assert_eq!(windows("/c/work"), r"C:\work");
        assert_eq!(windows("/cygdrive/c/work"), r"C:\work");
        assert_eq!(windows("/mnt/c"), r"C:\");
        assert_eq!(windows("/c/"), r"C:\");
        assert_eq!(windows("C:/work"), r"C:\work");
        assert_eq!(windows("/mnt/data/x"), r"\mnt\data\x");
        assert_eq!(windows("/Users/me/x"), r"\Users\me\x");
    }

    #[test]
    fn a_path_in_the_wanted_form_stays() {
        for path in ["/home/me/a\\ b", "~/a\\ b", "/mnt/c/work", "//server/share"] {
            assert_eq!(posix(path), path);
        }
        for path in [r"C:\work", r"\\server\share", r"a\b"] {
            assert_eq!(windows(path), path);
        }
    }

    #[test]
    fn text_that_is_no_path_stays() {
        assert_eq!(
            windows("https://example.org/a/b"),
            "https://example.org/a/b"
        );
        // This is relative to a folder that only cmd.exe knows.
        assert_eq!(posix(r"C:work\a"), r"C:work\a");
    }

    #[test]
    fn quotes_and_indents_stay_around_the_path() {
        assert_eq!(
            posix("\"C:\\Program Files\\x\"\r\n  'D:\\y' \r\n\r\nE:\\z"),
            "\"/mnt/c/Program Files/x\"\r\n  '/mnt/d/y' \r\n\r\n/mnt/e/z"
        );
        assert_eq!(
            windows("\"/mnt/c/a b\"\n'/c/d'\n"),
            "\"C:\\a b\"\n'C:\\d'\n"
        );
        assert_eq!(posix("\""), "\"");
        assert_eq!(posix("\"C:\\x"), "\"C:/x");
    }

    #[test]
    fn file_addresses_become_paths() {
        for (url, unix, win) in [
            ("file:///C:/a%20b/%D7%A9", "/mnt/c/a b/ש", r"C:\a b\ש"),
            ("FILE:///c%3A/a", "/mnt/c/a", r"c:\a"),
            ("file://localhost/C:/a", "/mnt/c/a", r"C:\a"),
            (
                "file://server/share/a",
                "//server/share/a",
                r"\\server\share\a",
            ),
            ("file:////server/share", "//server/share", r"\\server\share"),
            ("file:///home/me/a%23b#top", "/home/me/a#b", r"\home\me\a#b"),
            ("file:///mnt/c/a", "/mnt/c/a", r"C:\a"),
        ] {
            assert_eq!(posix(url), unix);
            assert_eq!(windows(url), win);
        }
    }

    #[test]
    fn a_bad_file_address_is_an_error_with_a_place() {
        assert_eq!(
            Transform::PosixPath
                .apply("C:\\a\n \"file:///C:/100%\"")
                .unwrap_err(),
            TransformError::InvalidPercent {
                line: 2,
                column: 17
            }
        );
        assert_eq!(
            Transform::WindowsPath.apply("file:///C:/%FF").unwrap_err(),
            TransformError::NotText
        );
    }
}

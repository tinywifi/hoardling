use std::borrow::Cow;

use super::TransformError;
use super::encode::url_decode;
use super::lines::split_break;

const FILE_URL: &str = "file://";

/// Converts one path per line. Spaces, quotes and line breaks around a path stay.
/// `convert` also gets whether the path is quoted, and gives the offset of what it can't read.
pub(super) fn convert_paths(
    input: &str,
    convert: fn(&str, bool) -> Result<String, usize>,
) -> Result<String, TransformError> {
    let mut out = String::with_capacity(input.len());
    for (index, (line, ending)) in input.split_inclusive('\n').map(split_break).enumerate() {
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        let path = unquote(trimmed);
        let start = indent + (trimmed.len() - path.len()) / 2;
        let column = |offset: usize| line[..start + offset].chars().count() + 1;
        let unclear = |offset| TransformError::UnclearPath {
            line: index + 1,
            column: column(offset),
        };
        out.push_str(&line[..start]);
        out.push_str(&match path.get(..FILE_URL.len()) {
            Some(scheme) if scheme.eq_ignore_ascii_case(FILE_URL) => {
                let url = &path[FILE_URL.len()..];
                let end = url.find(['?', '#']).unwrap_or(url.len());
                // This may as well be a folder called `C#` that the program did not encode.
                if url[end..].contains(['/', '.']) {
                    return Err(unclear(FILE_URL.len() + end));
                }
                let local = file_url_path(&url[..end]).map_err(|e| match e {
                    TransformError::InvalidPercent { column: at, .. } => {
                        TransformError::InvalidPercent {
                            line: index + 1,
                            column: column(FILE_URL.len()) + at - 1,
                        }
                    }
                    other => other,
                })?;
                convert(&local, true).map_err(|_| unclear(0))?
            }
            _ => convert(path, path.len() < trimmed.len()).map_err(unclear)?,
        });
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
    let path = url_decode(url)?;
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

const ESCAPED: &str = " ()[]{}'&;";

// Reads the path as a shell would, if every character that needs an escape has one.
fn without_escapes(path: &str) -> Option<String> {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(chars.next().filter(|&next| ESCAPED.contains(next))?);
        } else if ESCAPED.contains(c) {
            return None;
        } else {
            out.push(c);
        }
    }
    Some(out)
}

// Decides if a `\` separates folders or was put there by a shell. The error is its offset.
fn unescape(path: &str, quoted: bool) -> Result<Cow<'_, str>, usize> {
    let Some(first) = path.find('\\') else {
        return Ok(path.into());
    };
    let rooted = drive(path).map_or(path, |(_, rest)| rest);
    if path.starts_with(r"\\") || (rooted.len() < path.len() && rooted.starts_with('\\')) {
        return Ok(path.into());
    }
    if !quoted && let Some(plain) = without_escapes(path) {
        return Ok(plain.into());
    }
    if path.starts_with('/') || path.starts_with("~/") {
        return Err(first);
    }
    match path.find("\\ ") {
        Some(at) => Err(at),
        None => Ok(path.into()),
    }
}

/// `C:\work` becomes `/mnt/c/work`, the form that Linux on Windows uses, and
/// `\\server\share` becomes `//server/share`. Any other path only has its slashes turned.
pub(super) fn to_posix(path: &str, quoted: bool) -> Result<String, usize> {
    if path.starts_with('/') || path.starts_with("~/") || path.starts_with(r"\\.\") {
        return Ok(path.to_string());
    }
    let path = match path.strip_prefix(r"\\?\") {
        Some(rest) => match rest.get(..4) {
            Some(unc) if unc.eq_ignore_ascii_case(r"UNC\") => {
                return Ok(format!("//{}", rest[4..].replace('\\', "/")));
            }
            _ if drive(rest).is_some() => rest,
            _ => return Ok(path.to_string()),
        },
        None => path,
    };
    let path = unescape(path, quoted)?;
    Ok(match drive(&path) {
        Some((letter, rest)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let letter = letter.to_ascii_lowercase();
            format!("/mnt/{letter}{}", rest.replace('\\', "/"))
        }
        Some(_) => path.into_owned(),
        None => path.replace('\\', "/"),
    })
}

/// `/mnt/c/work`, `/cygdrive/c/work` and `/c/work` become `C:\work`, and
/// `//server/share` becomes `\\server\share`. Any other path only has its slashes turned.
pub(super) fn to_windows(path: &str, quoted: bool) -> Result<String, usize> {
    if path.contains("://") {
        return Ok(path.to_string());
    }
    let path = unescape(path, quoted)?;
    for root in ["/mnt/", "/cygdrive/", "/"] {
        let Some(rest) = path.strip_prefix(root) else {
            continue;
        };
        let (letter, rest) = rest.split_once('/').unwrap_or((rest, ""));
        if letter.len() == 1 && letter.bytes().all(|b| b.is_ascii_alphabetic()) {
            let letter = letter.to_ascii_uppercase();
            return Ok(format!(r"{letter}:\{}", rest.replace('/', "\\")));
        }
    }
    Ok(path.replace('/', "\\"))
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

    fn unclear(t: Transform, input: &str) -> bool {
        matches!(t.apply(input), Err(TransformError::UnclearPath { .. }))
    }

    #[test]
    fn shell_escapes_are_undone() {
        for (escaped, win, unix) in [
            (
                r"/mnt/c/Program\ Files/x",
                r"C:\Program Files\x",
                r"/mnt/c/Program\ Files/x",
            ),
            (
                r"C:/Program\ Files\ \(x86\)/Tom\'s\ \&\ Co",
                r"C:\Program Files (x86)\Tom's & Co",
                "/mnt/c/Program Files (x86)/Tom's & Co",
            ),
            (r"My\ Files/שלום\ é", r"My Files\שלום é", "My Files/שלום é"),
            (r"~/a\ b", r"~\a b", r"~/a\ b"),
        ] {
            assert_eq!(windows(escaped), win);
            assert_eq!(posix(escaped), unix);
        }
    }

    #[test]
    fn mixed_slashes_in_a_windows_path_are_separators() {
        for (path, win) in [
            (r"C:/work\src\x", r"C:\work\src\x"),
            (r"C:\a b\ c", r"C:\a b\ c"),
            (r"src/app\(group)\[id]", r"src\app\(group)\[id]"),
        ] {
            assert_eq!(windows(path), win);
        }
    }

    #[test]
    fn an_unclear_backslash_is_an_error() {
        for path in [
            r"/mnt/c/work\src",
            r"/mnt/c/a\\b",
            r"/mnt/c/a b\ c",
            r"/c/app\(group)",
            r"/c/a\",
            r#""/mnt/c/Program\ Files/x""#,
            r"C:/a b\ c",
            "file:///mnt/c/a%5Cb",
        ] {
            assert!(unclear(Transform::WindowsPath, path), "{path}");
        }
        assert!(unclear(Transform::PosixPath, r"C:/a b\ c"));
        assert_eq!(
            Transform::WindowsPath.apply("/c/a\n  /c/é\\x").unwrap_err(),
            TransformError::UnclearPath { line: 2, column: 7 }
        );
    }

    #[test]
    fn a_file_address_with_a_bare_hash_in_a_name_is_an_error() {
        for url in [
            "file:///C:/C#/a.txt",
            "file:///C:/in C#.txt",
            "file:///C:/a?/b",
        ] {
            assert!(unclear(Transform::WindowsPath, url), "{url}");
        }
        assert_eq!(windows("file:///C:/a.html?x=1#top"), r"C:\a.html");
    }

    #[test]
    fn only_known_verbatim_paths_are_converted() {
        assert_eq!(posix(r"\\?\unc\server\share"), "//server/share");
        for path in [r"\\?\Volume{b75e}\a", r"\\.\COM1"] {
            assert_eq!(posix(path), path);
        }
    }
}

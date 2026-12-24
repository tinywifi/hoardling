use std::fmt;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::Capture;

const SCAN_LIMIT: usize = 256 * 1024;
const REGEX_SIZE_LIMIT: usize = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleSpec {
    pub skip_apps: Vec<String>,
    pub only_apps: Vec<String>,
    pub skip_patterns: Vec<PatternSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternSpec {
    pub pattern: String,
    #[serde(default)]
    pub app: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    BadPattern { pattern: String, reason: String },
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuleError::BadPattern { pattern, reason } => {
                write!(f, "pattern `{pattern}` cannot be used: {reason}")
            }
        }
    }
}

impl std::error::Error for RuleError {}

#[derive(Debug)]
pub struct Rules {
    skip_apps: Vec<AppName>,
    only_apps: Vec<AppName>,
    patterns: Vec<Pattern>,
}

#[derive(Debug)]
struct Pattern {
    regex: Regex,
    app: Option<AppName>,
}

/// A lower-cased glob over an application name.
#[derive(Debug)]
struct AppName {
    glob: Vec<char>,
    glob_exe: Option<Vec<char>>,
}

impl AppName {
    fn new(text: &str) -> Option<AppName> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let glob: Vec<char> = text.to_lowercase().chars().collect();
        let glob_exe = (!text.to_lowercase().ends_with(".exe"))
            .then(|| glob.iter().copied().chain(".exe".chars()).collect());
        Some(AppName { glob, glob_exe })
    }

    fn matches(&self, app: &str) -> bool {
        let name: Vec<char> = app.trim().to_lowercase().chars().collect();
        if glob_match(&self.glob, &name) {
            return true;
        }
        let windows_name = name.ends_with(&['.', 'e', 'x', 'e']);
        match &self.glob_exe {
            Some(glob) if windows_name => glob_match(glob, &name),
            _ => false,
        }
    }
}

fn glob_match(glob: &[char], name: &[char]) -> bool {
    let (mut g, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match glob.get(g) {
            Some('*') => {
                star = Some((g, n));
                g += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                g += 1;
                n += 1;
            }
            _ => match star {
                Some((sg, sn)) => {
                    star = Some((sg, sn + 1));
                    g = sg + 1;
                    n = sn + 1;
                }
                None => return false,
            },
        }
    }
    glob[g..].iter().all(|&c| c == '*')
}

fn app_names(list: &[String]) -> Vec<AppName> {
    list.iter().filter_map(|s| AppName::new(s)).collect()
}

impl Rules {
    pub fn compile(spec: &RuleSpec) -> Result<Rules, RuleError> {
        let mut patterns = Vec::new();
        for p in &spec.skip_patterns {
            if p.pattern.trim().is_empty() {
                continue;
            }
            let regex = RegexBuilder::new(&p.pattern)
                .size_limit(REGEX_SIZE_LIMIT)
                .dfa_size_limit(REGEX_SIZE_LIMIT)
                .build()
                .map_err(|e| RuleError::BadPattern {
                    pattern: p.pattern.clone(),
                    reason: e.to_string(),
                })?;
            let app = p.app.as_deref().and_then(AppName::new);
            patterns.push(Pattern { regex, app });
        }
        Ok(Rules {
            skip_apps: app_names(&spec.skip_apps),
            only_apps: app_names(&spec.only_apps),
            patterns,
        })
    }

    pub fn allows(&self, c: &Capture) -> bool {
        let app = c.source_app.as_deref();
        if let Some(app) = app
            && self.skip_apps.iter().any(|a| a.matches(app))
        {
            return false;
        }
        if !self.only_apps.is_empty()
            && !app.is_some_and(|a| self.only_apps.iter().any(|o| o.matches(a)))
        {
            return false;
        }
        !self.pattern_hit(c, app)
    }

    fn pattern_hit(&self, c: &Capture, app: Option<&str>) -> bool {
        let Some(bytes) = c
            .formats
            .iter()
            .find(|f| f.name == "text/plain")
            .map(|f| &f.data[..])
        else {
            return false;
        };
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(SCAN_LIMIT)]);
        self.patterns.iter().any(|p| {
            let applies = match &p.app {
                None => true,
                Some(name) => app.is_some_and(|a| name.matches(a)),
            };
            applies && p.regex.is_match(&text)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Format, Origin};

    fn clip(text: &str, app: Option<&str>) -> Capture {
        Capture {
            formats: vec![Format {
                name: "text/plain".into(),
                data: text.as_bytes().to_vec(),
            }],
            source_app: app.map(String::from),
            at: 0,
            origin: Origin::default(),
        }
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn pat(p: &str, app: Option<&str>) -> PatternSpec {
        PatternSpec {
            pattern: p.into(),
            app: app.map(String::from),
        }
    }

    fn rules(spec: RuleSpec) -> Rules {
        Rules::compile(&spec).unwrap()
    }

    #[test]
    fn skips_listed_app() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass*", " 1PASSWORD.exe "]),
            ..Default::default()
        });
        assert!(!r.allows(&clip("x", Some("KeePass.exe"))));
        assert!(!r.allows(&clip("x", Some("1password.exe"))));
        assert!(r.allows(&clip("x", Some("1Password"))));
        assert!(r.allows(&clip("x", Some("notepad.exe"))));
        assert!(r.allows(&clip("x", None)));
    }

    #[test]
    fn rule_without_exe_matches_windows_name() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass"]),
            ..Default::default()
        });
        assert!(!r.allows(&clip("x", Some("KeePass.exe"))));
        assert!(!r.allows(&clip("x", Some("keepass"))));
        assert!(r.allows(&clip("x", Some("keepassxc.exe"))));
    }

    #[test]
    fn bundle_ids_and_wildcards() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["com.1password.*", "?ote.exe"]),
            ..Default::default()
        });
        assert!(!r.allows(&clip("x", Some("com.1password.1password"))));
        assert!(!r.allows(&clip("x", Some("Note.exe"))));
        assert!(r.allows(&clip("x", Some("com.apple.Notes"))));
    }

    #[test]
    fn only_list_blocks_others() {
        let r = rules(RuleSpec {
            only_apps: strs(&["code.exe", "", "  "]),
            ..Default::default()
        });
        assert!(r.allows(&clip("x", Some("Code.exe"))));
        assert!(!r.allows(&clip("x", Some("chrome.exe"))));
    }

    #[test]
    fn blank_entries_are_ignored() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["", " "]),
            only_apps: strs(&[" "]),
            skip_patterns: vec![pat("  ", None)],
        });
        assert!(r.allows(&clip("x", Some("anything.exe"))));
    }

    #[test]
    fn unknown_app_with_only_list() {
        let only = rules(RuleSpec {
            only_apps: strs(&["code.exe"]),
            ..Default::default()
        });
        assert!(!only.allows(&clip("x", None)));
        let skip = rules(RuleSpec {
            skip_apps: strs(&["code.exe"]),
            ..Default::default()
        });
        assert!(skip.allows(&clip("x", None)));
    }

    #[test]
    fn pattern_limited_to_app() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(r"^sk-[a-z0-9]+$", Some("chrome"))],
            ..Default::default()
        });
        assert!(!r.allows(&clip("sk-abc123", Some("Chrome.exe"))));
        assert!(r.allows(&clip("sk-abc123", Some("firefox.exe"))));
        assert!(r.allows(&clip("sk-abc123", None)));
        assert!(r.allows(&clip("hello", Some("chrome.exe"))));
    }

    #[test]
    fn pattern_without_app_searches_anywhere() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(r"\d{4}-\d{4}", None)],
            ..Default::default()
        });
        assert!(!r.allows(&clip("card 1234-5678 ok", None)));
        assert!(r.allows(&clip("card 1234 5678", None)));
    }

    #[test]
    fn bad_pattern_names_itself() {
        let err = Rules::compile(&RuleSpec {
            skip_patterns: vec![pat("fine", None), pat("(unclosed", None)],
            ..Default::default()
        })
        .unwrap_err();
        let RuleError::BadPattern { pattern, reason } = &err;
        assert_eq!(pattern, "(unclosed");
        assert!(!reason.is_empty());
        assert!(err.to_string().contains("(unclosed"));
    }

    #[test]
    fn oversized_pattern_is_refused() {
        let spec = RuleSpec {
            skip_patterns: vec![pat(r"(\w+\s*){1000}{1000}", None)],
            ..Default::default()
        };
        assert!(Rules::compile(&spec).is_err());
    }

    #[test]
    fn images_ignore_patterns() {
        let image = Capture {
            formats: vec![Format {
                name: "image/png".into(),
                data: b"\x89PNG secret".to_vec(),
            }],
            source_app: None,
            at: 0,
            origin: Origin::default(),
        };
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(".*", None)],
            ..Default::default()
        });
        assert!(r.allows(&image));
    }

    fn raw(data: Vec<u8>) -> Capture {
        Capture {
            formats: vec![Format {
                name: "text/plain".into(),
                data,
            }],
            source_app: None,
            at: 0,
            origin: Origin::default(),
        }
    }

    #[test]
    fn secret_before_invalid_byte_is_caught() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("sk-abc", None)],
            ..Default::default()
        });
        assert!(!r.allows(&raw(b"sk-abc\xfftail".to_vec())));
        assert!(r.allows(&raw(b"nothing\xfftail".to_vec())));
    }

    #[test]
    fn invalid_byte_past_the_limit_does_not_disable_patterns() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("sk-abc", None)],
            ..Default::default()
        });
        let mut data = b"sk-abc".to_vec();
        data.resize(SCAN_LIMIT, b'a');
        data.push(0xff);
        assert!(!r.allows(&raw(data)));
    }

    #[test]
    fn character_split_by_the_cut_is_handled() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("sk-abc", None)],
            ..Default::default()
        });
        let mut data = b"sk-abc".to_vec();
        data.resize(SCAN_LIMIT - 1, b'a');
        data.extend_from_slice("é tail".as_bytes());
        assert!(!r.allows(&raw(data.clone())));
        let only_tail = rules(RuleSpec {
            skip_patterns: vec![pat("tail", None)],
            ..Default::default()
        });
        assert!(only_tail.allows(&raw(data)));
    }

    #[test]
    fn pattern_keeps_its_spaces() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(" b", None)],
            ..Default::default()
        });
        assert!(r.allows(&clip("ab", None)));
        assert!(!r.allows(&clip("a b", None)));
    }

    #[test]
    fn invalid_utf8_still_gets_app_rules() {
        let mut bad = raw(vec![0xff, 0xfe, b'a']);
        bad.source_app = Some("keepass.exe".into());
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass"]),
            ..Default::default()
        });
        assert!(!r.allows(&bad));
    }

    #[test]
    fn only_first_256_kib_is_scanned() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("needle", None)],
            ..Default::default()
        });
        let mut text = "a".repeat(SCAN_LIMIT);
        text.push_str("needle");
        assert!(r.allows(&clip(&text, None)));
        let early = format!("needle{}", "a".repeat(SCAN_LIMIT));
        assert!(!r.allows(&clip(&early, None)));
    }
}

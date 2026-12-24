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

fn first_chars(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    &text[..text.floor_char_boundary(limit)]
}

impl Rules {
    pub fn compile(spec: &RuleSpec) -> Result<Rules, RuleError> {
        let mut patterns = Vec::new();
        for p in &spec.skip_patterns {
            if p.pattern.trim().is_empty() {
                continue;
            }
            let regex = RegexBuilder::new(p.pattern.trim())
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
        let Some(text) = c.text() else {
            return false;
        };
        let text = first_chars(text, SCAN_LIMIT);
        self.patterns.iter().any(|p| {
            let applies = match &p.app {
                None => true,
                Some(name) => app.is_some_and(|a| name.matches(a)),
            };
            applies && p.regex.is_match(text)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;

    fn clip(text: &str, app: Option<&str>) -> Capture {
        Capture {
            formats: vec![Format {
                name: "text/plain".into(),
                data: text.as_bytes().to_vec(),
            }],
            source_app: app.map(String::from),
            at: 0,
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
        };
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(".*", None)],
            ..Default::default()
        });
        assert!(r.allows(&image));
    }

    #[test]
    fn invalid_utf8_skips_patterns_but_not_apps() {
        let bad = Capture {
            formats: vec![Format {
                name: "text/plain".into(),
                data: vec![0xff, 0xfe, b'a'],
            }],
            source_app: Some("keepass.exe".into()),
            at: 0,
        };
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass"]),
            skip_patterns: vec![pat("a", None)],
            ..Default::default()
        });
        assert!(!r.allows(&bad));
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("a", None)],
            ..Default::default()
        });
        assert!(r.allows(&bad));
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

    #[test]
    fn cut_lands_on_char_boundary() {
        let mut text = "a".repeat(SCAN_LIMIT - 1);
        text.push('é');
        text.push('z');
        let cut = first_chars(&text, SCAN_LIMIT);
        assert_eq!(cut.len(), SCAN_LIMIT - 1);
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("é", None)],
            ..Default::default()
        });
        assert!(r.allows(&clip(&text, None)));
    }
}

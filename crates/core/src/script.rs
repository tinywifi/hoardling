use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use regex::RegexBuilder;
use rhai::{AST, Dynamic, Engine, EvalAltResult, ParseError, Position, Scope};

const MAX_OPERATIONS: u64 = 1_000_000;
const MAX_STRING_BYTES: usize = 4 * 1024 * 1024;
const MAX_CALL_DEPTH: usize = 32;
const MAX_ITEMS: usize = 10_000;
const TIME_LIMIT: Duration = Duration::from_millis(250);
const REGEX_MAX_PATTERN: usize = 1_000;
const REGEX_MAX_HAYSTACK: usize = 64 * 1024;
const REGEX_MAX_PROGRAM: usize = 64 * 1024;
const REGEX_MAX_GROUPS: usize = 16;
const REGEX_MAX_REPLACEMENT: usize = 1024;
const SKIP_TOKEN: &str = "hoardling:skip";
const TIMEOUT_TOKEN: &str = "hoardling:timeout";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptClip {
    pub text: Option<String>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Keep(ScriptClip),
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    pub message: String,
    pub line: Option<usize>,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ScriptError {}

pub struct Script {
    engine: Engine,
    ast: AST,
    deadline: Arc<Mutex<Instant>>,
    // The deadline is shared with the engine's progress callback, so two
    // runs of one script must not overlap.
    gate: Mutex<()>,
}

impl Script {
    pub fn compile(source: &str) -> Result<Script, ScriptError> {
        let deadline = Arc::new(Mutex::new(Instant::now()));
        let engine = build_engine(Arc::clone(&deadline));
        let ast = engine.compile(source).map_err(parse_error)?;
        Ok(Script {
            engine,
            ast,
            deadline,
            gate: Mutex::new(()),
        })
    }

    pub fn run(&self, clip: ScriptClip) -> Result<Outcome, ScriptError> {
        let fields = [&clip.text, &clip.app, &clip.title, &clip.group];
        if fields
            .iter()
            .any(|f| f.as_ref().is_some_and(|v| v.len() > MAX_STRING_BYTES))
        {
            return Err(ScriptError {
                message: "clip is too large for scripts".to_owned(),
                line: None,
            });
        }
        let _turn = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        *self.deadline.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now() + TIME_LIMIT;

        let mut scope = Scope::new();
        scope.push("clip", clip);
        match self.engine.run_ast_with_scope(&mut scope, &self.ast) {
            Ok(()) => {}
            Err(err) => match *err {
                EvalAltResult::ErrorTerminated(ref token, _)
                    if token.clone().into_string().as_deref() == Ok(SKIP_TOKEN) =>
                {
                    return Ok(Outcome::Skip);
                }
                _ => return Err(runtime_error(&err)),
            },
        }
        match scope.get_value::<ScriptClip>("clip") {
            Some(clip) => Ok(Outcome::Keep(clip)),
            None => Err(ScriptError {
                message: "clip was replaced by a value of another type".to_owned(),
                line: None,
            }),
        }
    }
}

fn build_engine(deadline: Arc<Mutex<Instant>>) -> Engine {
    let mut engine = Engine::new();
    engine.disable_symbol("eval");
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_string_size(MAX_STRING_BYTES);
    engine.set_max_array_size(MAX_ITEMS);
    engine.set_max_map_size(MAX_ITEMS);
    engine.set_max_call_levels(MAX_CALL_DEPTH);
    engine.set_max_expr_depths(64, MAX_CALL_DEPTH);
    engine.on_print(|_| {});
    engine.on_debug(|_, _, _| {});
    let replace_deadline = Arc::clone(&deadline);
    engine.on_progress(move |_ops| {
        let limit = *deadline.lock().unwrap_or_else(PoisonError::into_inner);
        (Instant::now() >= limit).then(|| Dynamic::from(TIMEOUT_TOKEN))
    });

    engine.register_type_with_name::<ScriptClip>("Clip");
    engine.register_get("text", |c: &mut ScriptClip| to_dynamic(&c.text));
    engine.register_get("app", |c: &mut ScriptClip| to_dynamic(&c.app));
    engine.register_get("title", |c: &mut ScriptClip| to_dynamic(&c.title));
    engine.register_get("group", |c: &mut ScriptClip| to_dynamic(&c.group));
    engine.register_set("text", |c: &mut ScriptClip, v: Dynamic| {
        c.text = from_dynamic(v)?;
        Ok(())
    });
    engine.register_set("title", |c: &mut ScriptClip, v: Dynamic| {
        c.title = from_dynamic(v)?;
        Ok(())
    });
    engine.register_set("group", |c: &mut ScriptClip, v: Dynamic| {
        c.group = from_dynamic(v)?;
        Ok(())
    });

    engine.register_fn("skip", || -> Result<(), Box<EvalAltResult>> {
        Err(EvalAltResult::ErrorTerminated(Dynamic::from(SKIP_TOKEN), Position::NONE).into())
    });
    engine.register_fn("matches", |text: &str, pattern: &str| {
        regex_matches(text, pattern)
    });
    engine.register_fn("replace", move |text: &str, pattern: &str, with: &str| {
        regex_replace(text, pattern, with, &replace_deadline)
    });
    engine
}

fn to_dynamic(value: &Option<String>) -> Dynamic {
    match value {
        Some(s) => Dynamic::from(s.clone()),
        None => Dynamic::UNIT,
    }
}

fn from_dynamic(value: Dynamic) -> Result<Option<String>, Box<EvalAltResult>> {
    if value.is_unit() {
        return Ok(None);
    }
    let found = value.type_name();
    match value.into_string() {
        Ok(s) => Ok(Some(s)),
        Err(_) => Err(EvalAltResult::ErrorMismatchDataType(
            "string".to_owned(),
            found.to_owned(),
            Position::NONE,
        )
        .into()),
    }
}

fn regex_error(message: impl Into<String>) -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(Dynamic::from(message.into()), Position::NONE).into()
}

fn build_regex(text: &str, pattern: &str) -> Result<regex::Regex, Box<EvalAltResult>> {
    if pattern.len() > REGEX_MAX_PATTERN {
        return Err(regex_error("pattern is too long"));
    }
    if text.len() > REGEX_MAX_HAYSTACK {
        return Err(regex_error("text is too long for a pattern search"));
    }
    RegexBuilder::new(pattern)
        .size_limit(REGEX_MAX_PROGRAM)
        .dfa_size_limit(REGEX_MAX_PROGRAM)
        .build()
        .map_err(|e| regex_error(format!("bad pattern: {e}")))
}

fn regex_matches(text: &str, pattern: &str) -> Result<bool, Box<EvalAltResult>> {
    Ok(build_regex(text, pattern)?.is_match(text))
}

fn regex_replace(
    text: &str,
    pattern: &str,
    with: &str,
    deadline: &Mutex<Instant>,
) -> Result<String, Box<EvalAltResult>> {
    if with.len() > REGEX_MAX_REPLACEMENT {
        return Err(regex_error("replacement is too long"));
    }
    let re = build_regex(text, pattern)?;
    if re.captures_len() > REGEX_MAX_GROUPS + 1 {
        return Err(regex_error("pattern has too many groups"));
    }
    let mut out = String::new();
    let mut last = 0;
    for caps in re.captures_iter(text) {
        let Some(whole) = caps.get(0) else { continue };
        if Instant::now() >= *deadline.lock().unwrap_or_else(PoisonError::into_inner) {
            return Err(EvalAltResult::ErrorTerminated(
                Dynamic::from(TIMEOUT_TOKEN),
                Position::NONE,
            )
            .into());
        }
        out.push_str(&text[last..whole.start()]);
        caps.expand(with, &mut out);
        last = whole.end();
        if out.len() > MAX_STRING_BYTES {
            return Err(regex_error("result is too long"));
        }
    }
    out.push_str(&text[last..]);
    if out.len() > MAX_STRING_BYTES {
        return Err(regex_error("result is too long"));
    }
    Ok(out)
}

fn parse_error(err: ParseError) -> ScriptError {
    ScriptError {
        message: err.err_type().to_string(),
        line: err.position().line(),
    }
}

fn runtime_error(err: &EvalAltResult) -> ScriptError {
    let message = match err {
        EvalAltResult::ErrorTerminated(token, _)
            if token.clone().into_string().as_deref() == Ok(TIMEOUT_TOKEN) =>
        {
            format!("time limit of {} ms exceeded", TIME_LIMIT.as_millis())
        }
        EvalAltResult::ErrorTooManyOperations(_) => {
            format!("limit of {MAX_OPERATIONS} operations exceeded")
        }
        other => without_position(&other.to_string()),
    };
    ScriptError {
        message,
        line: err.position().line(),
    }
}

fn without_position(message: &str) -> String {
    match message.rfind(" (line ") {
        Some(at) => message[..at].to_owned(),
        None => message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(text: &str) -> ScriptClip {
        ScriptClip {
            text: Some(text.to_owned()),
            app: Some("notepad.exe".to_owned()),
            title: None,
            group: None,
        }
    }

    fn kept(script: &str, input: ScriptClip) -> ScriptClip {
        match Script::compile(script).and_then(|s| s.run(input)) {
            Ok(Outcome::Keep(c)) => c,
            other => panic!("expected a kept clip, got {other:?}"),
        }
    }

    fn failure(script: &str, input: ScriptClip) -> ScriptError {
        match Script::compile(script).and_then(|s| s.run(input)) {
            Err(e) => e,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    #[test]
    fn changes_text() {
        let c = kept(
            "clip.text = clip.text.to_upper(); clip.group = \"loud\";",
            clip("hello"),
        );
        assert_eq!(c.text.as_deref(), Some("HELLO"));
        assert_eq!(c.group.as_deref(), Some("loud"));
        assert_eq!(c.app.as_deref(), Some("notepad.exe"));
    }

    #[test]
    fn skip_drops_clip() {
        let script = "if clip.app == \"notepad.exe\" { skip(); } clip.text = \"unreachable\";";
        assert!(matches!(
            Script::compile(script).and_then(|s| s.run(clip("a"))),
            Ok(Outcome::Skip)
        ));
    }

    #[test]
    fn endless_loop_is_stopped() {
        let e = failure("loop { }", clip("a"));
        assert!(
            e.message.contains("limit") || e.message.contains("operations"),
            "{e}"
        );
    }

    #[test]
    fn slow_script_hits_the_time_limit() {
        let e = run_text(
            "loop { matches(clip.text, \"(a|aa|aaa|aaaa){1,10}b\"); }",
            "a".repeat(REGEX_MAX_HAYSTACK),
        )
        .unwrap_err();
        assert_eq!(e.message, "time limit of 250 ms exceeded");
    }

    #[test]
    fn string_growth_is_stopped() {
        let e = failure("let s = \"xx\"; loop { s += s; }", clip("a"));
        assert!(e.message.to_lowercase().contains("string"), "{e}");
    }

    #[test]
    fn array_growth_is_stopped() {
        let e = failure("let a = [1]; loop { a += a; }", clip("a"));
        assert!(e.message.to_lowercase().contains("array"), "{e}");
    }

    #[test]
    fn errors_carry_a_line_number() {
        let e = failure("let a = 1;\nlet b = 2;\nclip.text = a / 0;\n", clip("a"));
        assert_eq!(e.line, Some(3));
        let e = Script::compile("let a = 1;\nlet = ;").err();
        assert_eq!(e.and_then(|e| e.line), Some(2));
    }

    #[test]
    fn wrong_type_is_an_error_with_a_line() {
        let e = failure("let a = 1;\nclip.text = 42;\n", clip("a"));
        assert_eq!(e.line, Some(2));
        let e = failure("clip.app = \"x\";", clip("a"));
        assert_eq!(e.line, Some(1));
    }

    #[test]
    fn no_file_access() {
        let cases = [
            ("import \"fs\" as fs;", "import"),
            ("eval(\"1 + 1\");", "eval"),
            ("open(\"/etc/passwd\");", "Function not found: open"),
            (
                "read_file(\"/etc/passwd\");",
                "Function not found: read_file",
            ),
            ("let f = Fn(\"x\"); f.call();", "Function not found"),
        ];
        for (src, expect) in cases {
            let e = Script::compile(src)
                .and_then(|s| s.run(clip("a")))
                .expect_err(src);
            assert!(e.message.contains(expect), "{src}: {e}");
        }
    }

    #[test]
    fn non_ascii_text_works() {
        let c = kept(
            "clip.text = clip.text.to_upper() + \"!\";",
            clip("stra\u{df}e \u{4f60}\u{597d}"),
        );
        assert_eq!(c.text.as_deref(), Some("STRASSE \u{4f60}\u{597d}!"));
    }

    #[test]
    fn regex_helpers() {
        let c = kept(
            "if matches(clip.text, \"^\\\\d+$\") { clip.text = replace(clip.text, \"\\\\d\", \"#\"); }",
            clip("12345"),
        );
        assert_eq!(c.text.as_deref(), Some("#####"));
        let e = failure("matches(\"a\", \"(\");", clip("a"));
        assert_eq!(e.line, Some(1));
        let e = failure(
            "matches(\"a\", \"(((a{100}){100}){100}){100}\");",
            clip("a"),
        );
        assert_eq!(e.line, Some(1));
    }

    fn run_text(script: &str, text: String) -> Result<Outcome, ScriptError> {
        Script::compile(script).and_then(|s| s.run(clip(&text)))
    }

    #[test]
    fn worst_regex_finishes_fast() {
        let text = "a".repeat(REGEX_MAX_HAYSTACK);
        for pattern in [
            "(a|aa|aaa|aaaa){1,1000}b",
            "((a{1,40}){1,40}){1,40}b",
            "(\\\\w{1,200}){1,50}\\\\d",
            "(?:a*)*b",
        ] {
            let script = format!("matches(clip.text, \"{pattern}\");");
            let start = Instant::now();
            let _ = run_text(&script, text.clone());
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "{pattern}: {:?}",
                start.elapsed()
            );
        }
    }

    #[test]
    fn replace_with_many_groups_is_refused() {
        let pattern = format!("{}x*", "(a)".repeat(300));
        let script = format!("clip.text = replace(clip.text, \"{pattern}\", \"<$1>\");");
        let start = Instant::now();
        let e = run_text(&script, "a".repeat(REGEX_MAX_HAYSTACK))
            .err()
            .map(|e| e.message);
        assert!(e.is_some_and(|m| m.contains("pattern has too many groups")));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn replace_worst_cases_finish_fast() {
        let text = "a".repeat(REGEX_MAX_HAYSTACK);
        let group_heavy = format!("{}x*", "(a)".repeat(REGEX_MAX_GROUPS));
        for pattern in [
            "",
            "a*",
            "(a|aa|aaa|aaaa){1,10}",
            "((a)|(aa)|(aaa)|(aaaa)){1,10}c?",
            &group_heavy,
        ] {
            let script = format!("clip.text = replace(clip.text, \"{pattern}\", \"<$1>\");");
            let start = Instant::now();
            let _ = run_text(&script, text.clone());
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "{pattern}: {:?}",
                start.elapsed()
            );
        }
    }

    #[test]
    fn replace_stops_between_matches_at_the_time_limit() {
        // Every match makes the engine look for a "b" through all the rest.
        let e = run_text(
            "clip.text = replace(clip.text, \"a*b|a\", \"\");",
            "a".repeat(REGEX_MAX_HAYSTACK),
        )
        .unwrap_err();
        assert!(e.message.contains("time limit"), "{e}");
    }

    #[test]
    fn long_text_is_refused_by_regex() {
        let e = run_text(
            "matches(clip.text, \"a\");",
            "a".repeat(REGEX_MAX_HAYSTACK + 1),
        )
        .unwrap_err();
        assert!(e.message.contains("text is too long"), "{e}");
        assert_eq!(e.line, Some(1));
    }

    #[test]
    fn huge_pattern_program_is_refused() {
        let e = run_text(
            "matches(\"a\", \"(a|aa|aaa|aaaa){1,1000}b\");",
            String::new(),
        )
        .unwrap_err();
        assert!(e.message.contains("bad pattern"), "{e}");
    }

    #[test]
    fn replace_output_is_bounded() {
        let e = run_text(
            "let w = \"w\"; for i in 0..10 { w += w; } clip.text = replace(clip.text, \"\", w);",
            "a".repeat(REGEX_MAX_HAYSTACK),
        )
        .unwrap_err();
        assert!(e.message.contains("result is too long"), "{e}");
    }

    #[test]
    fn long_replacement_is_refused() {
        let e = run_text(
            "let w = \"w\"; for i in 0..11 { w += w; } clip.text = replace(clip.text, \"a\", w);",
            "a".to_owned(),
        )
        .unwrap_err();
        assert!(e.message.contains("replacement is too long"), "{e}");
    }

    #[test]
    fn oversized_clip_is_not_given_to_scripts() {
        let e = run_text("clip.group = \"x\";", "a".repeat(4 * 1024 * 1024 + 1))
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(e.contains("too large for scripts"), "{e}");
        assert!(run_text("clip.group = \"x\";", "a".repeat(4 * 1024 * 1024)).is_ok());
    }

    #[test]
    fn missing_text_reads_as_unit() {
        let input = ScriptClip {
            text: None,
            ..clip("")
        };
        let c = kept("if clip.text == () { clip.title = \"image\"; }", input);
        assert_eq!(c.title.as_deref(), Some("image"));
    }

    #[test]
    fn script_can_be_reused() {
        let s = Script::compile("clip.text += \"!\";").unwrap();
        for _ in 0..3 {
            assert!(matches!(s.run(clip("a")), Ok(Outcome::Keep(_))));
        }
    }
}

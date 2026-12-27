use std::cmp::Ordering;
use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use regex::RegexBuilder;
use rhai::packages::{
    ArithmeticPackage, BasicArrayPackage, BasicFnPackage, BasicIteratorPackage, BasicMapPackage,
    BasicMathPackage, BasicStringPackage, LogicPackage, MoreStringPackage, Package,
};
use rhai::{
    AST, Array, Dynamic, Engine, EvalAltResult, FnPtr, INT, ImmutableString, NativeCallContext,
    ParseError, Position, Scope,
};

/// The stack for a thread that runs a script. Lists in lists are compared and written out by functions
/// that call themselves. The limits below allow 10,000 lists and 10,000 maps in each other, of which each
/// took up to 1.4 KiB in a release build.
pub const STACK: usize = 32 << 20;

const MAX_OPERATIONS: u64 = 1_000_000;
const MAX_STRING_BYTES: usize = 4 * 1024 * 1024;
const MAX_CALL_DEPTH: usize = 32;
const MAX_ITEMS: usize = 10_000;
// The largest texts take longer than that in a debug build on a busy machine.
const TIME_LIMIT: Duration = Duration::from_millis(if cfg!(all(test, debug_assertions)) {
    1000
} else {
    250
});
// Waiting for programs is not script time, so it needs an end of its own.
const PROGRAMS_LIMIT: Duration = Duration::from_secs(5);
// What a script gives is cut there. A file for clips leaves out a clip with much longer names.
const MAX_TITLE_CHARS: usize = 1_000;
// As for a group that the person names.
const MAX_GROUP_CHARS: usize = 100;
const REGEX_MAX_PATTERN: usize = 1_000;
const REGEX_MAX_HAYSTACK: usize = 64 * 1024;
const REGEX_MAX_PROGRAM: usize = 64 * 1024;
const REGEX_MAX_GROUPS: usize = 16;
const REGEX_MAX_REPLACEMENT: usize = 1024;
const SKIP_TOKEN: &str = "hoardling:skip";
const TIMEOUT_TOKEN: &str = "hoardling:timeout";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptClip {
    pub text: Option<String>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub group: Option<String>,
}

impl ScriptClip {
    /// No script runs on it then.
    pub fn is_too_large(&self) -> bool {
        [&self.text, &self.app, &self.title, &self.group]
            .into_iter()
            .flatten()
            .any(|field| field.len() > MAX_STRING_BYTES)
    }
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

/// Takes the name of a program and its input, and returns its output or a message.
pub type Runner<'a> = &'a dyn Fn(&str, &str) -> Result<String, String>;

pub struct Script {
    engine: Engine,
    ast: AST,
    deadline: Arc<Mutex<Instant>>,
    calls: Arc<Mutex<Option<Calls>>>,
    // The deadline and the calls are shared with the engine's callbacks, so
    // two runs of one script must not overlap.
    gate: Mutex<()>,
}

/// The script's end of a run that may start programs.
struct Calls {
    ask: Sender<(String, String)>,
    answer: Receiver<Result<String, String>>,
    waited: Duration,
}

impl Script {
    pub fn compile(source: &str) -> Result<Script, ScriptError> {
        let deadline = Arc::new(Mutex::new(Instant::now()));
        let calls = Arc::new(Mutex::new(None));
        let engine = build_engine(Arc::clone(&deadline), Arc::clone(&calls));
        let ast = engine.compile(source).map_err(parse_error)?;
        Ok(Script {
            engine,
            ast,
            deadline,
            calls,
            gate: Mutex::new(()),
        })
    }

    pub fn run(&self, clip: ScriptClip) -> Result<Outcome, ScriptError> {
        self.run_with(clip, None)
    }

    pub fn run_with(
        &self,
        clip: ScriptClip,
        runner: Option<Runner<'_>>,
    ) -> Result<Outcome, ScriptError> {
        if clip.is_too_large() {
            return Err(ScriptError {
                message: "clip is too large for scripts".to_owned(),
                line: None,
            });
        }
        let _turn = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        match runner {
            Some(runner) => self.execute_with(clip, runner),
            None => self.execute(clip),
        }
    }

    // The engine only takes functions that own what they use, and the runner is
    // borrowed. So the script gets a thread, and its calls are answered here.
    fn execute_with(&self, clip: ScriptClip, runner: Runner<'_>) -> Result<Outcome, ScriptError> {
        let (ask, asked) = mpsc::channel::<(String, String)>();
        let (reply, answer) = mpsc::channel();
        *lock(&self.calls) = Some(Calls {
            ask,
            answer,
            waited: Duration::ZERO,
        });
        let end = EndCalls(&self.calls);
        thread::scope(move |scope| {
            let script = thread::Builder::new()
                .stack_size(STACK)
                .spawn_scoped(scope, move || {
                    let _end = end;
                    self.execute(clip)
                })
                .map_err(|e| ScriptError {
                    message: format!("the script could not be started: {e}"),
                    line: None,
                })?;
            for (name, text) in asked {
                if reply.send(runner(&name, &text)).is_err() {
                    break;
                }
            }
            script
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }

    fn execute(&self, clip: ScriptClip) -> Result<Outcome, ScriptError> {
        *lock(&self.deadline) = Instant::now() + TIME_LIMIT;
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

/// Drops the sender when the script ends, which ends the loop that answers it.
struct EndCalls<'a>(&'a Mutex<Option<Calls>>);

impl Drop for EndCalls<'_> {
    fn drop(&mut self) {
        *lock(self.0) = None;
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn build_engine(deadline: Arc<Mutex<Instant>>, calls: Arc<Mutex<Option<Calls>>>) -> Engine {
    // Without the packages for the language itself, whose `sleep` blocks the thread and whose
    // `parse_json` runs what it reads, and without those for bits and bytes.
    let mut engine = Engine::new_raw();
    for package in [
        ArithmeticPackage::new().as_shared_module(),
        LogicPackage::new().as_shared_module(),
        BasicMathPackage::new().as_shared_module(),
        BasicStringPackage::new().as_shared_module(),
        MoreStringPackage::new().as_shared_module(),
        BasicArrayPackage::new().as_shared_module(),
        BasicMapPackage::new().as_shared_module(),
        BasicIteratorPackage::new().as_shared_module(),
        BasicFnPackage::new().as_shared_module(),
    ] {
        engine.register_global_module(package);
    }
    engine.disable_symbol("eval");
    // What a function pointer holds counts towards no limit.
    engine.disable_symbol("curry");
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_string_size(MAX_STRING_BYTES);
    engine.set_max_array_size(MAX_ITEMS);
    engine.set_max_map_size(MAX_ITEMS);
    engine.set_max_call_levels(MAX_CALL_DEPTH);
    engine.set_max_expr_depths(64, MAX_CALL_DEPTH);
    let replace_deadline = Arc::clone(&deadline);
    let run_deadline = Arc::clone(&deadline);
    let sort_deadline = Arc::clone(&deadline);
    let order_deadline = Arc::clone(&deadline);
    engine.on_progress(move |_ops| {
        let limit = *lock(&deadline);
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
        c.title = from_dynamic(v)?.map(|title| start_of(title, MAX_TITLE_CHARS));
        Ok(())
    });
    engine.register_set("group", |c: &mut ScriptClip, v: Dynamic| {
        c.group = from_dynamic(v)?.map(|group| start_of(group, MAX_GROUP_CHARS));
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
    engine.register_fn("pad", pad);
    engine.register_fn("to_chars", |text: &str| pieces(text.chars()));
    engine.register_fn("split", |text: &str| pieces(text.split_whitespace()));
    engine.register_fn("split", |text: &str, at: &str| pieces(text.split(at)));
    engine.register_fn("split", |text: &str, at: char| pieces(text.split(at)));
    engine.register_fn("split", |text: &str, at: &str, most: INT| {
        pieces(text.splitn(usize::try_from(most).unwrap_or(1).max(1), at))
    });
    engine.register_fn("split", |text: &str, at: char, most: INT| {
        pieces(text.splitn(usize::try_from(most).unwrap_or(1).max(1), at))
    });
    engine.register_fn("sort", move |list: &mut Array| {
        sort(list, &sort_deadline, order_of)
    });
    engine.register_fn(
        "sort",
        move |context: NativeCallContext, list: &mut Array, function: FnPtr| {
            sort(list, &order_deadline, |a, b| {
                order_in(&function.call_raw(&context, None, [a.clone(), b.clone()])?)
            })
        },
    );
    take_out(&mut engine);
    engine.register_fn("run", move |name: &str, text: &str| {
        run_program(name, text, &run_deadline, &calls)
    });
    engine
}

/// Rhai's own functions that can end the program or never end, or that make the whole result before
/// anything looks at its size. A package cannot leave one out, so none of them is found here.
fn take_out(engine: &mut Engine) {
    fn not_found(name: &str) -> Result<(), Box<EvalAltResult>> {
        Err(EvalAltResult::ErrorFunctionNotFound(name.to_owned(), Position::NONE).into())
    }
    for name in ["sort_by", "order", "order_by", "dedup"] {
        engine.register_fn(name, move |_: &mut Array, _: FnPtr| not_found(name));
    }
    for name in ["sort_desc", "order", "order_desc"] {
        engine.register_fn(name, move |_: &mut Array| not_found(name));
    }
    for name in ["sort", "dedup"] {
        engine.register_fn(name, move |_: &mut Array, _: &str| not_found(name));
    }
    engine.register_fn("pad", |_: &mut Array, _: INT, _: Dynamic| not_found("pad"));
    let name = "replace";
    engine.register_fn(name, move |_: &str, _: char, _: &str| not_found(name));
    engine.register_fn(name, move |_: &str, _: &str, _: char| not_found(name));
    engine.register_fn(name, move |_: &str, _: char, _: char| not_found(name));
    let name = "split_rev";
    engine.register_fn(name, move |_: &str, _: &str| not_found(name));
    engine.register_fn(name, move |_: &str, _: char| not_found(name));
    engine.register_fn(name, move |_: &str, _: &str, _: INT| not_found(name));
    engine.register_fn(name, move |_: &str, _: char, _: INT| not_found(name));
}

/// One more than fits in a list is enough for the engine to refuse it.
fn pieces<T: Into<Dynamic>>(pieces: impl Iterator<Item = T>) -> Array {
    pieces.map(Into::into).take(MAX_ITEMS + 1).collect()
}

/// Rhai's own never ends if there is nothing to add.
fn pad(text: &mut ImmutableString, len: INT, with: &str) -> Result<(), Box<EvalAltResult>> {
    let len = usize::try_from(len).unwrap_or(0);
    if len > MAX_STRING_BYTES {
        return Err(script_failure("result is too long"));
    }
    let missing = len.saturating_sub(text.chars().count());
    *text += with.chars().cycle().take(missing).collect::<String>();
    Ok(())
}

/// A merge sort. Rust's own sorting panics if an order contradicts itself, and a panic ends the program.
fn sort(
    list: &mut Array,
    deadline: &Mutex<Instant>,
    order: impl Fn(&Dynamic, &Dynamic) -> Result<Ordering, Box<EvalAltResult>>,
) -> Result<(), Box<EvalAltResult>> {
    let mut places: Vec<usize> = (0..list.len()).collect();
    let mut width = 1;
    while width < places.len() {
        let mut merged = Vec::with_capacity(places.len());
        for both in places.chunks(2 * width) {
            let (mut left, mut right) = both.split_at(width.min(both.len()));
            while let ([first, left_rest @ ..], [second, right_rest @ ..]) = (left, right) {
                check_time(deadline)?;
                if order(&list[*first], &list[*second])?.is_gt() {
                    merged.push(*second);
                    right = right_rest;
                } else {
                    merged.push(*first);
                    left = left_rest;
                }
            }
            merged.extend(left.iter().chain(right));
        }
        places = merged;
        width *= 2;
    }
    let sorted = places.into_iter().map(|at| std::mem::take(&mut list[at]));
    *list = sorted.collect::<Vec<_>>();
    Ok(())
}

/// NaN comes last.
fn order_of(a: &Dynamic, b: &Dynamic) -> Result<Ordering, Box<EvalAltResult>> {
    if let (Ok(a), Ok(b)) = (a.as_int(), b.as_int()) {
        return Ok(a.cmp(&b));
    }
    if let (Ok(a), Ok(b)) = (a.as_float(), b.as_float()) {
        return Ok(a
            .partial_cmp(&b)
            .unwrap_or_else(|| a.is_nan().cmp(&b.is_nan())));
    }
    if let (Ok(a), Ok(b)) = (a.as_immutable_string_ref(), b.as_immutable_string_ref()) {
        return Ok(a.as_str().cmp(b.as_str()));
    }
    if let (Ok(a), Ok(b)) = (a.as_char(), b.as_char()) {
        return Ok(a.cmp(&b));
    }
    Err(wrong_type("entries of one type that has an order", b))
}

/// What a function for `sort` says about two entries: below, at or above 0, or whether they stand right.
fn order_in(answer: &Dynamic) -> Result<Ordering, Box<EvalAltResult>> {
    if let Ok(number) = answer.as_int() {
        return Ok(number.cmp(&0));
    }
    if let Ok(number) = answer.as_float() {
        return Ok(number.partial_cmp(&0.0).unwrap_or(Ordering::Equal));
    }
    match answer.as_bool() {
        Ok(true) => Ok(Ordering::Less),
        Ok(false) => Ok(Ordering::Greater),
        Err(_) => Err(wrong_type("number or bool", answer)),
    }
}

fn check_time(deadline: &Mutex<Instant>) -> Result<(), Box<EvalAltResult>> {
    if Instant::now() < *lock(deadline) {
        return Ok(());
    }
    Err(EvalAltResult::ErrorTerminated(Dynamic::from(TIMEOUT_TOKEN), Position::NONE).into())
}

fn start_of(mut text: String, most_chars: usize) -> String {
    if let Some((end, _)) = text.char_indices().nth(most_chars) {
        text.truncate(end);
    }
    text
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
    if !value.is_string() {
        return Err(wrong_type("string", &value));
    }
    Ok(value.into_string().ok())
}

fn wrong_type(expected: &str, found: &Dynamic) -> Box<EvalAltResult> {
    let found = found.type_name().to_owned();
    EvalAltResult::ErrorMismatchDataType(expected.to_owned(), found, Position::NONE).into()
}

fn script_failure(message: impl Into<String>) -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(Dynamic::from(message.into()), Position::NONE).into()
}

fn run_program(
    name: &str,
    text: &str,
    deadline: &Mutex<Instant>,
    calls: &Mutex<Option<Calls>>,
) -> Result<String, Box<EvalAltResult>> {
    let mut calls = lock(calls);
    let Some(calls) = calls.as_mut() else {
        return Err(script_failure("scripts may not start programs"));
    };
    if calls.waited >= PROGRAMS_LIMIT {
        return Err(script_failure(format!(
            "programs took more than {} seconds in total",
            PROGRAMS_LIMIT.as_secs()
        )));
    }
    let start = Instant::now();
    let asked = calls.ask.send((name.to_owned(), text.to_owned()));
    let answer = asked.ok().and_then(|()| calls.answer.recv().ok());
    let took = start.elapsed();
    calls.waited += took;
    *lock(deadline) += took;
    match answer {
        Some(Ok(text)) if text.len() > MAX_STRING_BYTES => {
            Err(script_failure("the program's answer is too long"))
        }
        Some(answer) => answer.map_err(script_failure),
        None => Err(script_failure("the program gave no answer")),
    }
}

fn build_regex(text: &str, pattern: &str) -> Result<regex::Regex, Box<EvalAltResult>> {
    if pattern.len() > REGEX_MAX_PATTERN {
        return Err(script_failure("pattern is too long"));
    }
    if text.len() > REGEX_MAX_HAYSTACK {
        return Err(script_failure("text is too long for a pattern search"));
    }
    RegexBuilder::new(pattern)
        .size_limit(REGEX_MAX_PROGRAM)
        .dfa_size_limit(REGEX_MAX_PROGRAM)
        .build()
        .map_err(|e| script_failure(format!("bad pattern: {e}")))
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
        return Err(script_failure("replacement is too long"));
    }
    let re = build_regex(text, pattern)?;
    if re.captures_len() > REGEX_MAX_GROUPS + 1 {
        return Err(script_failure("pattern has too many groups"));
    }
    let mut out = String::new();
    let mut last = 0;
    for caps in re.captures_iter(text) {
        let Some(whole) = caps.get(0) else { continue };
        check_time(deadline)?;
        out.push_str(&text[last..whole.start()]);
        caps.expand(with, &mut out);
        last = whole.end();
        if out.len() > MAX_STRING_BYTES {
            return Err(script_failure("result is too long"));
        }
    }
    out.push_str(&text[last..]);
    if out.len() > MAX_STRING_BYTES {
        return Err(script_failure("result is too long"));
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
mod every_function;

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
        // On a busy computer the time is up first.
        let limits = ["limit of 1000000 operations", "time limit"];
        assert!(limits.iter().any(|l| e.message.starts_with(l)), "{e}");
    }

    #[test]
    fn slow_script_hits_the_time_limit() {
        let e = run_text(
            "loop { matches(clip.text, \"(a|aa|aaa|aaaa){1,10}b\"); }",
            "a".repeat(REGEX_MAX_HAYSTACK),
        )
        .unwrap_err();
        assert!(e.message.starts_with("time limit"), "{e}");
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
    fn no_function_runs_text_or_waits() {
        let text = r#"{"a": run("tidy", "chosen by the clip"), "b": sleep(3)}"#;
        for script in [
            "parse_json(clip.text);",
            "clip.text.parse_json();",
            "Fn(\"parse\" + \"_json\").call(clip.text);",
            "call(Fn(\"parse\" + \"_json\"), clip.text);",
            "eval(clip.text);",
            "Fn(\"ev\" + \"al\").call(clip.text);",
            "call(Fn(\"ev\" + \"al\"), clip.text);",
            "[clip.text].map(Fn(\"ev\" + \"al\"));",
            "sleep(3);",
            "sleep(1e300);",
            "Fn(\"sle\" + \"ep\").call(3);",
            "call(Fn(\"sle\" + \"ep\"), 1e300);",
            "[3].map(Fn(\"sle\" + \"ep\"));",
        ] {
            let start = Instant::now();
            let e = Script::compile(script)
                .and_then(|s| s.run_with(clip(text), Some(&|_, _| panic!("{script} ran it"))))
                .expect_err(script);
            assert!(start.elapsed() < Duration::from_secs(2), "{script}");
            let is_unknown = e.message.starts_with("Function not found");
            assert!(is_unknown || e.message.contains("'eval'"), "{script}: {e}");
        }
    }

    /// Everything that a script can call or read, besides `Fn`, `call`, `print`, `debug`, `type_of`,
    /// `is_def_fn` and `is_def_var`. If an update of Rhai brings more, look at it before it goes in
    /// here: nothing may run text, wait, or reach anything outside the script.
    const VISIBLE: &str = "\
        ! != % & * ** + += - / < << <= == > >= >> E PI ^ abs acos acosh all append asin asinh atan
        atanh bits bytes ceiling chars chop clear contains cos cosh crop debug dedup drain end
        ends_with exp extract fill_with filter find find_map floor for_each fraction get get$app
        get$bits get$bytes get$ceiling get$chars get$end get$floor get$fraction get$group get$int
        get$is_anonymous get$is_empty get$is_even get$is_exclusive get$is_finite get$is_inclusive
        get$is_infinite get$is_nan get$is_odd get$is_zero get$len get$name get$round get$start
        get$text get$title hypot index_of insert int is_anonymous is_empty is_even is_exclusive
        is_finite is_inclusive is_infinite is_nan is_odd is_zero keys len ln log make_lower
        make_upper map matches max min mixin name order order_by order_desc pad parse_float
        parse_int pop print push range reduce reduce_rev remove replace retain reverse round run set
        set$group set$text set$title shift sign sin sinh skip some sort sort_by sort_desc splice
        split split_rev sqrt start starts_with sub_string tan tanh to_binary to_blob to_chars
        to_debug to_degrees to_float to_hex to_int to_json to_lower to_octal to_radians to_string
        to_upper trim truncate values zip |";

    #[test]
    fn a_script_sees_only_the_functions_that_were_looked_at() {
        let engine = Script::compile("").unwrap().engine;
        let signatures = engine.gen_fn_signatures(true);
        let mut names: Vec<&str> = signatures
            .iter()
            .filter_map(|signature| signature.split('(').next())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names, VISIBLE.split_whitespace().collect::<Vec<_>>());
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
    fn a_long_title_or_group_is_cut() {
        let long = "\u{e4}".repeat(MAX_TITLE_CHARS + 1);
        let given = ScriptClip {
            title: Some(long.clone()),
            text: Some(long.clone()),
            ..ScriptClip::default()
        };
        // One that the person gave stays as it is.
        let keep = Script::compile("clip.group = clip.text;").unwrap();
        let Outcome::Keep(kept) = keep.run(given.clone()).unwrap() else {
            panic!("skipped");
        };
        assert_eq!(kept.title, given.title);
        assert_eq!(kept.group, Some("\u{e4}".repeat(MAX_GROUP_CHARS)));
        let cut = Script::compile("clip.title = clip.text;").unwrap();
        let Outcome::Keep(cut) = cut.run(given).unwrap() else {
            panic!("skipped");
        };
        assert_eq!(cut.title, Some("\u{e4}".repeat(MAX_TITLE_CHARS)));
        assert_eq!(cut.text, Some(long));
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

    fn run_programs(script: &str, input: ScriptClip, runner: Runner<'_>) -> ScriptClip {
        match Script::compile(script).and_then(|s| s.run_with(input, Some(runner))) {
            Ok(Outcome::Keep(c)) => c,
            other => panic!("expected a kept clip, got {other:?}"),
        }
    }

    fn program_failure(script: &str, runner: Runner<'_>) -> ScriptError {
        Script::compile(script)
            .and_then(|s| s.run_with(clip("a"), Some(runner)))
            .expect_err(script)
    }

    #[test]
    fn run_is_refused_without_a_runner() {
        let script = Script::compile("let a = 1;\nclip.text = run(\"upper\", \"a\");").unwrap();
        let upper = |_: &str, text: &str| Ok(text.to_uppercase());
        assert!(script.run_with(clip("a"), Some(&upper)).is_ok());
        // A runner is good for one run only.
        for refused in [script.run(clip("a")), script.run_with(clip("a"), None)] {
            let e = refused.unwrap_err();
            assert!(e.message.contains("scripts may not start programs"), "{e}");
            assert_eq!(e.line, Some(2));
        }
    }

    #[test]
    fn runner_gets_name_and_text() {
        let asked = std::cell::RefCell::new(Vec::new());
        let c = run_programs(
            "clip.text = run(\"one\", clip.text) + run(\"two\", \"b\");",
            clip("a"),
            &|name, text| {
                asked.borrow_mut().push(format!("{name}:{text}"));
                Ok(format!("<{text}>"))
            },
        );
        assert_eq!(c.text.as_deref(), Some("<a><b>"));
        assert_eq!(asked.into_inner(), ["one:a", "two:b"]);
    }

    #[test]
    fn failed_program_is_an_error_a_script_can_catch() {
        let fails: Runner<'_> = &|_, _| Err("exit code 3".to_owned());
        let e = program_failure("let a = 1;\nrun(\"x\", \"\");", fails);
        assert!(e.message.contains("exit code 3"), "{e}");
        assert_eq!(e.line, Some(2));
        let c = run_programs(
            "try { run(\"x\", \"\"); } catch { clip.title = \"failed\"; }",
            clip("a"),
            fails,
        );
        assert_eq!(c.title.as_deref(), Some("failed"));
    }

    #[test]
    fn waiting_does_not_use_up_the_script_time() {
        let slow: Runner<'_> = &|_, text| {
            std::thread::sleep(TIME_LIMIT * 2);
            Ok(text.to_owned())
        };
        let c = run_programs("clip.text = run(\"x\", \"b\");", clip("a"), slow);
        assert_eq!(c.text.as_deref(), Some("b"));

        let e = program_failure(
            "run(\"x\", \"\"); let a = \"a\"; for i in 0..16 { a += a; } \
             loop { matches(a, \"(a|aa|aaa|aaaa){1,10}b\"); }",
            slow,
        );
        assert!(e.message.starts_with("time limit"), "{e}");
    }

    #[test]
    fn script_cannot_wait_without_end() {
        let start = Instant::now();
        let e = program_failure("loop { run(\"x\", \"\"); }", &|_, _| {
            std::thread::sleep(Duration::from_millis(500));
            Ok(String::new())
        });
        assert!(e.message.contains("5 seconds in total"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn answer_of_a_program_is_bounded() {
        let long = |len: usize| move |_: &str, _: &str| Ok("a".repeat(len));
        let script = "clip.text = run(\"x\", \"\");";
        let c = run_programs(script, clip("a"), &long(MAX_STRING_BYTES));
        assert_eq!(c.text.map(|t| t.len()), Some(MAX_STRING_BYTES));
        let e = program_failure(script, &long(MAX_STRING_BYTES + 1));
        assert!(e.message.contains("answer is too long"), "{e}");
    }

    #[test]
    fn lists_in_lists_fit_on_the_stack() {
        let list = format!("{}a{}", "[".repeat(12), "]".repeat(12));
        let script = format!(
            "let a = 1; for i in 0..100 {{ a = {list}; }} if a == a {{ clip.text = `${{a}}`; }}"
        );
        let c = run_programs(&script, clip("a"), &|_, _| Err(String::new()));
        assert_eq!(c.text.map(|text| text.len()), Some(2401));
    }

    #[test]
    fn function_pointers_cannot_be_put_into_each_other() {
        for script in [
            "curry(Fn(\"x\"), 1);",
            "Fn(\"x\").curry(1);",
            "Fn(\"cur\" + \"ry\").call(Fn(\"x\"), 1);",
            "[Fn(\"x\")].map(Fn(\"cur\" + \"ry\"));",
        ] {
            failure(script, clip("a"));
        }
    }

    fn sorted(list: &str, sort: &str) -> String {
        let script = format!("let l = {list}; l.{sort}; clip.text = `${{l}}`;");
        kept(&script, clip("a")).text.unwrap()
    }

    #[test]
    fn a_list_is_sorted_even_if_its_order_contradicts_itself() {
        // Rust's own sorting panics at most of these, and that would end the program.
        let list: Vec<_> = (1..=300).map(|i| (i * 7919 % 1009).to_string()).collect();
        let list = format!("[{}]", list.join(", "));
        for answer in [
            "a < b",
            "a != b",
            "true",
            "false",
            "1",
            "-1",
            "(a * 7 + b * 3) % 5 - 2",
            "if (a + b) % 3 == 0 { 0.0 / 0.0 } else { 1.5 - (a * b) % 4 }",
        ] {
            let twice = sorted(&list, &format!("sort(|a, b| {answer}); l.sort()"));
            assert_eq!(twice, sorted(&list, "sort()"), "{answer}");
        }
    }

    #[test]
    fn a_list_is_sorted_by_its_values_or_by_a_function() {
        for (list, sort, expected) in [
            ("[3, 1, -2, 1]", "sort()", "[-2, 1, 1, 3]"),
            ("[]", "sort()", "[]"),
            ("[\"b\", \"B\", \"a\"]", "sort()", r#"["B", "a", "b"]"#),
            ("['b', 'a']", "sort()", "[a, b]"),
            (
                "[2.5, 0.0 / 0.0, 1.0, -(0.0 / 0.0), -1.0]",
                "sort(); l.truncate(3)",
                "[-1.0, 1.0, 2.5]",
            ),
            ("[3, 1, 2]", "sort(|a, b| b - a)", "[3, 2, 1]"),
            ("[0.3, 0.1, 0.2]", "sort(|a, b| a - b)", "[0.1, 0.2, 0.3]"),
            ("[3, 1, 2]", "sort(|a, b| a <= b)", "[1, 2, 3]"),
            // What is equal stays as it was.
            (
                "[\"bb\", \"a\", \"aa\", \"b\"]",
                "sort(|a, b| a.len - b.len)",
                r#"["a", "b", "bb", "aa"]"#,
            ),
        ] {
            assert_eq!(sorted(list, sort), expected, "{list} {sort}");
        }
    }

    #[test]
    fn a_failed_sort_leaves_the_list_and_says_why() {
        for (sort, why) in [
            ("sort()", "Data type incorrect"),
            ("sort(|a, b| ())", "Data type incorrect"),
            ("sort(|a, b| parse_int(a) - b)", "Function not found"),
            ("sort(\"max\")", "Function not found: sort"),
        ] {
            let script = format!(
                "let l = [2, \"total\", 1];\ntry {{ l.{sort}; }} catch {{ }}\n\
                 if l.len != 3 || l[1] != \"total\" {{ throw \"changed\"; }}\nl.{sort};"
            );
            let e = failure(&script, clip("a"));
            assert_eq!(e.line, Some(4), "{sort}: {e}");
            assert!(e.message.contains(why), "{sort}: {e}");
        }
    }

    #[test]
    fn texts_are_split_and_filled_up() {
        for (change, expected) in [
            ("split()", r#"["k:", "a:", "b"]"#),
            ("split(\": \")", r#"["k", " a", "b"]"#),
            ("split(\": \", 2)", r#"["k", " a: b"]"#),
            ("split(':')", r#"["k", "  a", " b"]"#),
            ("split(':', 0)", r#"["k:  a: b"]"#),
            ("to_chars().len", "8"),
        ] {
            let c = kept(
                &format!("clip.text = `${{clip.text.{change}}}`;"),
                clip("k:  a: b"),
            );
            assert_eq!(c.text.as_deref(), Some(expected), "{change}");
        }
        for (fill, expected) in [
            ("pad(6, \"xy\")", "axyxyx"),
            ("pad(3, 'x')", "axx"),
            ("pad(3, \"\")", "a"),
            ("pad(-1, \"x\")", "a"),
        ] {
            let c = kept(
                &format!("let t = clip.text; t.{fill}; clip.text = t;"),
                clip("a"),
            );
            assert_eq!(c.text.as_deref(), Some(expected), "{fill}");
        }
        let lines = "\n".repeat(MAX_ITEMS);
        let e = failure("clip.text.split(\"\\n\");", clip(&lines));
        assert!(e.message.starts_with("Size of array"), "{e}");
    }

    #[test]
    fn panic_in_the_runner_does_not_hang() {
        let script = Script::compile("run(\"x\", \"\");").unwrap();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            script.run_with(clip("a"), Some(&|_, _| panic!("on purpose")))
        }));
        assert!(panicked.is_err());
        assert!(script.run(clip("a")).is_err());
    }
}

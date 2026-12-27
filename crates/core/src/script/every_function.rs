//! Between two steps of a script the engine looks at the time and at how large everything is. Nothing
//! looks while one function is at work, so each has to be harmless with whatever a script can give it.
//!
//! The release ends on a panic, and only this shows it that way, with the largest values:
//! `RUSTC_BOOTSTRAP=1 cargo test --release -Zpanic-abort-tests -p hoardling-core --lib every_function`

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use super::*;

// With the largest values a test build needs minutes.
const SHARE: usize = if cfg!(debug_assertions) { 8 } else { 1 };
const TEXT: usize = MAX_STRING_BYTES / SHARE;
const ITEMS: usize = 100_000 / SHARE;
const MOST_MEMORY: isize = (64 << 20) / SHARE as isize;

thread_local! {
    static HELD: Cell<(isize, isize)> = const { Cell::new((0, 0)) };
}

/// Counts what each thread holds, and the most it held.
struct Counting;

fn count(change: isize) {
    // A thread that ends has no place to count in any more.
    let _ = HELD.try_with(|held| {
        let (now, most) = held.get();
        held.set((now + change, most.max(now + change)));
    });
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, start: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        unsafe { System.dealloc(start, layout) }
    }

    unsafe fn realloc(&self, start: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // Both can be there for a moment.
        count(size as isize);
        let moved = unsafe { System.realloc(start, layout, size) };
        count(-(layout.size() as isize));
        moved
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

struct Value {
    kind: &'static str,
    label: &'static str,
    value: Dynamic,
}

/// What is hard on a function, under the name that the engine gives its type.
fn hard_values() -> Vec<Value> {
    let text = |text: &str| Dynamic::from(text.to_owned());
    let long = |of: &str| text(&of.repeat(TEXT / of.len()));
    let mixed = |i: usize| match i % 6 {
        0 => Dynamic::from(i as INT),
        1 => Dynamic::from(f64::NAN),
        2 => text("total"),
        3 => Dynamic::from('\u{5d0}'),
        4 => Dynamic::UNIT,
        _ => Dynamic::from(vec![Dynamic::TRUE]),
    };
    let nested = (0..2_000).fold(Dynamic::UNIT, |inner, _| Dynamic::from(vec![inner]));
    let map: rhai::Map = [("text".into(), long("x")), ("none".into(), Dynamic::UNIT)].into();
    let function = |name: &str| Dynamic::from(FnPtr::new(name).unwrap());
    let all = INT::MIN..INT::MAX;
    [
        ("string", "empty", text("")),
        ("string", "one letter", text("x")),
        ("string", "long", long("x")),
        ("string", "long, of words", long("x \n")),
        (
            "string",
            "Hebrew with a zero sign",
            text("\u{5e9}\u{5dc}\0\u{5d5}\u{5dd}"),
        ),
        ("char", "x", Dynamic::from('x')),
        ("char", "zero sign", Dynamic::from('\0')),
        ("i64", "0", Dynamic::from(0 as INT)),
        ("i64", "-1", Dynamic::from(-1 as INT)),
        (
            "i64",
            "as many as a list may hold",
            Dynamic::from(MAX_ITEMS as INT),
        ),
        ("i64", "largest", Dynamic::from(INT::MAX)),
        ("i64", "smallest", Dynamic::from(INT::MIN)),
        ("f64", "NaN", Dynamic::from(f64::NAN)),
        ("f64", "infinity", Dynamic::from(f64::INFINITY)),
        ("bool", "true", Dynamic::TRUE),
        ("()", "nothing", Dynamic::UNIT),
        ("array", "empty", Dynamic::from(Array::new())),
        (
            "array",
            "long",
            Dynamic::from((0..ITEMS).map(mixed).collect::<Array>()),
        ),
        ("array", "2,000 deep", nested),
        ("map", "with a long text", Dynamic::from(map)),
        ("blob", "long", Dynamic::from(vec![255_u8; ITEMS])),
        ("Fn", "of the script", function("own")),
        ("Fn", "with a long name", function(&"x".repeat(TEXT))),
        ("range", "of all numbers", Dynamic::from(all.clone())),
        (
            "range=",
            "of all numbers",
            Dynamic::from(all.start..=all.end),
        ),
        ("Clip", "of a script", Dynamic::from(ScriptClip::default())),
    ]
    .map(|(kind, label, value)| Value { kind, label, value })
    .into()
}

/// What the language itself does with any value.
const BUILT_IN: [&str; 28] = [
    "a + b",
    "a - b",
    "a * b",
    "a / b",
    "a % b",
    "a ** b",
    "a << b",
    "a >> b",
    "a | b",
    "a == b",
    "a < b",
    "a && b",
    "a ?? b",
    "a += b",
    "a *= b",
    "a in b",
    "a..b",
    "a..=b",
    "a[b]",
    "a[b] = c",
    "a.none",
    "a.call(b)",
    "call(a, b)",
    "Fn(a)",
    "is_def_fn(a, b)",
    "type_of(a)",
    "`${a}`",
    "for one in a { }",
];

/// How a script calls the function with this signature, and the types that it takes. None if a script
/// cannot make a value of such a type.
fn call_of(signature: &str) -> Option<(String, Vec<String>)> {
    let (name, rest) = signature.split_once('(').unwrap();
    let answers = rest.rsplit_once(") -> ").map(|(taken, _)| taken);
    let kinds: Vec<String> = answers
        .or(rest.strip_suffix(')'))
        .unwrap()
        .split(", ")
        .filter(|one| !one.is_empty())
        .map(|one| one.rsplit(": ").next().unwrap_or(one).replace("&mut ", ""))
        .map(|kind| kind.replace("std::ops::Range<i64>", "range"))
        .collect();
    let other_numbers = [
        "i8",
        "i16",
        "i32",
        "i128",
        "u8",
        "u16",
        "u32",
        "u64",
        "u128",
        "f32",
        "std::ops::Range<",
    ];
    if kinds
        .iter()
        .any(|kind| other_numbers.iter().any(|other| kind.starts_with(other)))
    {
        return None;
    }
    let call = match (name.split_once('$'), kinds.len()) {
        (Some(("get", field)), _) => format!("a.{field}"),
        (Some((_, field)), _) => format!("a.{field} = b"),
        (None, count) if name.starts_with(char::is_alphabetic) => {
            format!("{name}({})", ["a", "b", "c", "d"][..count].join(", "))
        }
        (None, 1) => format!("{name}a"),
        _ => format!("a {name} b"),
    };
    Some((call, kinds))
}

enum Told {
    Begins(String),
    Ended(Duration, isize),
}

/// Runs the call with every value in every place, and tells what it does.
fn call_with_all(call: &str, kinds: &[String], values: &[Value], tell: &Sender<Told>) {
    let source = format!("fn own(a) {{ a }}\nfn own(a, b) {{ true }}\n{call};");
    let script = Script::compile(&source).unwrap();
    let fitting: Vec<Vec<&Value>> = kinds
        .iter()
        .map(|kind| {
            let any = kind.ends_with("Dynamic") || kind == "_";
            values
                .iter()
                .filter(|value| any || value.kind == kind)
                .collect()
        })
        .collect();
    let runs: usize = fitting.iter().map(Vec::len).product();
    assert!(runs > 0, "no value for {call} with {kinds:?}");
    // Not every way to put them together. The steps are primes, so every value gets to every place.
    let step = match runs {
        0..=100 => 1,
        101..=1_000 => 7,
        _ => 173,
    };
    for run in (0..runs).step_by(step) {
        let mut rest = run;
        let mut scope = Scope::new();
        let mut labels = Vec::new();
        for (name, fitting) in ["a", "b", "c", "d"].into_iter().zip(&fitting) {
            let one = fitting[rest % fitting.len()];
            rest /= fitting.len();
            labels.push(format!("{name}: {} {}", one.kind, one.label));
            scope.push_dynamic(name, one.value.clone());
        }
        tell.send(Told::Begins(labels.join(", "))).unwrap();
        let before = HELD.get().0;
        HELD.set((before, before));
        let start = Instant::now();
        *lock(&script.deadline) = start + TIME_LIMIT;
        let _ = script.engine.run_ast_with_scope(&mut scope, &script.ast);
        let took = start.elapsed();
        tell.send(Told::Ended(took, HELD.get().1 - before)).unwrap();
    }
}

#[test]
fn every_function_ends_in_time_without_a_panic_and_without_much_memory() {
    let engine = Script::compile("").unwrap().engine;
    let signatures = engine.gen_fn_signatures(true);
    let mut calls: Vec<_> = signatures.iter().filter_map(|one| call_of(one)).collect();
    calls.extend(BUILT_IN.map(|call| {
        let names = ["a", "b", "c"].into_iter().zip([1, 2, 3]);
        let is_there = |name: &str| {
            call.split(|c: char| !c.is_alphanumeric())
                .any(|word| word == name)
        };
        let count = names
            .filter(|(name, _)| is_there(name))
            .map(|(_, count)| count)
            .max();
        (call.to_owned(), vec!["Dynamic".to_owned(); count.unwrap()])
    }));
    let values = Arc::new(hard_values());
    let mut wrong = Vec::new();
    for (call, kinds) in calls {
        let (tell, told) = mpsc::channel();
        let (of, values) = (call.clone(), Arc::clone(&values));
        let run = move || call_with_all(&of, &kinds, &values, &tell);
        let thread = thread::Builder::new().stack_size(STACK).spawn(run).unwrap();
        let mut with = String::new();
        let end = loop {
            match told.recv_timeout(Duration::from_secs(20)) {
                Ok(Told::Begins(labels)) => with = labels,
                // The time is looked at after the function too, so it may be over then.
                Ok(Told::Ended(took, memory)) => {
                    if took > TIME_LIMIT + Duration::from_millis(500) || memory > MOST_MEMORY {
                        wrong.push(format!("{call}, {with}: {took:?}, {memory} bytes"));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break Some("does not end"),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break thread.join().is_err().then_some("panics");
                }
            }
        };
        wrong.extend(end.map(|end| format!("{call}, {with}: {end}")));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

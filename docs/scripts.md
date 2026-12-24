# Scripts

A script runs on a clip when it is copied or pasted. It is written in Rhai, a small
embedded language whose syntax resembles Rust and JavaScript. Scripts come from
settings and may have been copied from the internet, so they only ever see the one
clip they are given.

## The clip

The script has one variable, `clip`:

| field         | type            | writable |
|---------------|-----------------|----------|
| `clip.text`   | string or `()`  | yes      |
| `clip.title`  | string or `()`  | yes      |
| `clip.group`  | string or `()`  | yes      |
| `clip.app`    | string or `()`  | no       |

`()` means the value is absent, for example `clip.text` on an image. Assigning `()`
clears a field. Assigning any other type (a number, say) is an error that names the
line.

## Functions

- `skip()` drops the clip and stops the script.
- `matches(text, pattern)` is true when the regular expression matches anywhere in text.
- `replace(text, pattern, with)` replaces every match; `$1` style references work in `with`.

Patterns use the Rust `regex` syntax, which never backtracks. A pattern may be at most
1,000 bytes and must compile to a program of at most 64 KiB. The text searched may be at
most 64 KiB; longer text is an error, not a partial match. A `replace` text may be at most
1 KiB, and the result at most 4 MiB. Worst pattern found within these caps, on 64 KiB of
`a`, release build: 3.3 ms for `matches` (`(a|aa|aaa|aaaa){1,100}b`). `replace` is slower because it
needs capture groups, so a pattern may have at most 16 groups and the run is checked against
the 250 ms limit between matches. Worst `replace` found over about 80 hostile patterns,
including empty matches at every position and many groups: 61 ms for the whole call
(`(((((((((((((((a{1,100})))))))))))))))*x*`), release build.

The usual Rhai string, array, map and math functions are available. Not available:
`eval`, modules and `import`, files, network, processes, timers. `print` and `debug` do nothing.

## Limits

A run stops with an error, and the clip is saved unchanged, when it exceeds any of:

- 1,000,000 operations
- 250 ms of wall time
- strings of 4 MiB, arrays of 10,000 items
- function call depth of 32

A clip with any field over 4 MiB is not given to scripts: the run fails with an error and
the clip is kept as it was.

Maps have no item cap when filled with `m[key] = value`, because Rhai cannot enforce one on
that path. Their growth is bounded only by the operation and time limits: with distinct values of almost 4 MiB each the peak was about 30 MB.

Errors carry the line number of the failing statement.

## Examples

Drop clips copied from a password manager:

```rust
if clip.app == "KeePassXC.exe" || clip.app == "1Password.exe" {
    skip();
}
```

Strip tracking parameters from copied links and file them in a group:

```rust
if matches(clip.text, "^https?://\\S+$") {
    clip.text = replace(clip.text, "[?&]utm_[a-z]+=[^&]*", "");
    clip.group = "links";
}
```

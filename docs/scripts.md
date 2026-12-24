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

Patterns use the Rust `regex` syntax. A pattern may be at most 1,000 bytes, must compile
to a modest program, and the text searched may be at most 1 MiB. Otherwise the call fails
with an error.

The usual Rhai string, array, map and math functions are available. Not available:
`eval`, modules and `import`, files, network, processes, timers. `print` and `debug` do nothing.

## Limits

A run stops with an error, and the clip is saved unchanged, when it exceeds any of:

- 1,000,000 operations
- 250 ms of wall time
- strings of 16 MiB, arrays and maps of 10,000 items
- function call depth of 32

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

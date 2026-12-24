# Translating Hoardling

A translation is one plain text file, `crates/app/lang/<code>.toml`, where `<code>` is the
language code, such as `de` or `pl`. `de.toml` is the example to copy. The translations have
not been checked by native speakers.

English is not in these files. The names and descriptions of commands and settings are in
`crates/app/src/help.rs`, and every other sentence is in `crates/app/lang/en.toml`. Anything a
translation does not have is shown in English.

## The file

    [help.paste]
    label = "Einfügen"
    text = "Fügt die ausgewählten Clips ..."

`paste` is the id of the command or setting and never changes. `[area]` holds the headings of
the settings screen, and `[say]` the other sentences.

- Keep names in braces, such as `{name}` or `{count}`, exactly as they are. You may move them.
- Do not translate what people type: `kind:image`, `since:3d`, `is:kept`, `in:`, `app:`,
  `hoardling show` and the other commands. The command line entries have no `label` for this
  reason.
- Where a text names another command, use the name you gave that command.
- In a double-quoted value, write a backslash as `\\` and a double quote as `\"`.

## Plural forms

    [say.clips]
    one = "{count} Clip"
    other = "{count} Clips"

Which forms a language needs comes from the
[Unicode plural rules](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html).
English and German have `one` and `other`, Polish has `one`, `few` and `many`, and Arabic has
`zero`, `one`, `two`, `few`, `many` and `other`. Only `zero`, `one` and `two` may leave out
`{count}`.

## Adding a language

1. Make `crates/app/lang/<code>.toml`. It can start empty.
2. Add one line for it to `LANGUAGES` in `crates/app/src/lang.rs`.
3. For a language other than English, German, Polish or Arabic, add its plural rule to
   `plural` in the same file.
4. Run the check and translate what it lists. Each missing line shows the English text.

## The check

    cargo test -p hoardling --lib lang:: -- --nocapture

It fails for a key that nothing uses, a lost or misspelt name in braces and a file that is not
valid. It lists missing texts without failing. Before a release, make missing texts fail too:

    HOARDLING_LANG_COMPLETE=1 cargo test -p hoardling --lib lang::

The check does not notice that an English text changed after it was translated.

# Translating Hoardling

## What can be translated today

The names and descriptions of the commands and settings, the windows, the menu in the tray and
the notices. A new language shows at once. Some reasons for a failure are still in English, among
them those of the programs that scripts start and a key combination that cannot be read. So is
whatever stops Hoardling before it has read the settings. The log, the answers of the command
line, and what the system or another program reports stay as they are. The translations have not
been checked by native speakers.

## For translators

You need no programming and no tools beyond a text editor.

1. Take a copy of
   [`de.toml`](../crates/app/lang/de.toml), the German file.
2. Name the copy after your language code, such as `fr.toml` or `pt.toml`.
3. Save it as UTF-8.
4. Replace the German texts between the quotes with yours. The English texts are in
   [`help.rs`](../crates/app/src/help.rs) and [`en.toml`](../crates/app/lang/en.toml). For
   `[help.paste]`, search `help.rs` for `"paste"`: the two texts after it are the label and
   the description. The names of the areas stand near the top.
5. Open an issue and attach the file.

In the file:

    [help.paste]
    label = "Einfügen"
    text = "Fügt die ausgewählten Clips ..."

- Change only what is between the quotes. The lines in square brackets and the words before
  `=` stay as they are.
- Keep names in braces, such as `{count}`, exactly as they are. You may move them.
- Do not translate what people type: `kind:image`, `since:3d`, `is:kept`, `in:`, `app:`,
  `hoardling show` and the other commands. The command line entries have no `label` for this
  reason.
- Where a text names another command, use the name you gave that command.
- The first word after `say` names the screen or the part of the program, such as
  `[say.rules]` or `[say.sync.pair]`.
- `[say.choice.open-at]` holds the values of the setting `open-at` as the screen lists them, and
  so on. `[say.choice.every]` holds how often backups are made. `[say.part]` holds the names of
  the fields of a setting with several of them, and `[say.note]` the short remarks under a
  setting.
- Where a note names a setting in quotes, use the name you gave that setting.
- Write a backslash as `\\` and a double quote as `\"`.
- `[english]`, at the end, has the English words before the `=` and yours after it. Where `{}`
  stands, Hoardling puts a value. Keep each `{}`, and keep their order.
- Some headings, such as `[say.clips]`, hold one line for each plural form: `one` for one clip
  and `other` for several. If your language has more forms, say so in the issue.

## For the maintainer

### Adding a language

1. Put the file in `crates/app/lang/<code>.toml`.
2. Add an entry for it to `LANGUAGES` in `crates/app/src/lang.rs`, with the name the language
   has for itself, such as `Français`, and one to `FILES` in the tests of that file.
3. For a language other than English or German, add its plural rule to `plural` in the same
   file, from the
   [Unicode plural rules](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html).
   A form that stands for more than one number must not leave out `{count}`; the check allows
   that for `zero`, `one` and `two`, so change it if your rule needs that.
4. Look at `[say.write]`, which says how numbers and times are written. `months` has to have
   twelve parts with spaces between them.
5. Run the check.

### The check

    cargo test -p hoardling --lib lang:: -- --nocapture

It fails for a missing text, a key that nothing uses, a value that is not text in quotes, a lost
or misspelt name in braces and a file that is not valid. It lists missing texts in the
form the file uses, with the English text. Put them at the end of the file. If a heading in
square brackets is already in the file, put the lines under that one, because a heading may
stand only once. Replace the English before you save, because the check would count it as
translated.

Words that a window file marks with `@tr` go into `[english]`; `tests/german.rs` fails for one
that German lacks. The build turns this table into the catalogues that Slint reads. An English
sentence that arises in Rust where no language is known is translated when it is told, if
`[english]` has it word for word.

A key in `[say]` must not end in `.one` or `.other` unless it is a plural form. `say.part.other`
is the one exception.

### Before a release

The check does not notice that an English text changed after it was translated.

List the changes, and update the translations of what changed:

    git diff <last release> -- crates/app/src/help.rs crates/app/lang/en.toml

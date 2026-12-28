# Templates

A clip that is used as a template has its placeholders filled in when it is pasted. The
stored text stays as it is.

| placeholder | becomes |
|-------------|---------|
| `{=date}` | the date, as in `2026-12-25` |
| `{=time}` | the time, as in `20:04` |
| `{=datetime}` | both, as in `2026-12-25 20:04` |
| `{=clipboard}` | the text that is on the clipboard when you paste, or nothing if there is none |
| `{=ask:Name}` | what you type when Hoardling asks for "Name" |
| `{=cursor}` | nothing: the cursor is moved here after pasting |

Names are written in lower case, as in the table. A placeholder has to fit on one line and
can't hold another one.

A name that appears several times is asked for once, and every place gets the same answer.
If there are several cursor placeholders, the first one counts. What is filled in is pasted
as it is, even if it looks like a placeholder itself.

A filled template can be at most 16 MiB. If it would be larger, nothing is pasted.

## Date formats

`{=date}`, `{=time}` and `{=datetime}` take a format after a colon, for example
`{=date:DD.MM.YYYY}` or `{=datetime:YYYY-MM-DDTHH:mm:ss}`.

| in the format | becomes |
|---------------|---------|
| `YYYY`, `YY` | year with all or the last two digits |
| `MM` | month, 01 to 12 |
| `DD` | day, 01 to 31 |
| `HH` | hour, 00 to 23 |
| `mm` | minute |
| `ss` | second |

Everything else in the format is copied. Upper and lower case matter: `MM` is the month and
`mm` the minute. These letters are replaced inside words too, so `Summary` becomes `Su05ary` at
five minutes past the hour.

## Text that looks like a placeholder

`{=` is rare in ordinary text and in code. Anything that is not in the table above stays
exactly as it is, such as `{=html}`, `{{=it.name}}` or `{=SUM(A1:A3)}`.

To paste a placeholder itself, write one more `=`: `{==date}` becomes `{=date}`, and
`{===date}` becomes `{==date}`.

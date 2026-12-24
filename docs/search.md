# Searching your history

Click the search field and type. The list shows the clips that match, the newest first. A clip is one thing you copied.

## Type a few words

Type any part of what you remember. It does not have to be a whole word. The words must stand together in the clip, in the order you type them. Do not put quotes around them, because quotes are searched for like any other sign.

| you type | finds | does not find |
|---|---|---|
| `invoice` | `invoice 1043`, `old invoices` | `receipt` |
| `voic` | `invoice 1043` | `vice` |
| `blue car` | `my blue car` | `blue fast car`, `car blue` |
| `blue    car` | `blue car` | `bluecar` |
| `"hi"` | `say "hi"` | `say hi` |
| `http://example.com` | `see http://example.com/page` | `example.com` |

## Which letters count as the same

Capital and small letters are the same. Accents are not ignored. The four Turkish forms of the letter i are all the same, except in patterns.

| you type | finds | does not find |
|---|---|---|
| `tea` | `TEA`, `Tea` | `ten` |
| `привет` | `ПРИВЕТ` | `пока` |
| `cafe` | `CAFE` | `café` |
| `café` | `CAFÉ` | `cafe` |
| `istanbul` | `İstanbul`, `ıstanbul`, `ISTANBUL` | `Ankara` |
| `ist*bul` | `İstanbul` | `Ankara` |
| `/istanbul/` | `ISTANBUL` | `İstanbul` |

## Filters

A filter narrows the list. It is a name, a colon and a value, with no space after the colon. You can use filters alone, together, or with words. A clip must pass all of them.

The examples in this part are searched on 25 December 2026 at 15:00, in these six clips. A kept clip and a pinned clip are clips you have marked so that they stay.

| clip | what was copied | title | app | group | marked | window title | page address | last used |
|---|---|---|---|---|---|---|---|---|
| Invoice | invoice 1043 from North Shop |  | thunderbird.exe | Work/Bills |  | Invoice March - Mail |  | 2026-12-25 14:30 |
| Recipe | pancake recipe | Breakfast | firefox.exe |  | kept | Pancakes - Firefox | https://example.com/pancakes | 2026-12-22 09:00 |
| Meeting | meeting moved to Friday |  | slack.exe | Work | pinned |  |  | 2026-12-24 10:00 |
| Photo | (a picture) | beach holiday | firefox.exe |  |  |  |  | 2026-11-30 18:00 |
| List | (a file) |  | explorer.exe | Tax papers |  |  |  | 2026-10-01 12:00 |
| Drawing | (a drawing) |  | draw.exe |  |  |  |  | 2026-12-01 12:00 |

| filter | you type | finds | does not find |
|---|---|---|---|
| Text only | `kind:text` | `Invoice`, `Recipe`, `Meeting` | `Photo`, `List` |
| Pictures only | `kind:image` | `Photo` | `Recipe` |
| Copied files only | `kind:files` | `List` | `Invoice` |
| Anything else | `kind:other` | `Drawing` | `Photo` |
| The app it was copied from, or part of its name | `app:firefox` | `Recipe`, `Photo` | `Invoice` |
| A group and the groups inside it | `in:work` | `Invoice`, `Meeting` | `List` |
| A group with a space in its name | `in:"tax papers"` | `List` | `Invoice` |
| Kept and pinned clips | `is:kept` | `Recipe`, `Meeting` | `Invoice` |
| Part of the window title | `window:invoice` | `Invoice` | `Recipe` |
| Capitals and Turkish letters do not matter here either | `window:İNVOİCE` | `Invoice` | `Recipe` |
| Part of the web page address | `page:example.com` | `Recipe` | `Photo` |
| Used in the last 2 hours | `since:2h` | `Invoice` | `Meeting` |
| Used in the last 3 days | `since:3d` | `Invoice`, `Meeting` | `Recipe` |
| Used in the last week | `since:1w` | `Invoice`, `Meeting`, `Recipe` | `Drawing` |
| Used today | `since:today` | `Invoice` | `Meeting` |
| Used yesterday or later | `since:yesterday` | `Invoice`, `Meeting` | `Recipe` |
| Used on that day or later | `since:2026-12-01` | `Invoice`, `Recipe`, `Meeting`, `Drawing` | `Photo` |
| Used on that day or earlier | `until:2026-11-30` | `Photo`, `List` | `Drawing` |
| Not used in the last week | `until:1w` | `Photo`, `List`, `Drawing` | `Recipe` |
| Between two times of day | `since:2026-12-25T14:00 until:2026-12-25T15:00` | `Invoice` | `Meeting` |
| Words and a filter | `recipe app:firefox` | `Recipe` | `Photo` |
| Two filters | `app:firefox kind:image` | `Photo` | `Recipe` |
| The same filter twice: the last one counts | `kind:image kind:files` | `List` | `Photo` |
| A title is searched like the text | `breakfast` | `Recipe` | `Meeting` |
| A picture is found by its title | `holiday` | `Photo` | `Recipe` |
| Words inside a picture are not read | `sunset` |  | `Photo` |

Window titles and page addresses can only be found if Hoardling was set to record them when you copied.

If a value makes no sense, you get a message and no list.

| you type | gets a message about |
|---|---|
| `kind:photo` | kind |
| `since:30m` | since |
| `until:2026-02-30` | until |
| `/(/` | the pattern |

## Wildcards

A wildcard stands for text you do not know. `*` stands for any text, also none, even over several lines. `?` stands for exactly one letter, digit or other sign. A `*` or `?` typed as a word of its own means itself, as long as no other word has a wildcard. To search for a real star or question mark inside a word, type `\*` or `\?`. In a text, ⏎ below marks a new line.

| you type | finds | does not find |
|---|---|---|
| `inv*2026` | `invoice March 2026` | `2026 invoice` |
| `b?t` | `bat`, `bit` | `boat` |
| `*.txt` | `notes.txt` | `notes txt` |
| `one*two` | `one⏎two` | `two one` |
| `why?` | `why not` | `why` |
| `why\?` | `why?` | `why not` |
| `a\*b` | `a*b` | `axb` |
| `*` | `2*3` | `23` |

## Patterns

A pattern describes the shape of a text, for example four digits. It is what programmers call a regular expression. Put it between two `/` signs. It may match any part of the clip. Capital and small letters are the same.

| this means | you type | finds | does not find |
|---|---|---|---|
| four digits | `/order \d{4}/` | `order 1234` | `order 12` |
| the letter before the question mark may be missing | `/colou?r/` | `color`, `colour` | `colr` |
| one or more of the letter before the plus | `/go+gle/` | `gogle`, `google` | `ggle` |
| one word or the other | `/cat\|dog/` | `hotdog`, `cat food` | `cow` |
| one of the letters in the brackets | `/gr[ae]y/` | `gray`, `grey` | `groy` |
| `^` is the start of the clip | `/^hello/` | `hello there` | `say hello`, `say⏎hello` |
| `$` is the end of the clip | `/end$/` | `the end` | `endless` |
| a real dot | `/3\.5/` | `3.5` | `345` |
| a whole word | `/\bcat\b/` | `a cat sat` | `concat` |
| a dot is any one sign, but not a new line | `/one.two/` | `one two` | `one⏎two` |
| capital letters matter | `/(?-i)NASA/` | `NASA` | `nasa` |
| text that looks like a filter | `/in:progress/` | `work in:progress` | `in progress` |

## What is not found, and why

Only the beginning of a very long text is searched: the first 256 KB. That is about 260,000 letters of plain English. Accented letters and other alphabets take more room, so fewer of them fit.

| KB of text before the word | found |
|---|---|
| 255 | yes |
| 257 | no |

A very large copy is not stored at all, so it cannot be found. The limit is 64 MB unless you change it in the settings.

| size of the copy in MB | kept in the history |
|---|---|
| 63 | yes |
| 65 | no |

A picture has no text to search. Find it by its title, by its app, by its date or with the picture filter.

Search reads the plain text and the title of a clip. It does not read colours, fonts or other formatting.

Searching for one or two letters, with a wildcard or with a pattern takes longer than searching for words. In a very long history it can stop before it reaches the oldest clips. Type more letters, or add a filter, to look at fewer clips.

In a very long clip, a wildcard or a pattern is only sure to find a match that is shorter than about 4,000 letters.

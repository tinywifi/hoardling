# Cleaning copied text

Clean-up rules change text before it is stored. The copy as it was is kept beside the
cleaned text. Rules run in the order they are listed, each on the result of the one
before, and each can be limited to one app, named the same way as in the exclude rules. The rules
that keep copies out of the history see the text as it was copied, and the rules for cleaning see what
your [scripts](scripts.md#files) have left of it. A copy that is only too
large together with its cleaned text is saved as it was, and Hoardling says so. What you copy to a
buffer is not cleaned.

Copies that become the same text are one clip, and only the last of them can be brought back. A
rule that turns every number into `#` makes one clip of "Order 123" and "Order 456", and "Bring back
the original" gives "Order 456". If a clip with the cleaned text is there already, it keeps its
formatting, and only the copy as it was is put beside it. Copying the cleaned text itself takes
nothing away from what is kept beside it. Only the new copy stays if that clip had been deleted,
or if both together would be larger than the whole history may be.

With "Use cleaned text everywhere" the cleaned text also takes the place of the copy on the system
clipboard. That happens about half a second after the copy on Windows and one and a half seconds after
it on macOS, because until then a program can still mark its copy as private, and such a mark
would be lost. If something else has been copied by then, nothing is replaced. When many copies
follow each other within a few seconds, only the first ones are replaced, so that two programs that
answer each other do not go on forever. The others are still saved and cleaned. On macOS an app can
keep its copy off your other devices without anybody else being able to see that, so the cleaned
text of such a copy can reach them.

## Trackers in links

These parameters are removed from `http://` and `https://` addresses. Upper and lower case
make no difference, and `*` stands for any ending.

| parameters | set by |
|------------|--------|
| `utm_*` | Google Analytics and many others |
| `_ga`, `_gl`, `gclid`, `gclsrc`, `dclid`, `gbraid`, `wbraid`, `srsltid` | Google |
| `fbclid`, `igsh`, `igshid` | Facebook, Instagram |
| `msclkid` | Microsoft |
| `ttclid`, `twclid`, `li_fat_id`, `epik`, `sccid`, `rdt_cid` | TikTok, X, LinkedIn, Pinterest, Snapchat, Reddit |
| `yclid`, `ysclid`, `_openstat` | Yandex and others in Russia |
| `mc_cid`, `mc_eid`, `mkt_tok`, `vero_id` | Mailchimp, Marketo, Vero |
| `_hsenc`, `_hsmi`, `__hssc`, `__hstc`, `__hsfp` | HubSpot |
| `oly_anon_id`, `oly_enc_id` | Omeda |

Nothing else in an address changes: other parameters keep their order, the part after `#`
stays, and an address that is the value of another parameter is not touched.

An address in the middle of a text is cleaned too. Where it is unclear if what follows still
belongs to the address, the whole address stays as it was copied, so the text around it
loses nothing. Examples are `https://example.com/?utm_source=x|next cell`, a second address
after a comma, `\u0026` in place of `&`, and `utm_source=<name>`. An address copied on its own
has no text around it and is cleaned in more of these cases. Addresses without `http://` or
`https://`, and addresses in HTML that writes `&` as a number, stay as they are.

There is one exception. When the next sentence follows without a space and begins with a
small letter, as in `https://example.com/?utm_source=x.next`, its first word is taken for a
part of the parameter and goes with it.

## Lines

Dropping empty lines also drops lines that hold only spaces. Trimming line ends removes
spaces and tabs at the end of each line. The line breaks that remain are the ones that were
there, `\n` or `\r\n`.

## Search and replace

Patterns use the Rust `regex` syntax. `^` and `$` mean the start and the end of the whole
text, or of each line after `(?m)`. In the replacement, `$1` or `${name}` inserts a group,
`$0` the whole match, and `$$` a dollar sign. A pattern that needs more than 1 MiB, or a
replacement longer than 4 KiB, is refused when it is saved.

## Limits

All rules together get 80 ms, whatever the length of the text. When a rule runs out of time,
or makes the text more than 4 MiB longer, the text is stored as it was copied, without the
changes of the other rules either, and the rule that was stopped is named.

# Sync protocol

Two of a person's own machines are paired once with a short code. After that they
can send clips to each other over the local network, or over a private one such as
Tailscale. A public address is refused. The code is in `crates/sync`.
It works over any stream and opens no sockets itself.

Every message is a frame: a length in two bytes, big end first, then that many
bytes. A frame that is longer than the reader expects at that point is refused
before it is read. The first frame in each direction starts with the protocol
version, now 1. A side that sees another version stops.

When anything goes wrong, a side closes the connection. It never says why, so the
other side learns only that it ended.

## Pairing

One machine offers and shows a code of eight digits. The other accepts, and the
user types the code there.

| | From | Contents |
|---|---|---|
| 1 | offer | version, SPAKE2 message |
| 2 | accept | version, SPAKE2 message |
| 3 | offer | proof that it knows the code |
| 4 | accept | proof that it knows the code |
| 5 | offer | Noise `psk, e` |
| 6 | accept | Noise `e, ee, s, es`, holding its public key and name |
| 7 | offer | Noise `s, se`, holding its public key and name |
| 8 | accept | an empty Noise message, to say it has everything |

SPAKE2 turns the code into a strong shared secret. The identities given to it are
`hoardling pairing 1 offer` and `hoardling pairing 1 accept`, so version and role
are part of that secret. HKDF-SHA256 derives three keys from it: one for each
proof and one for Noise.

The transcript is `hoardling pairing`, the version, and messages 1 and 2. Each
proof is an HMAC-SHA256 of the transcript under that side's own key, so a proof
cannot be sent back to the machine it came from. Long-term keys and names are sent
only after both proofs hold.

Messages 5 to 8 are `Noise_XXpsk0_25519_ChaChaPoly_SHA256` with the transcript as
prologue. Both names and both public keys go into its running hash. If either side
saw a different version, role, name or key, the next message does not decrypt. Noise
also makes each side prove that it holds the private key it sends.

### One attempt for each code

A recording of a pairing holds nothing to test guesses against. Someone who takes
part in one can test a single code, and then the attempt is over.

A code is used up before `offer_pairing` or `accept_pairing` sends anything, whatever
happens next. Calling again with the same code fails before anything is sent. One wrong
attempt therefore ends pairing until the user starts it again. Used codes are remembered
until the app exits, for each identity.

Someone between the two machines can make one guess against each of them, so two in
all, each with a chance of one in 100 million.

## Sending a clip

Each clip has a connection of its own.

| | From | Contents |
|---|---|---|
| 1 | sender | version, Noise `e, es, s, ss` |
| 2 | receiver | version, Noise `e, ee, se` |
| 3 | sender | size of the body, eight bytes |
| 4 | receiver | go ahead |
| 5 | sender | the body, in as many messages as it takes |
| 6 | receiver | done |

This is `Noise_IK_25519_ChaChaPoly_SHA256` with `hoardling transfer` and the version
as prologue. Only the paired receiver can read message 1. It looks up the sender's
key among the machines it is paired with and closes the connection if it isn't
there, without answering.

The body holds the formats one after another: length of the name in two bytes, the
name, length of the data in eight bytes, the data. Numbers have the big end first.
Every message of the body is full, 65,519 bytes, except the last.

**Replays.** The receiver picks a new key for message 2, and messages 3 and later
depend on it. A recorded transfer gets no further than message 1, so the receiver
does not have to remember old ones.

**Size.** The receiver compares the size with its own limit before it gives the go
ahead, and the sender sends no part of the clip until then. A frame can never hold
more than the receiver still expects. Memory grows as data comes in, whatever was
announced. A clip has at most 1,000 formats.

**Refused early.** The app can look at the size of the clip, and then at the name and the
length of each format, before the receiver reads any further. If it does not want the
clip, the connection ends there. By then the sender has shown that it holds the key of
a paired machine, which a recorded message cannot do. If the clip is of a kind that is
turned off there, Hoardling on the receiving machine tells its user, since the sender does not
learn why. The same holds for a clip that is larger than its limits, which it refuses once the clip
is there. It stays silent about strangers and about a machine from which nothing is accepted.

**Cut short.** The size is encrypted and authenticated like everything else, so an
early end is an error. The receiver returns nothing until it has the whole clip.
The sender reports success only after message 6.

**No requests.** The receiver can say "go ahead" and "done", and any other message
ends the connection. There is no way for it to ask for a clip, a file or a path. A
machine gets only the clips that someone chose to send to it.

**Taken back.** A program can mark a copy as private a moment after it made it. Hoardling waits
for that before it sends a new copy, also one that the user sends by hand: 1.5 seconds on macOS,
half a second on Windows, both from the moment the copy is in the history. A pause that begins
in this time does not shorten it. If the clipboard is then empty or does not answer until the end of
it, the copy goes only by hand, and a notice says so. If a
mark still comes later, the clip leaves the history, and every machine that it went to is asked to
delete it too, also if it was still on its way. For that, each clip has a format `hoardling:number`
with it: eight bytes, little end first. The sender takes a higher number each time it sends
something, and begins with the time in milliseconds, so none of them stands for two clips. To
take a clip back, the sender opens a new connection and sends a clip that holds only
`hoardling:take-back` with the same number. A clip with 1,000 files has no room for the number and
cannot be taken back.

The receiver deletes what came from that machine under that number, but only if all of this holds:

- It came within the last 10 minutes. Since then sync was not turned off there, and the history was
  not closed.
- The clip is as it came, and so are its files. No other clip there names one of these files, not
  even a deleted one that an undo can bring back, and no copy buffer does.
- The user there has not copied or imported the same thing since, and no edit and no tool has ended
  in it. The clip was not kept, pinned, put in a group or given a hotkey or a title.
- No other machine has sent the same clip since.

Otherwise it refuses. A clip that was there before the sender sent the same one stays, because
nothing has come with that number. One that the user had deleted before does not count: nothing of it
comes back, only what was sent is saved, and that can be taken back.

If the user there has put the same thing into a copy buffer, the clip is deleted, but the buffer keeps
what the user has copied into it. The receiver then answers as if it had refused, because the machine
still has it.

A machine is asked once, and again only while it has no place for one more connection, for at most
15 seconds. If it refuses or does not answer, or if sync has been turned off by then, the user is told
which machines may still have the clip, and the message stays until it is dismissed. Nobody is asked
or told if the machine did not let the clip in, because then no byte of it has left.
The sender remembers what it has sent until Hoardling ends, up to 1,000 clips, also if sync is turned
off or the history is closed. Nobody learns if the clip was pasted on the other machine before it was
deleted there.

## What stays here

Clips from the apps on a list are never sent, whoever asks. A new copy is compared by both
names that the system gives for its app: the file name and the path on Windows, the name
and the identifier on macOS. The history keeps only the file name on Windows and the
identifier on macOS. If an entry of the list needs the name that is missing, or cannot be
used, nobody can tell if the clip comes from such an app. It is then not sent by itself, and
the user hears of the doubt before sending it by hand. The same holds for every clip if the
list could not be read whole from the settings.

A copy that a [rule](cleaning.md) has cleaned can become a clip that is here already. That clip keeps its
formatting and the name of its app. The copy is then not sent if either of the two apps is on the list,
and later the clip counts as one from the app that it names. "Bring back the original" puts the last
copy in its place and does not change that name.

A clip that came from another machine does not go on to the next one by itself. Nor does a copy whose
program asked Windows to keep it out of its shared clipboard (`CanUploadToCloudClipboard` is 0).
macOS has no such mark. A clip with an expiry time of its own does not go by itself either, because
the other machine does not learn of that time and would keep the clip. Nor does a copy on which one of
the user's [scripts](scripts.md#with-sync) for copies failed or could not run, because it can still hold
what the script was to take out. The same holds for a copy that a [rule for cleaning](cleaning.md#limits)
could not finish, or that is too large together with its cleaned text. All of these can be sent by hand, and for the one with an
expiry time the user is asked first.

These are not sent by hand either:

- A clip that a rule for recording would leave out by now, and every clip while the rules cannot be
  used. The rules for titles of windows and addresses of pages are not looked at again, because the
  history has these only if the user wants that.
- A clip that is wiped after one paste.
- A clip that was marked private and is still in the history because it could not be deleted yet.

What is in a copy buffer is not a clip. It is never sent, neither by itself nor by hand, and nothing that
arrives goes into a buffer.

A copy is sent as it was saved, which is after the user's [scripts](scripts.md#with-sync) for copies and
the rules for cleaning. The rules for text are held against what these have made of it. The copy as it
was, which is kept beside a cleaned text, is not sent. Nor is a text sent again that Hoardling has put
on the clipboard itself, for "Use cleaned text everywhere", if another program copies it back. Until the scripts are done, the copy is
not in the history, and only what is in the history can go. Some programs copy the same thing several
times in a row. While a script still has a later one of these copies, the clip of the earlier ones is
not sent either.

The other machine can take a while before it gives the go ahead. If the clip is deleted by then, or
a rule, a switch, a mark on the clip or a change of the history keeps it here now, sending stops. The
other clips that were sent together with it still go. If only the picture beside a text is turned off
by then, the text goes without it, over a new connection.

## Time limits

Pairing has 30 seconds from the moment the function is called. A sender has 30 seconds
to get to the go ahead. A receiver waits five seconds for message 1, because anyone on
the network can open a connection, and then 30 for the size. The body gets another 30
plus one second for every 64 KiB of the clip. The limit is checked before every read and write, so sending a byte at a
time does not get around it.

The library cannot interrupt a read or write that is already waiting, and it starts
no threads. The app has to set a read and a write timeout on the socket, and call
these functions away from the thread that draws the window.

## What the app has to do

- Not start sync while other programs of the user have fewer rights than Hoardling, as when it
  runs as administrator and Windows asks before it gives such rights (`volume::lends_rights()`). Any
  of them can write the list of paired machines, and could then have Hoardling read or write files
  for it that only administrators may touch. Nothing is sent then, also not by hand, and nothing is
  accepted.
- Close the connection as soon as a function returns.
- Listen for pairing on a port of its own, and only while a code is shown. Nothing in
  the first message tells the two kinds of connection apart, so on a shared port a clip
  that arrives during pairing would use up the code and be refused.
- Make a new code only when the user asks for one, never after a failed attempt, and
  never store one.
- Keep the private key somewhere only the user can read, and wipe the copy that
  `to_bytes` gives. A stick with FAT or exFAT has no access lists, and Windows reports no
  error when one is set there. macOS ignores the owner of a file on external drives until
  the user changes that. Hoardling looks at the drive first and does not start sync on such
  a one. For a folder on a network share it believes what the server says about access lists,
  and whoever runs that server can read the key in any case.
- Look at the rules for text before it keeps a received clip, and refuse the clip if one of
  them leaves such text out. The names of received files count as text here. Rules for apps, windows
  and pages do not apply, because a clip does not say where it was copied.
- Refuse clips while recording is paused, and while the history is locked or closed. Nobody can pair
  while it is locked. What was still to be sent when it was locked is not sent later either. A clip
  that came before the lock stays if it is taken back during the lock or after it. The sender is
  refused then, and tells its user that the clip may still be there.
- Give received clips a share of the limits of their own: half of the number and of the size, and 2 GB
  if the size has no limit. Above that the oldest received ones go, and a clip that was copied here
  never goes because of them. Refuse a clip that is larger than the whole share. A received clip counts
  as an own one once the user has kept or pinned it, put it in a group, given it a hotkey, copied or
  imported the same thing, or made it with an edit or a tool.
- Let a machine take back only what came from it, and only as said above.
- Give a received clip to no script for copies. Save it, or delete it again, without waiting for copies
  that a script still has, because the machine that takes a clip back waits for the answer.
- Limit how many connections it handles at once, and let one that has not shown whose it
  is never keep a paired machine out.
- Treat a received clip as untrusted. Nothing here is written to disk, and names of
  formats and machines are plain text that may hold slashes or `..`. Code that saves
  a received file must choose the path itself and use no part of these as one.
- Not put a received list of file paths on the clipboard unchanged. The paths belong
  to the other machine. Here they can point at different files, or at a network
  share that gets the user's Windows login when it is opened.

## Files

A copied file travels as a format named `file:` and the name of the file, with the
contents as its data. A clip holds either files or the formats `text/plain`,
`text/html`, `text/rtf` and `image/png`. Anything else is dropped. A list of paths is
never sent, and a clip that has one without files is refused.

Accepting files is off for a new machine, and sending them is on. When accepting is turned on:

- Files go into one folder, which only the user can open. It is made when the first file
  arrives. If it is there already, it is made private again when sync starts, before the
  first connection is taken, and the user becomes its owner. If it is a link, which is looked at
  before each clip, or on a drive that cannot keep files private, files are refused and the user
  is told why.
- The folder holds at most 2 GB, where each file counts as at least 4 KiB, and clips that do
  not fit are refused.
- The name loses its path, characters that Windows does not allow, and characters that
  turn the reading direction. A file that is there already is never replaced.
- Each file is marked as coming from another computer, with a `Zone.Identifier` stream
  for zone 3 on Windows and with `com.apple.quarantine` on macOS. The system can then ask
  before it runs a program. If the drive cannot store the mark, the files are refused, and
  the user is told why.
- Some kinds are never sent or accepted, on any system. Windows can load an icon that such
  a file names while it only shows the folder. If the icon is on a network share, the
  share gets the user's login. They are `desktop.ini`, `autorun.inf` and files that end in
  `.appref-ms`, `.deskthemepack`, `.library-ms`, `.lnk`, `.pif`, `.scf`, `.search-ms`,
  `.searchconnector-ms`, `.settingcontent-ms`, `.shb`, `.theme`, `.themepack`, `.url`,
  `.website` or `.xnk`. Not every one of them is known to do this. The others are
  shortcuts or themes, which name other files in the same way.

- Hoardling's own files are never sent: whatever is in its data folder, such as the scripts, the list of
  those that the user has said yes to, the settings with the programs for scripts, and the private key.
  Only the received files in there can go on to another machine. The files of
  [pictures pasted as a path or dragged](data-folder.md#pictures-pasted-as-a-path-or-dragged) are never
  sent either. A second name for such a file, made with a hard link, is not noticed.

An archive that holds a file of a refused kind is accepted, so unpacking one from an untrusted machine
is still a risk.

## What this does not protect against

- Someone who can see the code while it is shown and reaches the machine first.
- Someone who gets in the way of pairing. Connecting first, without knowing the code, is
  enough to use it up.
- Someone who watches the traffic. They see which machines talk, when, and roughly
  how large a clip is.
- A machine that has been taken over, or a copy of its data folder. The key lets the
  thief act as that machine until the others unpair it, and learn who sent it earlier recorded transfers. The
  clips in those recordings stay unreadable.
- Someone who replays message 1. The answer, or the lack of one, tells them whether
  the two machines are still paired.
- Recorded traffic and a future quantum computer. X25519 does not withstand one.

A connection can die while the last message is under way. After pairing, the
accepting machine then has the other one in its list but not the reverse, and
pairing again repairs that. After a transfer, the receiver may have a clip that the
sender reports as failed, and sending it again gives it twice.

The `spake2` and `snow` crates have had no independent audit that they publish, and
`spake2` does not promise to run in constant time. This crate wipes its own copies of
private keys, connection keys and the secrets derived from the code after use. The two
crates keep copies that are not wiped, among them Noise's chaining key, from which the
keys of that connection can be worked out. Someone who can read the memory of the app
soon after a transfer may therefore recover them. Clip contents are not wiped either.

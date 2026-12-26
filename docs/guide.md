# Guide

This page says how to do things with Hoardling, in the order in which most people need them. A
clip is one thing that you copied.

Everything that Hoardling can do is found in the same way. Open its window, type `>` in the search
field and then a word for what you want, such as `>backup`. Pick a command and press Enter. The
names in quotes on this page are the names of commands and settings, so you can type a part of
them after the `>`. Each one explains itself. A command that does not fit the selected clip is not
shown.

The keys on this page are the ones that are set at the start. On a Mac, press Cmd where it says
Ctrl, and Option where it says Alt.

## Open and paste

Copy as you always do. When you need something again, press Alt+Shift+V in any app. The window
opens with the newest clip first. Choose one with the arrow keys and press Enter, and it is pasted
into the app you came from. Escape closes the window without pasting.

- Shift+Enter pastes only the text, without fonts, colours and links.
- Ctrl+1 to Ctrl+9 paste one of the first nine clips at once.
- Ctrl+P shows the selected clip large.
- Delete removes a clip, and Ctrl+Z brings it back. That works for 10 minutes or until you quit
  Hoardling.

If you want a clip on the clipboard and paste it yourself, use "Copy without pasting". Some places
refuse a paste, such as the window of a remote computer. "Type the clip" types the text there as if
you did it on the keyboard. If an app pastes with other keys than the usual ones, tell Hoardling
under "Copy and paste keys per app". If an app sometimes pastes what you had copied before, raise
"Wait before pasting".

On a Mac, Hoardling needs your permission to paste. The
[page about installing](../README.md#macos) says where to give it. On Windows it cannot paste into
a program that runs as administrator, unless you turn on "Paste into administrator windows". Read
what that setting says first, because it switches several other things off.

## Search

Open the window and type any part of what you remember. The words are looked for as you type them,
one after the other, in the text and the title of each clip. Capital and small letters are the
same.

You can narrow the list with a filter, for example `kind:image` for pictures, `app:firefox` for
what you copied in Firefox, or `since:yesterday`. Filters and words can stand together.
[Searching](search.md) has all of them.

A picture is found by its title or a filter, but not by the words in it. "Read text in this image"
makes a new clip from the words in a picture, and that clip can be searched. Turn on "Read text in
images" first.

## Keep and group

Hoardling deletes the oldest clips when there are more than 1,000. You can change that under
"Number of clips", and set an age with "Keep history for". Neither touches a clip that you keep,
pin, put into a group or give a hotkey. "Clear history" leaves those alone too.

Ctrl+K keeps the selected clip, and the same key lets it go again. "Pin to the top" also holds it
at the top of the list. "Set a title" gives a clip a name of its own, which is useful for pictures
and for long texts that begin alike.

Groups are for clips that belong together. Make one with "New group" and fill it with "Move to a
group". A group can hold other groups. While you work on one thing, "Group for new clips" puts
everything you copy into its group until you turn that off. "File clips into groups" does it by
rules, for example for all that comes from one app.

Two commands do the opposite. "Expire at a set time" removes a clip at a time that you pick, and
"Wipe after one paste" removes it once Hoardling has pasted it. Neither can be undone.

## Several clips at once

Hold Shift and press the up or down arrow to select more than one clip. You can then paste, move
or delete them together. "Paste joined" pastes them as one text. "Separator for joined clips" says
what goes between them, such as a line break or a comma.

To fill in a form, paste them one after another instead. First give "Paste the next clip" a key
under "Hotkeys for commands", since you need it while another app is in front. Then select the
clips and use "Paste one after another". Each press of your key pastes the next one.

If you want to copy something without losing what is on the clipboard, there are three spare
clipboards. "Copy to buffer 1, 2 or 3" and "Paste from buffer 1, 2 or 3" use them, and they work
best with hotkeys too.

## Text tools and scripts

The text tools change capital letters, spaces, line breaks, links, JSON and more. Type `>` and what
you want, for example `>upper` or `>json`. If you always need the same few tools in a row, save the
row under a name with "Several steps in one".

"Edit" opens the text of a clip. Saving keeps only plain text, so the fonts and colours are gone
after that. "Edit in another program" does the same with a program that you choose, and works for
pictures as well. "Compare two clips" shows what is different between two of them.

A clip can be a template. Write a text with placeholders, such as
`Dear {=ask:Name}, thank you for your letter of {=date}`, copy it and choose "Use as a template".
When you paste it, Hoardling asks for the name and fills in the date.
[Templates](templates.md) lists the placeholders.

Hoardling can clean what you copy before it stores it, for example with "Remove trackers on copy",
which takes the parts out of a web address that only follow you around. This is off until you turn
it on. "Bring back the original" returns a clip to what it was. [Cleaning copied text](cleaning.md)
says what exactly is removed.

If a tool is missing, you can write a script that changes, names, files or skips clips. Scripts are
small programs in a text file, and they are off until you turn on "Scripts". A script cannot open
files or use the network. It can only pass a clip to another program if you turn on "Let scripts
start programs" and put that program on the list. Such a program can do anything that you can do,
so add only what you trust, and read a script from somebody else before you use it.
[Scripts](scripts.md) shows how to write one.

## What is not recorded

Hoardling always skips copies that a password manager or a browser marks as private. Not all of
them do that. Copy a password from yours once, and look if it shows up. If it does, delete it and
add the app to "Apps to leave out".

There are more rules of this kind. "Windows to leave out" goes by the title of the window, "Web
pages to leave out" by the address of the page, and "Text to leave out" by the text itself, for
example for card numbers. "Only these apps" turns it around and records nothing from any other app.
With "Test the rules" you see what your rules would do with the selected clip.

The rules have limits. A page is recognised only if the browser says which page a copy came from.
Patterns look only at the first 256 KB of the plain text. A copy that arrives from your phone or
from another computer may not name an app, so "Apps to leave out" cannot stop it, but "Only these
apps" does. A rule works for new copies and does not remove clips that are already there.

For a short while, "Pause recording" stops everything until you turn it off, and "Skip the next
copy" leaves out one copy within the next minute.

## Lock the history

At first anybody who can open your account or take your drive can read the history. "Encrypt the
history" protects it with a password. Hoardling then asks for the password when it starts, and
records nothing until you have typed it. If you like, your login, Touch ID or Windows Hello can
open the history instead. The password still works then, and you still need it after a reset of
your login and on another computer.

Nobody can help you if you forget the password. The file that ends in `.key` beside the history is
needed as well. If one of the two is lost, so are the clips.

The password protects the history, but not clips that you exported, backups from before, or a
history that you set aside. While the history is open, other programs in your account can read it.
Your settings and scripts are not encrypted.

Two settings help when somebody looks at your screen or uses your computer after you. "Hide clip
text" shows only titles or the first few letters, and "Clear the system clipboard" empties the
clipboard some seconds after you copy or paste.

## Sync

Sync sends clips from one of your computers to another over your own network. It uses no server and
no account, and the clips are encrypted on the way. Both computers have to be on, with Hoardling
running and the history open.

1. Turn on "Sync with your other computers" on both.
2. Use "Pair a computer" on the first one. It shows an address, a port and a code of eight digits.
3. Use "Pair a computer" on the second one and type them in. A code works for one try only. If it
   fails, take a new one.

After that, "Send to a computer" sends the selected clip. Nothing else is sent unless you turn on
"Send every copy" for a computer. "What is sent" and "What is accepted" set for each computer if
text, pictures and files may pass. Files are not accepted until you allow them. Apps under "Never
send from these apps" are left out when every copy is sent.

Deleting a clip here does not delete it there. "Forget a computer" ends the pairing, but the other
computer keeps what it has received. While sync is on, others in the same network can see that your
computer is listening, but cannot read the clips. If the computers do not find each other, look if
the firewall lets Hoardling through. [How sync works](sync.md) has the details.

## Backups

"Back up now" writes the whole history to a file that you choose. "Back up regularly" does it every
day or every week, in a folder that you choose, and keeps the newest few. It is off at first. Choose
a folder on another drive if you can, because a backup on the same drive is lost together with it.

"Restore a backup" puts a backup in the place of the history. What you have now is not thrown away
but kept beside it. If the history is encrypted, a backup has two files, and you need both of them
and the password from that time.

A backup holds your clips but not your settings. "Export settings" writes those to a file of their
own. To take only some clips to another computer use "Export clips", and to use them in another
program use "Export as text or CSV". Exported files are not encrypted.

If you delete something because nobody should see it, remember the backups that were made before.
[The data folder](data-folder.md#backups) says more about where backups are safe.

## Keys of your own

"Hotkey for the window" changes Alt+Shift+V. On Windows you can also turn on "Open with Win+V",
which takes that key over from the clipboard history of Windows. You may have to sign out and in
again before it works.

"Keys in the window" changes the keys that work while the window is open. "Hotkeys for commands"
gives a command a key that works in every app, for example to paste the newest clip as plain text.
"Set a hotkey for this clip" does that for a single clip, and "Set a hotkey for this group" opens
the window on a group.

A hotkey needs Ctrl, Alt or the Windows key, or one of the keys F1 to F24. On a Mac it needs
Control, Option or Command, or an F key. If another command has the key already, Hoardling says so.
If a hotkey gets in the way in one app, such as a game or a remote computer, add that app to "Apps
without hotkeys".

## The command line

You can use Hoardling from a terminal or a script of your own. Turn on "Command line control"
first. It is off because any program that you run could then read the history too.

The installer does not make the command known to the terminal, so write its whole path. In
PowerShell that is:

```powershell
& "$env:LOCALAPPDATA\Programs\Hoardling\hoardling.exe" list
```

On a Mac:

```sh
/Applications/Hoardling.app/Contents/MacOS/hoardling list
```

This lists the newest clips. With `--help` in the place of `list` you see all commands. `copy 1`
puts the first clip of the list on the clipboard, and `add` stores what it reads, so you can send
the output of another program to it:

```sh
date | /Applications/Hoardling.app/Contents/MacOS/hoardling add
```

Other programs on the computer can see the words of a command while it runs. If a text is secret, do
not write it after `add`, but send it in as in the example.

## When something does not work

Use "Status". It says if recording, the hotkeys and pasting work, and what to do about it if they do
not. If that does not help, [report the fault](../CONTRIBUTING.md#report-a-fault).

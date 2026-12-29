# Guide

This page says how to do things with Hoardling, in the order in which most people need them. A
clip is one thing that you copied.

Nearly everything that Hoardling can do is found in the same way. Open its window, type `>` in the
search field and then a word for what you want, such as `>backup`. Pick a command and press Enter.
The names in quotes on this page are the names of commands and settings, so you can type a part of
them after the `>`. Each one explains itself. A command that does not fit the selected clip is not
shown, and what moves the selection or closes the window has only its key.

The keys on this page are the ones that are set at the start. On a Mac, press Cmd where it says
Ctrl, and Option where it says Alt.

## Open and paste

Copy as you always do. When you need something again, press Alt+Shift+V in any app. The window
opens with the newest clip first. Choose one with the arrow keys and press Enter, and it is pasted
into the app you came from. Escape closes the window without pasting.

- Shift+Enter pastes only the text, without fonts, colours and links. If the clip is a picture, it
  pastes the path of a file with it, for apps that do not take pictures, such as a terminal. If your
  user name has a space in it, a terminal needs quotes around that path.
- Ctrl+Enter pastes the paths of copied files and of pictures, one per line.
- Shift or Ctrl held during a double-click pastes that clip as with Shift+Enter.
- Ctrl+1 to Ctrl+9 paste one of the first nine clips at once.
- Ctrl+P shows the selected clip large.
- Delete removes a clip, and Ctrl+Z brings it back. That works for 10 minutes or until you quit
  Hoardling.

You can also drag a clip with the mouse into another app or a folder. If you have picked several and
drag one of them, all go along, but an app that takes only text gets only the texts. Hold Shift or
Ctrl before the pointer is over the other app, and it gets the path of a file or picture, or only the
text. In a folder, text becomes a .txt file, or a text clipping on a Mac.

Files, text and pictures that you drop on the window are added to the history. Turn on "Stay open"
for that, or open the window with its hotkey while you drag.

If you want a clip on the clipboard and paste it yourself, use "Copy without pasting". Some places
refuse a paste, such as the window of a remote computer. "Type the clip" types the text there as if
you did it on the keyboard. If an app sometimes pastes what you had copied before, raise "Wait
before pasting". If an app copies or pastes with other keys than usual, add it under "Copy and paste
keys per app". A few terminals work without that.

On a Mac, Hoardling needs your permission to paste. The
[page about installing](installing.md#macos) says where to give it. On Windows it cannot paste into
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
rules, for example for all that comes from one app. A rule that fits goes before the group for
new clips, makes its group if there is none, and leaves a clip alone that is in a group already.

Two commands do the opposite. "Expire at a set time" removes a clip at a time that you pick, and
"Wipe after one paste" removes it once Hoardling has pasted it or you have dragged it out. Neither can
be undone. The preview says of such a clip that it will go.

## Several clips at once

Hold Shift and press the up or down arrow to select more than one clip. You can then paste, move
or delete them together. "Paste joined" pastes them as one text. "Separator for joined clips" says
what goes between them, such as a line break or a comma. Files and pictures that you paste together
with Shift+Enter give one path per line.

To fill in a form, paste them one after another instead. First give "Paste the next clip" a key
under "Hotkeys for commands", since you need it while another app is in front. Then select the
clips and use "Paste one after another". Each press of your key pastes the next one.

Three buffers work as spare clipboards for what you need again and again. Give "Copy to buffer 1, 2
or 3" and "Paste from buffer 1, 2 or 3" keys under "Hotkeys for commands". Copying to a buffer leaves
the clipboard as it was, and pasting from one puts its content there too. A buffer keeps what it holds
through a restart and "Clear history", until you copy to it again.

## Text tools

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
it on. "Bring back the original" returns a clip to what it was. Other apps paste the copy as it was,
unless you turn on "Use cleaned text everywhere". What you copy with "Copy to buffer 1, 2 or 3" is
never cleaned. [Cleaning copied text](cleaning.md) says what exactly is removed.

## What is not recorded

Hoardling always skips copies that a password manager or a browser marks as private. Not all of
them do that. Copy a password from yours once, and look if it shows up. If it does, delete it and
add the app to "Apps to leave out". If such an app is to clear a password from the clipboard after a
while, do not use "Copy to buffer 1, 2 or 3" before it has done so, or the password can stay there.

There are more rules of this kind. "Windows to leave out" goes by the title of the window, "Web
pages to leave out" by the address of the page, and "Text to leave out" by the text itself. For
that one there are ready-made rules, for example for card numbers, access keys and Discord tokens.
None of them is on until you add it. "Only these apps" turns it around and records nothing from any
other app. With "Test the rules" you see what your rules would do with the selected clip.

The rules have limits. A page is recognised only if the browser says which page a copy came from.
Patterns look only at the first 256 KB of the plain text. A copy that arrives from your phone or
from another computer may not name an app, so "Apps to leave out" cannot stop it, but "Only these
apps" does. A rule works for new copies and does not remove clips that are already there.

For a short while, "Pause recording" stops everything until you turn it off, and "Skip the next
copy" leaves out one copy within the next minute. During a pause, clips that your other computers
send are refused too. Only "Copy to buffer 1, 2 or 3" still saves what you selected.

Two settings help when somebody looks at your screen or uses your computer after you. "Hide clip
text" shows only titles or the first few letters, and "Clear the system clipboard" empties the
clipboard some seconds after you copy or paste.

## Lock the history with a password

The history is not encrypted at first. Anybody who can open your account or take your drive can read
it. "Encrypt the history" in the settings protects it with a password. Hoardling then asks for that at
each start. "Lock the history now" locks it in between. You find that in the command list and in the menu
of the tray icon, and "Hotkeys for commands" gives it a key. An import, an export, a backup or a restore
that is still running is stopped for it. Sleep does not lock the history.

While the history is locked, nothing is recorded. What you copy during that time does not come into the
history later either. The keys of the copy buffers do nothing. Scripts do not run, your other computers
can send nothing, and regular backups wait. Commands such as `hoardling list` say that it is locked and
end with the exit code 3. A clip that does not exist gives the exit code 1.

**Nobody can open the history without its password, and that includes us.** Write the password down and
keep it in a safe place. The small file `hoardling.db.key` beside the history is just as important.
Without it the password opens nothing. So take both files along when you copy the history by hand. "Back
up now" does that by itself.

Two settings open the history without the password. Both are off until you turn one of them on, and the
password goes on working:

- "Unlock at login" opens it at the start, because you are signed in to this computer.
- "Touch ID or Windows Hello" asks for your finger, your face or your PIN.

If you add a finger on a Mac or set up a new PIN in Windows, the second one stops working. Type the
password then, and turn it on again.

Encryption covers the history and the backups that are made after you have turned it on. These stay
readable: older backups, exports, your settings, files that another computer has sent you, and histories
that were set aside before. The file of a picture that you pasted as a path or dragged is readable too. It
goes when the history is locked and when you quit Hoardling, but a picture that you have changed there
stays. When you turn it on, Hoardling offers to delete the readable backups in the folder of the regular
ones. A readable backup cannot be restored in place of an encrypted history. Turn the encryption off first, or
add the clips of the backup with "Import a Hoardling file".

## Sync

Sync sends clips from one of your computers to another over your own network. It uses no server and
no account, and the clips are encrypted on the way. Both computers have to be on, with Hoardling
running.

1. Turn on "Sync with your other computers" on both.
2. Use "Pair a computer" on the first one. It shows a code of eight digits, addresses and a port.
3. Use "Pair a computer" on the second one and type them in. A code works for one try only. If it
   fails, take a new one.

After that, "Send to a computer" sends the selected clips. Nothing else is sent unless you turn on
"Send every copy" for a computer. "What is sent" and "What is accepted" set for each computer if
text, pictures and files may pass. Files are not accepted until you allow them. Clips from apps under
"Never send from these apps" are not sent at all. Clips from "Apps to leave out" and what "Text to
leave out" matches are not sent either. When a clip arrives, only "Text to leave out" is applied to it.

A clip with its own expiry time stays on the other computer after that time. "Send every copy" leaves
it out, and Hoardling asks before you send it yourself.

Clips from other computers can take up half as much as your limits for the history allow, on top of
your own clips, and 2 GB if you have set no "Size of the history". Beyond that, the oldest of them go.
Your own clips never go because of them. A clip that is larger than that share is not taken, and
the computer that should get it says why.

Deleting a clip here does not delete it there. Only a copy that its app marks as private too late is
taken back from the computers that got it, and Hoardling tells you if one of them may still have it.
What somebody has changed, kept, named or copied there stays. "Forget a
computer" ends the pairing, but the other computer keeps what it has received. While sync is on,
others in the same network can see that your computer is listening, but cannot read the clips. If the
computers do not find each other, look if the firewall lets Hoardling through. [How sync works](sync.md)
has the details.

## Scripts

If you can write a few lines of code, a script can do on each copy or paste what no setting does, such as
putting all links into one group. "Scripts" in the settings turns them on, and "Run a script" shows the
folder for them and an example. A script does nothing until you have looked at it and said yes.
[Scripts](scripts.md) says what they can do, and [what sync does with them](scripts.md#with-sync).

## From the command line

`hoardling show`, `hoardling hide` and `hoardling quit` always work. For the other commands turn on
"Command line control" in the settings. It is off at first, because any program of your account can then
read your clips and paste into the app in front.

```sh
hoardling list                 # the newest clips, each with its id
hoardling search rehearsal     # the clips that match, as in the search box
hoardling print 42             # one clip
hoardling copy 42              # put it on the clipboard
echo "a note" | hoardling add  # save a text as a clip
```

`hoardling --help` lists the rest, such as `paste`, `export` and `backup`. Hoardling has to be running.
Other programs can see the words of a command, so give a secret to `add` as input and not as a word.

Scoop makes `hoardling` known to the command line. Without it use the whole path:
`%LOCALAPPDATA%\Programs\Hoardling\hoardling.exe` after the installer, and
`/Applications/Hoardling.app/Contents/MacOS/hoardling` on a Mac.

## Backups

"Back up now" writes the whole history to a file that you choose. "Back up regularly" does it every
day or every week, in a folder that you choose, and keeps the newest few. It is off at first. Choose
a folder on another drive if you can, because a backup on the same drive is lost together with it.

"Restore a backup" puts a backup in the place of the history. What you have now is not thrown away
but kept beside it. An encrypted backup asks for the password that the history had when the backup was
made. It opens on another computer too, if the file that ends in `.key` lies beside it there.

A backup holds your clips but not your settings. "Export settings" writes those to a file of their
own. To take only some clips along as a file use "Export clips", and to use them in another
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

A hotkey needs Ctrl, Alt or the Windows key, or one of the keys F1 to F24, but not F12 alone on
Windows. On a Mac it needs Control, Option or Command, or an F key. If another command has the key
already, Hoardling says so.
If a hotkey gets in the way in one app, such as a game or a remote computer, add that app to "Apps
without hotkeys".

## When something does not work

Use "Status". It says if recording, the hotkeys and pasting work, and what to do about it if they do
not. If that does not help, [report the fault](../CONTRIBUTING.md#report-a-fault).

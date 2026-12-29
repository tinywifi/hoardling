# The data folder

The data folder holds your clips and settings. The settings can
start programs. So whoever can read the folder can read your clips, and whoever can write
there can run programs as you. The history is not encrypted unless you turn on "Encrypt the history".

| Copy | Data folder |
| --- | --- |
| Installed on Windows | `%APPDATA%\Hoardling` |
| Installed on macOS | `~/Library/Application Support/Hoardling` |
| Portable | `data`, beside the program |
| With `HOARDLING_DATA` set | the folder it names |

## Where to put the portable copy

Unpack it into a folder inside your own profile, such as `Documents\Hoardling`. Other
accounts of the computer cannot open that. They can often open a folder like `C:\Tools`, and
change what is in it.

Hoardling closes its data folder in any place, but not the folder with the program itself. In
`C:\Tools`, another account may be able to replace `hoardling.exe`, and you would start
whatever was put there.

## What Hoardling does with the permissions

It looks at the folder at each start, before it reads anything from it:

- **It is private already.** Nothing is changed. This is the usual case.
- **It is private, but holds files that others can open.** On Windows a file keeps its
  permissions when you move it here from another folder of the same drive. Hoardling looks at
  what lies directly in the folder and in `themes`. If others can open any of it,
  everything in the folder is closed to them, and Hoardling tells you.
- **It is new or empty.** It is made private: only your account can open it. An
  administrator can still take it over.
- **Other accounts can open it, and it holds your clips or settings.** It is closed to them,
  with all that is in it, and Hoardling tells you once. Look through your settings
  and programs then, because someone may have changed them. Restart the computer once too: a
  program of another account that had a file open before can still read it until it ends. If a
  file cannot be closed, Hoardling names it and does not start. Such a file belongs to an
  administrator, or it is locked in the Finder.
- **It belongs to another account, or holds a file of one.** Hoardling reads nothing from it
  and does not start. If the folder is yours, make your account its owner and give it full
  control, with everything in it. This happens with an NTFS drive that you use on two
  computers, because each has its own accounts. If it is not yours, choose another folder. If
  it is only a file that you do not know, move it out of the data folder. Later starts notice
  such a file directly in the folder and in `themes`.
- **You may write to it but not change its permissions.** Hoardling uses it and tells you at
  each start, unless it holds a file of another account. Make your account the owner of the
  folder, with everything in it, or choose another folder. If you do this only for the folder
  itself, Hoardling cannot close the files in it and does not start.
- **It holds only other files.** Hoardling leaves it alone and does not start, because closing
  it would take those files away from the people who share them. Choose a new folder.
- **It is a whole drive, such as `D:\` or `/Volumes/Stick`.** Hoardling does not start, because
  all of the drive would be closed to others. Choose a folder on it.
- **It is on a server,** as some companies set it up for `%APPDATA%`. Hoardling does not start
  there, because that can damage the history: set `HOARDLING_DATA` to a folder on this computer,
  or use the portable copy.
- **The drive cannot keep files private,** such as a USB stick with FAT or exFAT. Hoardling
  works there and tells you at each start. Everyone who gets hold of the drive can read your
  clips. Programs that the settings name are started there too.
- **Hoardling runs as administrator and other accounts can open the folder.** It does not
  start. Start it once without administrator rights. It then closes the folder, or says what
  to do. As administrator it changes no permissions at all, because another program of yours
  could use that to open a protected place.

`hoardling quit` ends a running Hoardling in all of these cases.

A symbolic link or a junction in place of the data folder is followed, and the folder it leads
to is closed. If you change the link while Hoardling runs, it stays with the old folder until
the next start. Links inside the data folder are kept, and what they lead to is not changed. The
file `sync.key` must not be one. A hard link is another name for the same file, so a file with
a second name elsewhere is closed under both names.

On a Mac, Hoardling sets the ordinary permissions. If you gave someone access with an access
list (`chmod +a`), it stays. `chmod -RN` with the path of the folder removes such lists.

Permissions do not protect a drive that somebody takes away. Whoever is administrator on
another computer can read your clips from an NTFS drive too.

Two accounts cannot share one data folder. To have the same clips on two accounts or
computers, use [sync](sync.md), or "Export clips" to take some along as a file.

Sync keeps the key of this computer in `sync.key`, the paired computers in `peers.toml` and the files
it has received in `received`. Whoever has a copy of the folder, as in a backup of the drive or on a
lost stick, can pose as this computer to the paired ones until you use "Forget a computer" there.

The empty file `hoardling.db.lock` beside the history keeps a second Hoardling away while a backup is
restored or the encryption changes. It stays there.

An encrypted history needs the file `hoardling.db.key` beside it. That holds the key of the history, which
only your password opens, and your login, Touch ID or Windows Hello if you have turned one of them on.
Those three work on this computer alone, so on another one you need the password. If the key file is lost,
nobody can open the history again. While Hoardling still has it open, it says so and offers to
turn the encryption off, which saves the clips. If the file comes back, for example from the trash, all is
as before.

The line `encrypted_database` in the settings file changes nothing. If the history is encrypted follows
from the history itself.

If you have encrypted the history, turn the encryption off before you go back to an older Hoardling:
0.1 cannot open an encrypted history.

## Backups

Scheduled backups go into a folder you choose. Hoardling does not change who can open that
folder, but on a drive of your own computer only you can open the backup files in it. There
are four exceptions:

- On a drive that cannot keep files private, everyone can open them.
- While Hoardling runs as administrator, they have the permissions of their folder.
- On Windows, backups on a network drive have the permissions of their folder. Your account
  can have another identity on that computer, and a file that only lets in the one from here
  could not be opened by you either.
- On a Mac, a backup takes over the access list (`chmod +a`) of its folder if that list is meant
  for new files too, and the accounts in the list may then be able to open it.

To restore a backup from an NTFS drive on another computer, make your account there its owner
and give it full control first.

A backup holds no text that you have deleted. So Hoardling makes none while clips you deleted can
still be brought back with undo, or are still being cleared out of the history. Only if the file of
the history is damaged can parts of deleted text stay in it for good, and then in a backup as well.

A backup is first written into the data folder as `backup-copy` and copied from there, so that
somebody who can change files in the backup folder never gets what is in it. The drive with the
data folder therefore needs free space for one more copy of the history. If there is too little,
no backup is made, the older ones stay, and Hoardling tells you. `backup-copy` is deleted as soon
as the backup is done, or at the next start if Hoardling was ended in between. The backup folder can
then hold an unfinished backup that ends in `.db.tmp`, which can be your whole history. It is deleted
at the next start too, unless you switched backups off or chose another folder before that. Then
delete it yourself.

If others can write to the folder, they can put files there that are named like your backups.
Hoardling keeps a list of the backups it made, in the file `backup-id` in the data folder. It
neither counts nor deletes a file that is not on this list, that is a link or that belongs to
another account, and tells you that there is one.

A backup stays on the list until Hoardling itself deletes it. So you can use two sticks in turn, or
go back to a folder you had before: the number of backups to keep holds for each folder by itself,
and Hoardling deletes the older ones there with the next backup it makes there. A backup that you
move away counts again when you put it back.

If you want your old backups in another folder, move them there, do not copy them. Once Hoardling has
deleted one of two copies, the other is no longer on its list and stays until you delete it.

If you use one data folder on two computers in turn, such as a portable copy, each computer counts
and deletes only the backups it made. The same folder with another path counts as another computer
too, for example when a stick gets another drive letter. Backups from the old path then stay until
you delete them or the path is the old one again.

When you restore, you can choose any file in the folder that is named like a backup, on the list
or not. Links and files of another account are left out. But a drive with FAT, such as many USB
sticks, keeps no owners, and on a network drive Hoardling cannot be sure of them. Somebody who can
write there can add a history of their own, and Hoardling may even propose it, as the newest one or
as the one from before clips were lost. So choose a backup there only if you know its date and its
number of clips.

A backup is copied into the data folder and checked there before it takes the place of your
history, which needs free space for that copy. The history from before is never deleted. It stays
in the data folder as `hoardling.db.kept-` and a time. Files that begin with `hoardling.db.restore`
are there while a backup is restored. If Hoardling was ended in the middle, the next start finishes
the restore or deletes them.

## Pictures pasted as a path or dragged

When you paste the path of a picture, or drag a picture out of the window, Hoardling first writes the
picture to a PNG file in a folder of its own. Only your account can open that folder.

| Copy | Folder |
| --- | --- |
| Installed on Windows | `%USERPROFILE%\.hoardling\pasted` |
| Installed on macOS | `~/Library/Caches/cc.tinywifi.hoardling/pasted` |
| Portable, or with `HOARDLING_DATA` set | `pasted`, in the data folder |

The file goes when its clip is gone for good, when you clear the history, and at the latest 7 days
after you last pasted or dragged it. If you let go of a drag where nothing takes it, the file goes at
once. If the clip is one that goes after one paste, the file stays for an hour, so that the other app
can read it, unless you clear the history or quit Hoardling before that. Files are only removed while
Hoardling runs.

These files are never encrypted. If your history is, they all go when it is locked and when you quit
Hoardling. If Hoardling was ended before that, they go at the next start.

A file that you change, for example in a picture editor, is yours: Hoardling leaves it there, also
when an encrypted history is locked, and pasting the same picture again makes a new file. Only
uninstalling Hoardling together with your clips removes the whole folder. On a drive that cannot keep
files private no such file is written, and Hoardling tells you.

## Files you export

A file that you export to a place you chose gets the permissions of any new file there. This
holds for exported settings and pictures. Exported settings
hold your rules for what is not recorded, so choose a folder of your own if others should not
read them.

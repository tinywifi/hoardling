# The data folder

The data folder holds your clips, settings, scripts and themes. The settings and scripts can
start programs. So whoever can read the folder can read your clips, and whoever can write
there can run programs as you.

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
- **It is new or empty.** It is made private: only your account can open it. An
  administrator can still take it over.
- **Other accounts can open it, and it holds your clips or settings.** It is closed to them,
  with all that is in it, and Hoardling tells you once. Look through your settings, scripts
  and programs then, because someone may have changed them.
- **It belongs to another account, or holds a file of one.** Hoardling reads nothing from it
  and does not start. If the folder is yours, make your account its owner. This happens with
  an NTFS drive that you use on two computers, because each has its own accounts. If it is not
  yours, choose another folder.
- **It holds only other files.** Hoardling leaves it alone and does not start, because closing
  it would take those files away from the people who share them. Choose a new folder.
- **The drive cannot keep files private,** such as a USB stick with FAT or exFAT. Hoardling
  works there and tells you at each start. Everyone who gets hold of the drive can read your
  clips. Scripts and programs from the settings run there too, if you turned them on.
- **Hoardling runs as administrator and other accounts can open the folder.** It does not
  start. Start it once without administrator rights, and it closes the folder.

A link in place of the data folder is followed, and the folder it leads to is closed. Links
inside the data folder are kept, and what they lead to is not changed.

Two accounts cannot share one data folder. To have the same clips on two accounts or
computers, use [sync](sync.md).

## Backups

Scheduled backups go into a folder you choose. Hoardling does not change who can open that
folder, but only you can open the backup files in it. On a drive that cannot keep files
private, everyone can open them. To restore a backup from an NTFS drive on another computer,
make your account there its owner first.

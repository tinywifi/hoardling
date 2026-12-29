# Checks by hand

These are the checks that only a person at a real desktop can make. Make them
before each release, with the release build.

They take more than half an hour for each system. Each system starts with "First":
the checks where a fault would lose or leak something. If time is short, do those
and the sync checks, and write down what was left out.

A feature that the build does not have yet cannot be checked. Write that beside
the box.

## You need

- A Windows 10 or 11 computer and a Mac, on the same network, each with a second
  monitor set to a different scaling.
- A password manager, a phone or second Apple device for the Mac, and a USB stick
  formatted as FAT or exFAT.
- Notepad or TextEdit, a browser, a word processor, a terminal, VS Code or
  another editor, a remote desktop session to a third machine, and Ditto with
  some history on Windows.
- A second Windows account without administrator rights.

Use made-up passwords and texts throughout. The window opens with Alt+Shift+V
(Option+Shift+V on a Mac) unless you change it.

# Windows

## First: installing and keeping things private

- [ ] Run the installer as an ordinary user. **Expected:** it asks for no
  administrator password, and Hoardling starts and shows its tray icon.
- [ ] Copy a password in your password manager. **Expected:** it is not in the
  history.
- [ ] Add the browser's private window to the windows to leave out, and copy from
  it. Then copy from a normal window. **Expected:** only the second copy is kept.
- [ ] Add an app to leave out, pick a program installed from the Store, and copy
  from it. **Expected:** nothing is kept, also after that program has been
  updated.
- [ ] Turn on clearing the clipboard after a few seconds, with Windows clipboard
  history on. Copy something and wait. Then copy something, and copy a second
  thing at once that Hoardling leaves out. **Expected:** the first is cleared; the
  second is still on the clipboard.
- [ ] Turn on wipe after one paste for a clip and paste it. **Expected:** it
  pastes once and is gone from the history.
- [ ] Keep a second account out of a portable copy:
  1. As an administrator, make the folder `C:\HoardlingTest`. In a command prompt run
     `icacls C:\HoardlingTest /grant *S-1-5-32-545:(OI)(CI)M`, so that every account can
     change it. Unpack the portable zip there.
  2. In your own account, not as administrator, start it, copy something and quit it. Then
     run `icacls C:\HoardlingTest\data`. **Expected:** one line of permissions, for your
     account, ending in `(F)`.
  3. Sign in to the second account. Open `C:\HoardlingTest\data` in Explorer, and in a
     command prompt run `type C:\HoardlingTest\data\settings.toml`,
     `type C:\HoardlingTest\data\hoardling.db` and
     `echo x > C:\HoardlingTest\data\x.txt`. **Expected:** "Access is denied" each time.
  4. Still there, start `C:\HoardlingTest\hoardling.exe`. **Expected:** it says that it
     cannot use the folder, and does not start.
  5. Still there, make `C:\HoardlingTest\theirs`, and in it a text file `settings.toml`.
     Back in your account, run `set HOARDLING_DATA=C:\HoardlingTest\theirs` in a command
     prompt, and start Hoardling from it. **Expected:** it says that the folder belongs to
     another account, and does not start.
  6. In your account, run `icacls C:\HoardlingTest\data /grant *S-1-5-32-545:(OI)(CI)M`
     and start the portable copy twice. **Expected:** the first time it says that the folder
     was open and is closed now, the second time nothing, and step 3 gives the same again.
  7. Quit Hoardling. Make a folder `C:\HoardlingOpen`, run
     `icacls C:\HoardlingOpen /grant *S-1-5-32-545:(OI)(CI)M`, and copy `settings.toml` from
     `C:\HoardlingTest\data` into it. Then move that copy back over the old file, and start
     Hoardling. **Expected:** it says again that it closed the folder.
  8. Let Hoardling run and give everybody access again, as in step 6. From the second
     account, make the file `C:\HoardlingTest\data\theirs.txt`. In your account, start the
     portable copy again. **Expected:** it names the file and does not start. Then run
     `C:\HoardlingTest\hoardling.exe quit`. **Expected:** the Hoardling that ran has ended.
     Delete `theirs.txt` and start Hoardling. **Expected:** it says that it closed the folder.
- [ ] Change a link under a Hoardling that runs as administrator. In a command prompt run
  `mklink /J C:\HoardlingLink C:\HoardlingTest\data` and make the folder
  `C:\HoardlingOther`. In a command prompt of the administrator, run
  `set HOARDLING_DATA=C:\HoardlingLink` and start Hoardling. In the first prompt, run
  `rmdir C:\HoardlingLink` and `mklink /J C:\HoardlingLink C:\HoardlingOther`. Then change a
  setting. **Expected:** `C:\HoardlingOther` stays empty.
- [ ] On a shared folder of another computer that is not in the same domain, choose a folder for
  scheduled backups and wait for one. **Expected:** the backup is made, and you can open and
  delete the file.

## First: pasting into the right place

- [ ] Paste a clip into Notepad, the browser's address bar, the word processor,
  the terminal and the editor. **Expected:** each gets the whole text once. No
  menu or Start menu opens, and no stray "v" appears.
- [ ] Do the same while you keep the keys of the hotkey held a little too long.
  **Expected:** the same.
- [ ] Paste into the remote desktop session. **Expected:** the right text arrives.
- [ ] Press Tab and Enter for the settings, close them with the mouse, click into Notepad and press the
  hotkey, with its keys held a little. **Expected:** the window stays open, and nothing is pasted.
- [ ] Set a wait before pasting of 3 seconds. Paste, and switch to another window
  during the wait. **Expected:** nothing is pasted there, and Hoardling says so.
- [ ] Paste again with the wait, and copy a password in the password manager
  during it. **Expected:** the password is not pasted and Enter is not pressed.
- [ ] Choose three clips to paste one after another. Press the key twice quickly,
  in two different windows. **Expected:** no clip is skipped or lost.
- [ ] Paste and press Enter into a terminal with a text of several lines.
  **Expected:** nothing runs that you did not mean to run.
- [ ] On macOS, paste and press Enter into a program that asks before it pastes several lines,
  such as iTerm2. **Expected:** the question stays open, and Hoardling says that Enter was not
  pressed. Then do the same with one line in the browser, the terminal, the editor and a chat
  program. **Expected:** Enter is pressed in each of them.
- [ ] Use "Type the clip" into a password field and into the remote console.
  **Expected:** the exact text. Escape stops it, and switching windows stops it.
- [ ] Switch on a Japanese or Chinese input method and type a clip. **Expected:**
  Hoardling refuses before the first key.
- [ ] On Windows, keep a small window set to stay on top, work in Notepad, click
  the tray icon (also from the hidden icons) and pick a clip. **Expected:** it
  arrives in Notepad, not in the window on top.
- [ ] Do the same with "Open" in the menu of the tray icon. **Expected:** the
  same.
- [ ] Copy a very large range in the spreadsheet. Go to Notepad at once, press the
  hotkey and Enter, click into another window and press the hotkey again.
  **Expected:** nothing is pasted into the other window, and Hoardling says that
  the clip was not pasted.
- [ ] Copy a very large range in the spreadsheet, pause recording at once, copy a
  password and end the pause. **Expected:** the password is not in the list, and
  the next copy is.
- [ ] Pause recording, copy a few cells with a secret word in Excel, end the pause, paste them into
  Notepad, and then paste any clip from Hoardling. **Expected:** the secret word is not in the list.
- [ ] Pause recording, copy a few cells with a secret word in Excel, end the pause and close Excel.
  Do the same with a text and a picture in Word. Then do it in Firefox without a pause, with a page
  whose window title is left out. **Expected:** the secret word is not in the list, and Hoardling
  does not say a second time that a copy was left out.
- [ ] Copy a few cells in Excel, delete the clip in Hoardling and close Excel. Do the same in Word.
  **Expected:** the clip does not come back.
- [ ] Copy five different cells one after the other in Excel and close it right after the last one.
  Do the same with five words in Word. **Expected:** every copy is in the list once.
- [ ] Press the paste key with an administrator window in front, with elevated
  mode off. **Expected:** the clip is on the clipboard and Hoardling says to press
  Ctrl+V.
- [ ] Give keys to "Copy to buffer 1" and "Paste from buffer 1". Copy a word, select another one in
  Notepad, the browser, the word processor and an app that shows pages with WebView2, such as Teams
  or the new Outlook, and press the first key in each. **Expected:** Ctrl+V still pastes the first
  word, the second key pastes the other one, and only the first is in the list.
- [ ] Press the first key and then Ctrl+C with another selection in the same app, as fast as you can.
  **Expected:** the copy is on the clipboard and in the list.
- [ ] Run `ping -t localhost` in Windows Terminal and in a console window, and press the first key with
  nothing selected. **Expected:** it goes on, and Hoardling says that nothing was copied. Then select
  a few lines and press it again. **Expected:** the lines are in the buffer.
  **Known:** a console window that another program has opened, such as Python, gets Ctrl+C, which
  ends that program.

## First: keys, sleep and nothing lost

- [ ] Put the computer to sleep, wake it, press the hotkey in Notepad, and copy
  something. Do this once on a laptop with modern standby. **Expected:** the
  window opens and the copy is in the history.
- [ ] Copy a large range in Excel, then copy ten short things quickly.
  **Expected:** Excel never hangs, and every copy is there once.
- [ ] Turn on Windows clipboard history, copy something, and paste it from
  Hoardling. **Expected:** it pastes; the history of Hoardling gets no double
  entry.
- [ ] Import from Ditto while Ditto is running. **Expected:** the counts make
  sense, groups and dates are right, pictures are right, and Ditto still works.
- [ ] Start Hoardling a second time. **Expected:** the running one shows its
  window.
- [ ] Sign in to the same account in a second session (remote desktop) and start
  Hoardling there. **Expected:** it says that it already runs in another session.

## First: the locked history

Do this with a data folder that you do not need any more.

- [ ] Copy something, then turn on "Encrypt the history" with a made-up password. Open the data
  folder. **Expected:** the page says that the history is encrypted, `hoardling.db.key` is there, and a
  text editor finds none of your copies in any file of the folder.
- [ ] Choose "Lock the history now" in the menu of the tray icon. Copy something. Put the computer to
  sleep and wake it. **Expected:** a notice says once that nothing is recorded, and the window asks
  for the password. After the right password the clips are there, without the copy from meanwhile.
- [ ] Unlock it, put the computer to sleep and wake it. **Expected:** the history is still open.
- [ ] Give "Lock the history now" a key, open the command list and press that key. Unlock the history,
  begin an export of all clips and press the key while it runs. **Expected:** each time a notice says that
  the history is locked. The second one also says that the export was cancelled, and there is no file.
- [ ] Turn on "Unlock at login" and restart the computer. **Expected:** the clips are there, and nobody
  asks for a password. "Lock the history now" still asks for it.
- [ ] Turn on "Touch ID or Windows Hello". **Expected:** Windows asks three times, each time in front of
  Hoardling, and the switch is on after that. "Unlock at login" is off.
- [ ] Lock the history and open the window. **Expected:** Windows asks by itself. Press Cancel: the field for
  the password is there and works. Lock it again and use the finger, the face or the PIN: the clips are
  there.
- [ ] Do the last check once with "Stay above other windows" on, once as administrator and once over remote
  desktop. **Expected:** the question is never behind the window of Hoardling. Where Windows cannot ask, the
  password opens the history.

## First: elevated mode, Win+V, the installer again

- [ ] In a normal administrator account, the elevated mode switch can be turned
  on. **Expected:** it is offered, with no note that an administrator account is
  needed.
- [ ] Turn elevated mode on and accept the prompt. **Expected:** the prompt is in
  front, the history is the same, and pasting into an administrator window works.
- [ ] Turn it on again and decline the prompt. **Expected:** Hoardling stays
  running as before and nothing is reported as an error.
- [ ] In the account without administrator rights, try elevated mode and type an
  administrator's password. **Expected:** Hoardling does not end up showing the
  administrator's history instead of yours.
- [ ] Turn on "Open with Win+V" with Windows clipboard history on, sign out and
  in, and press Win+V. Repeat with clipboard history off. **Expected:**
  Hoardling opens. Note whether Win+Ctrl+V and Win+Shift+V still work.
- [ ] Turn the switch off, sign out and in. **Expected:** Win+V opens the Windows
  panel again.
- [ ] Turn on start at login and restart. **Expected:** Hoardling is in the tray
  and no window opens. Then switch it off in Task Manager under startup apps:
  Hoardling's settings say that Windows has switched it off.
- [ ] On macOS 13 or later, turn on start at login. In the System Settings under General and
  Login Items, switch Hoardling off in the list of what may run in the background, and start
  Hoardling again. **Expected:** its settings say that the system has switched it off.
- [ ] Turn Win+V on again, then uninstall with the box for deleting clips not
  ticked. **Expected:** the clips are still there and Win+V works for Windows.
- [ ] Install again and uninstall with the box ticked. **Expected:** the clips
  and settings folder is gone, or the uninstaller names what stayed.
- [ ] Start the portable copy from the USB stick. **Expected:** it works, or says
  clearly what does not work on such a drive.

## The rest: screen and window

- [ ] With the second monitor left of or above the main one and at another
  scaling, open the window in each place setting (at the text cursor, at the
  pointer, centred, last place) in Notepad, the word processor, Firefox, the
  editor, the terminal, a right-to-left program and an administrator window.
  **Expected:** always fully visible, the right size, near the cursor where the
  program reports one.
- [ ] Put the taskbar on another side and hide it automatically. **Expected:** the
  window is never under it.
- [ ] Unplug the second monitor, open the window, plug it in again. **Expected:**
  it opens on screen, and its saved place on the second monitor is used again.
- [ ] Change the scaling from 100 % to 150 % while Hoardling runs. **Expected:**
  tray icon, window and notices are sharp.
- [ ] Open the window over a full-screen program, over the remote desktop, and
  over a program that stays on top. **Expected:** it is in front and has the
  keyboard. It has no taskbar button.
- [ ] Open the window and type at once. **Expected:** the text is in the search
  field. Escape closes the window and you are back where you were.
- [ ] Pause recording, end Explorer in Task Manager and start it again. Repeat
  with the tray icon hidden. **Expected:** the icon returns in its paused look; a
  hidden one stays hidden.

## The rest: keys

- [ ] Set F9 as a hotkey, press it in another program, then remove it.
  **Expected:** it works, and the other program gets F9 back. F12 is refused.
- [ ] In the key recorder try AltGr, a number pad key with Num Lock on and off,
  PrintScreen, and a key on a non-US layout. **Expected:** each is shown as it is
  printed on the keyboard, or refused with a reason.
- [ ] Try to record a key that Hoardling already uses. **Expected:** it is shown
  as taken and its action does not run.
- [ ] In the recorder press Alt+F4 and the hotkey that opens the window, then hold
  Escape. **Expected:** the window stays open each time, and Escape closes only
  the recorder.
- [ ] On a German keyboard record a hotkey with Y, one with Ö, and a key for the
  window with Z. **Expected:** the list, the footer and the command list name them
  as they are printed, and each works.
- [ ] Take over Win+V, put a remote desktop on the list of programs that get the
  hotkeys themselves, and press Win+V and another hotkey in it. **Expected:** they
  reach that program. In front of any other one they are Hoardling's again.
- [ ] Give a hotkey to a clip, a group and “Pause recording”, let the computer
  sleep and wake it. **Expected:** all of them still work, and the list of the keys
  shows none in red.

## The rest: reading and looks

- [ ] Start Narrator, open the window and move with the arrows. **Expected:** the
  selected clip and the descriptions of settings are read out. A notice for a new
  copy is announced.
- [ ] Turn on high contrast, then set the text size in Windows to 200 %.
  **Expected:** everything is readable and nothing is cut off.
- [ ] Switch between light and dark while Hoardling runs. **Expected:** it
  follows.
- [ ] Type with an input method in the search field. **Expected:** Enter and
  Escape end the composition and do not paste or close.
- [ ] Copy emoji, Arabic or Hebrew and Chinese text. **Expected:** shown
  correctly in list and preview. Cursor placement in a right-to-left template is
  right.
- [ ] Turn on the notice for new copies, start a copy a few seconds later from a
  terminal and lock the screen at once. **Expected:** nothing shows on the lock
  screen.
- [ ] Read text in a very wide screenshot and in a long scrolled one.
  **Expected:** the text is right and in order.

## The rest: other programs

- [ ] Turn on recording of window titles and page addresses. Copy from a browser,
  a Store app, a dictation tool, a password add-on and the remote desktop.
  **Expected:** the preview names the right program, or says that it is a guess.
- [ ] Turn on "Remove trackers on copy" and "Use cleaned text everywhere", and start another clipboard
  manager. Copy an address with `?utm_source=x` in the browser, wait two seconds and paste it into
  another app without Hoardling. **Expected:** it comes without the trackers, Hoardling has one clip of
  it, and the other manager does not get one entry after another.
- [ ] Copy a file in Explorer and use paste path, paste name and open folder.
  **Expected:** right results.
- [ ] Copy a picture and press Shift+Enter with a terminal and with Notepad in
  front, then hold Ctrl and double-click it. **Expected:** the path of a file each
  time, and the file opens.
- [ ] Copy a file in Explorer, paste its clip from Hoardling into another folder.
  **Expected:** the file arrives there. Also run `cargo test -p
  hoardling-sys --test windows_clipboard -- --ignored --nocapture file_manager`
  and write down the formats it lists.
- [ ] Drag a text, a picture and a copied file out of the window into Word, the browser, a mail and a
  folder, each once alone and once with Shift held from the start. **Expected:** the clip arrives, or
  with Shift the path or only the text; in a folder a text becomes a `.txt` file, and the copied file
  stays where it was. The window closes after each, and stays open after Escape.
- [ ] Press the hotkey while you drag files in Explorer, and drop them on the window. **Expected:** the
  hint appears, and the files are in the history once.
- [ ] Drag a clip, and lock Windows, or let a program ask for administrator rights, before you let go.
  **Expected:** nothing gets the clip.
- [ ] Edit a clip in another program: Notepad from the Store, VS Code that is
  already running, and an image editor. Save twice. Then quit Hoardling while one
  is open. **Expected:** each save comes back; quitting warns.
- [ ] Export as CSV with a clip that starts with `=` and one that holds `;=1+1`,
  and open it in Excel. **Expected:** nothing is computed.
- [ ] Save a picture clip from a group as a file, and back up to a network share
  and to the stick. **Expected:** the files open, or the error names the cause.

# macOS

## First: installing and permissions

- [ ] Open the disk image and drag Hoardling to Applications. Start it.
  **Expected:** the only warning is the expected one for an unsigned or
  notarised app.
- [ ] Paste without having given the Accessibility permission. **Expected:** the
  clip is on the clipboard and Hoardling says so.
- [ ] Give the permission and paste again, without restarting. **Expected:** it
  pastes.
- [ ] Watch for prompts during all of these checks. **Expected:** Screen Recording
  is never asked for.
- [ ] On macOS 15.4 or later, set "Paste from Other Apps" for Hoardling to deny,
  and copy. **Expected:** Hoardling says why nothing is recorded, and pasting your
  own clips still works.

## First: keeping things private

- [ ] Copy a password in your password manager. **Expected:** not in the history.
- [ ] Add that app to leave out, and copy from it, also from its small panel that
  does not take the front. **Expected:** nothing is kept.
- [ ] Add an app to leave out, copy in it and switch away at once.
  **Expected:** nothing is kept.
- [ ] Add a window title to leave out. Copy from that window, with the permission
  and without it. **Expected:** with it, nothing is kept; without it, the settings
  say that the rule does not work.
- [ ] Copy on the phone and let it arrive on the Mac, with one app on the list to
  leave out, then with "only these apps" set. **Expected:** kept in the first
  case, not kept in the second.
- [ ] Turn on "Remove trackers on copy" and "Use cleaned text everywhere", and start another clipboard
  manager. Copy an address with `?utm_source=x` in the browser, wait two seconds and paste it into
  another app without Hoardling. **Expected:** it comes without the trackers, Hoardling has one clip of
  it, and the other manager does not get one entry after another.
- [ ] Turn on clearing the clipboard after a few seconds and copy. **Expected:**
  the clipboard is empty afterwards, but not if you copied something newer.

## First: pasting into the right place

- [ ] Paste into TextEdit, Safari, the word processor, Terminal and the editor,
  also with the window hotkey held a little long. **Expected:** the whole text
  once, in the program you came from.
- [ ] Do this on macOS 14 or later, starting with Hoardling not in front.
  **Expected:** the other program comes back and gets the paste.
- [ ] Paste into the remote desktop session and a virtual machine. **Expected:**
  the right text.
- [ ] Set a wait before pasting and switch apps during it. Then copy a password
  during it. **Expected:** nothing is pasted in either case.
- [ ] Copy a very large range in the spreadsheet, choose a clip for one text
  document at once, and click another document of the same app within two seconds.
  **Known:** the clip can go into the second one, since only apps are told apart
  here. Note whether it does.
- [ ] Use a Dvorak, a French and a Japanese keyboard if you have them, and paste.
  **Expected:** it pastes and nothing else happens.
- [ ] "Type the clip" into a password field, a remote console and Spotlight, with
  Accessibility on and Input Monitoring off. **Expected:** the exact text or a
  refusal; Escape stops it; a change of app stops it.
- [ ] Turn on one input source per document, have a Japanese input method in the
  target, and type a clip. **Expected:** refused before the first key.
- [ ] Give keys to "Copy to buffer 1" and "Paste from buffer 1". Copy a word, select another one in
  TextEdit, Safari, the word processor and Terminal, and press the first key in each. **Expected:**
  Cmd+V still pastes the first word, the second key pastes the other one, and only the first is in
  the list.
- [ ] Press the first key and then Cmd+C with another selection in the same app, as fast as you can.
  **Expected:** the copy is on the clipboard and in the list.

## First: sleep, login and nothing lost

- [ ] Sleep, wake, press the hotkey in TextEdit and copy something.
  **Expected:** the window opens and the copy is there.
- [ ] Copy something while the menu of the tray icon is held open, and copy ten
  things quickly. **Expected:** the last copy is always there.
- [ ] Copy a full screenshot of a large display. **Expected:** it is kept as a
  picture.
- [ ] Turn on start at login, log out and in. **Expected:** it starts without a
  window. Switch it off in System Settings: Hoardling says so.
- [ ] Turn on start at login while running the app straight from Downloads.
  **Expected:** it still starts at the next login, or says that it cannot.
- [ ] Follow the steps to delete the app in the release notes. **Expected:**
  nothing is left that starts or holds clips.

## First: the locked history

Do this with a data folder that you do not need any more.

- [ ] Copy something, then turn on "Encrypt the history" with a made-up password. Open the data
  folder. **Expected:** the page says that the history is encrypted, `hoardling.db.key` is there, and a
  text editor finds none of your copies in any file of the folder.
- [ ] Choose "Lock the history now" in the menu of the tray icon. Copy something. Put the computer to
  sleep and wake it. **Expected:** a notice says once that nothing is recorded, and the window asks
  for the password. After the right password the clips are there, without the copy from meanwhile.
- [ ] Unlock it, put the computer to sleep and wake it. **Expected:** the history is still open.
- [ ] Give "Lock the history now" a key, open the command list and press that key. Unlock the history,
  begin an export of all clips and press the key while it runs. **Expected:** each time a notice says that
  the history is locked. The second one also says that the export was cancelled, and there is no file.
- [ ] Turn on "Unlock at login" and restart the computer. **Expected:** the clips are there, and nobody
  asks for a password. "Lock the history now" still asks for it.
- [ ] Turn on "Touch ID or Windows Hello". **Expected:** the Mac asks once, says that Hoardling is trying to
  open your clipboard history, and offers no password of the Mac.
- [ ] Lock the history and open the window. **Expected:** the Mac asks by itself. Press Cancel: the field
  for the password is there and works. Lock it again and use the finger: the clips are there.
- [ ] Add a finger in the system settings and lock the history again. **Expected:** the finger does not open it
  any more, Hoardling says so, and the password does. Turn the switch on again and remove the
  new finger.
- [ ] Close the lid with an outside screen and open the window. **Expected:** the password opens the history.

## The rest: screen, keys and looks

- [ ] Put a second screen above, below and left of the main one, one Retina and
  one not. Open the window at the text cursor in TextEdit, Safari, Chrome and an
  Electron app, with the permission and without. **Expected:** fully visible, near
  the cursor or at the pointer, and no prompt. Try the first opening after a
  start too.
- [ ] With a notch, an automatically hidden menu bar and Dock. **Expected:** the
  window is never under them.
- [ ] Open the window above a full-screen app and on another Space.
  **Expected:** it appears there with the keyboard, and Escape returns you.
- [ ] Switch between light and dark, and pause. **Expected:** the menu bar mark
  stays readable and gets dimmer. Hide it and show it: the gap closes and the menu
  works.
- [ ] Drag a text, a picture and a copied file out of the window into Pages, the browser, a mail and a
  folder in the Finder, each once alone and once with Shift held from the start. **Expected:** the clip
  arrives, or with Shift the path or only the text; in a folder a text becomes a text clipping, and the
  copied file stays where it was. The window closes after each, and stays open after Escape.
- [ ] Press the hotkey while you drag files in the Finder, and drop them on the window. **Expected:** the
  hint appears, and the files are in the history once.
- [ ] Set a hotkey, including one the system already uses. **Expected:** the one
  in use is refused with a reason.
- [ ] Hide the menu bar icon, then open Hoardling from the Finder, Spotlight and the Applications
  folder in the Dock. **Expected:** the window opens each time with the keyboard, and a clip goes
  into the app that was in front before.
- [ ] In the recorder press Command+Q and the hotkey that opens the window, then
  hold Escape. **Expected:** Hoardling keeps running with its window open, and
  Escape closes only the recorder.
- [ ] On a German keyboard record a hotkey with Y, one with Ö, and a key for the
  window with Z. **Expected:** they are named as they are printed, and each works.
- [ ] Put a program on the list of those that get the hotkeys themselves, and
  press a hotkey in it. **Expected:** that program gets it. In front of any other
  one it is Hoardling's again, also after the Mac was asleep.
- [ ] Start VoiceOver and move through the list and the settings. **Expected:**
  clips, descriptions and notices are read.
- [ ] Turn on increase contrast and larger text. **Expected:** readable, nothing
  cut off.
- [ ] Turn on the notice for new copies and lock the screen just before a copy
  arrives. **Expected:** nothing shows on the lock screen.
- [ ] Read text in a picture, also with a system language other than English.
  **Expected:** right text, or a message that helps.
- [ ] Copy a file in Finder, then paste its path, paste its name, open its folder.
  **Expected:** a real path and the real file,
  never a number in place of a name.
- [ ] Copy a picture and press Shift+Return with Terminal in front, then hold Cmd
  and double-click it. **Expected:** the path of a file in the caches folder each
  time, without a space in it, and the file opens.
- [ ] Edit a clip in another program and save twice. Choose a kind of clip that no
  program opens. **Expected:** saves come back; the second case gives a message.
- [ ] If you have an Intel Mac or macOS 11, start the app, paste and read text in
  a picture. **Expected:** all work.

# Both systems: the screens of the window

- [ ] Open the settings, type a name into a field and press the hotkey at once.
  Open the window again. **Expected:** the clips are there, and the name is saved.
- [ ] Open each screen from the command list with a double click on its line, also
  on the last line of the list. Set the double-click time of the system to its
  longest first. **Expected:** the second click does nothing on the new screen.
- [ ] On each screen press the hotkey twice within a second, and again after two
  minutes. **Expected:** the clips come back with an empty search, and Enter
  pastes the newest one. After two minutes the memory is as low as it is with the
  clips alone.
- [ ] Press the hotkey while a screen of Hoardling, a file dialog of Hoardling and
  a window with administrator rights are in front. **Expected:** the window opens
  or closes, and nothing is pasted into the wrong place.
- [ ] Open the settings and click into another program. **Expected:** the window
  stays open behind it. With the clips or the command list it closes.
- [ ] Turn on scripts, choose "Run a script", add the example, look at it and let it
  run. Open the folder, edit the script with Shift+Enter, save it, come back and run
  it on a clip. **Expected:** the folder opens with the script marked, the script
  opens in the editor for text, it asks for a yes again after the edit, and the clip
  changes only after another one.
- [ ] Let scripts start programs, list one that needs three seconds and use it in a
  script for copies and in one for pastes. Copy five things quickly, one of them
  from a password manager, and paste. **Expected:** the clips come in the order of
  the copies, no window of the program flashes up, the password never reaches the
  program, and the paste goes into the window that was in front.
- [ ] In the key recorder press Alt+F4, Cmd+Q, Win with a letter, Print Screen, a
  dead key, and a key that was held while the recorder opened. Do it with a
  German, a French and an Arabic keyboard layout. **Expected:** nothing else
  happens, and the key is shown as it is printed or refused with a reason. A
  recorded key works in the window afterwards.
- [ ] Type Japanese and Pinyin with an input method into the search field, into a
  name and into the editor. **Expected:** Enter and the arrow keys belong to the
  input method until the word is done. It is off in a password field.
- [ ] Move the window between two monitors with different scaling, and press Win+Up
  on Windows. **Expected:** every screen stays sharp and nothing is cut off.
- [ ] Shut down with an unsaved edit in the editor, and one second after a copy. **Expected:** the edit and the copy are
  there afterwards, and the history opens.
- [ ] Go through the screens with Narrator and VoiceOver. **Expected:** each one
  says its title once, and the list of clips behind it says nothing.
- [ ] Break the settings file (`theme = [`), then sign out and in with the start at
  login on. **Expected:** no window opens. A few words on the screen say that
  nothing is recorded, the icon has its mark, and a click on it says why.
- [ ] Measure the size of the program and the time until the window opens for the
  first time. **Expected:** close to the numbers in `docs/performance.md`.

# Sync, with both machines

- [ ] Turn sync on on both. **Expected:** Windows asks about the firewall and
  macOS about the local network, each with a clear reason.
- [ ] Pair with the code. Try a wrong code first. **Expected:** the wrong one
  fails and is used up; a new one pairs.
- [ ] Send a text each way. **Expected:** it arrives once. Nothing is accepted on
  a machine where accepting is off.
- [ ] Copy a password, copy from an app on the never-send list, and copy from a
  left-out window, with "Send every copy" on. **Expected:** none arrives.
- [ ] With "Send every copy" on, copy a password from each password manager you have,
  on both systems. Look at the other machine for ten seconds. **Expected:** it never
  shows up, or it goes away again by itself.
- [ ] With "Send every copy" on, use one script for copies that adds a word and one that
  drops what holds a certain word. Copy a text of each kind, and send one back from the
  other machine. **Expected:** the first arrives with the added word, the second does not
  arrive, and the one that comes back is not changed.
- [ ] Change one of these scripts and copy a text before you say yes to it. **Expected:** it is saved
  here and does not arrive, and the notice says both that the script did not run and that the clip was not
  sent. After your yes the next copy arrives.
- [ ] Pause recording on one machine and send it a text. **Expected:** it does not arrive, and the
  message on the other one names the pause as a possible cause.
- [ ] Turn images and files off and copy a picture with text. **Expected:** no
  picture arrives.
- [ ] Send a picture and several files. Open a received program or script.
  **Expected:** they arrive whole, and Windows or macOS warns before opening.
- [ ] Forget the other machine during a large send. **Expected:** the send stops
  and nothing more arrives.
- [ ] Put one machine to sleep, send, wake it, send again. **Expected:** first a
  message that names the cause, then it works.
- [ ] Change the address of one machine. **Expected:** the message says what to do.
- [ ] Keep the Mac's data folder on the stick and turn sync on. **Expected:** it
  refuses and says why.
- [ ] Quit Hoardling on one machine while a large clip is on its way. **Expected:** it
  ends within a few seconds, and the other machine keeps no part of the clip.

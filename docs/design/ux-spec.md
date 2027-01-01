# Bex UX spec

Written 2026-12-23. This is the behaviour contract. How things look is in [`design-language.md`](design-language.md), and pictures are in [`mockups/`](mockups).

- When this document says nothing, do what File Explorer does.
- Text in quotes is the real interface text. Use it as written, with a real ellipsis (…) and curly quotes.
- **Bex** in a Source column marks behaviour that File Explorer doesn't have. **MS** means Microsoft's shortcut page lists it. **Known** means it is how Explorer works to my knowledge, but no page was found that says so: check it on the VM.
- Everything here is v1 unless it says "later".

Contents: [1 Window](#1-window-and-regions) · [2 Keyboard](#2-keyboard) · [3 Selection](#3-selection-and-focus) · [4 Mouse](#4-mouse) · [5 Navigation](#5-navigation-and-the-address-bar) · [6 Search](#6-search-and-the-command-palette) ·
[7 Tabs](#7-tabs) · [8 Navigation pane](#8-navigation-pane) · [9 Command bar](#9-command-bar) · [10 List and views](#10-list-and-views) · [11 Preview](#11-preview-pane-and-quick-look) · [12 Menus](#12-context-menus) ·
[13 File operations](#13-file-operations) · [14 Archives](#14-archives) · [15 S3](#15-s3) · [16 Terminal](#16-terminal-tab) · [17 Storage](#17-storage-tab) · [18 Settings](#18-settings) · [19 Status bar](#19-status-bar) ·
[20 States](#20-loading-empty-and-error-states) · [21 Accessibility](#21-accessibility-and-automation-names)

## 1. Window and regions

From top to bottom: tab strip with caption buttons, navigation row (Back, Forward, Up, Refresh, address bar, search box), command bar, then navigation pane, list and preview pane side by side, then the status bar.

- The navigation pane, the command bar and the row above belong to the window but always show the state of the current tab.
- Each tab keeps its own location, history, selection, scroll position, sort, view, search text and terminal session. Switching tabs restores all of it, and keyboard focus too.
- Pane widths, preview on or off, row height and tab position are the same in every tab and window, and remembered.
- View, sort, grouping and column widths are remembered per folder. A folder without its own settings uses the default: Details, by name. Downloads starts grouped and sorted by date modified, newest first.
- At the first start a card at the bottom of the content offers to open Bex with Win+E: see [section 18](#the-card-at-the-first-start). It stands in nobody's way and has the keyboard only when somebody goes there.
- A window opens where the last one closed, with the same size and maximized state. If that screen is gone, it opens centered on the main one.
- The window title, seen in the taskbar and Alt+Tab, is the tab title followed by " - Bex".

### Until the window can be drawn

Windows and the graphics driver need a moment before Bex can draw, and much longer after the PC was switched on. Until then the empty window is there: the frame, the strip for the tabs, and the plain surfaces of the panes, with nothing on them.

- It stands where the real window will be: the same place, size, monitor and maximized state, light or dark, with the plain grey that Windows shows for the first moment of Mica, or the plain colour without it. The person sees one window that fills.
- It has no button on the taskbar and is not in Alt+Tab, and nothing in it answers. A click anywhere in it brings Bex to the front: the real window then has the keyboard as soon as it is there.
- Windows lets the real window come to the front unless the person has pressed a key or clicked elsewhere since the start. The program they are in then keeps the keyboard, and the real window opens exactly where the empty one stood: above the programs that this covered, below one that was brought forward since.
- The window doesn't grow or fade in when Bex starts. It is there at once, and what is in it comes in one step.
- It doesn't come when the start is handed to a Bex that runs already, for a window that opens minimized or maximized by its shortcut, with a contrast theme, or when the place of last time can't be read. The window then opens as Windows opens any other.
- It goes when the real window is shown, before the message that [no window can be opened](#when-no-window-can-be-opened), and after 10 seconds. A start that takes longer shows a moment without a window.

### Response times

| Action | Budget |
| --- | --- |
| Any key, click, hover or scroll shows a result | Next frame |
| Local folder of 1,000 items, first rows on screen | Under 50 ms after the press |
| Switching tabs | Next frame, from memory |
| Quick Look appears | Next frame with name and icon, content when it is ready |
| Anything slower than 300 ms | Shows the waiting bar |
| Anything slower than 1 second | Also says what it is doing, and can be stopped with Esc |

These are targets for the build, not measurements.

## 2. Keyboard

### Which part gets the key

1. An open menu, dialog, palette or Quick Look.
2. A text field that is being edited: rename, address bar, search, dialogs. Editing keys such as Delete, Ctrl+A, Ctrl+C and Ctrl+Z then act on text only.
3. A terminal, for everything except the keys in [section 16](#16-terminal-tab).
4. The focused pane.
5. The window.

### Moving around and tabs

| Keys | Does | Source |
| --- | --- | --- |
| Alt+D, Ctrl+L | Edits the address, all of it selected | MS |
| F4 | Edits the address and opens the list of recent locations | MS |
| Alt+Left, Backspace | Back | MS |
| Alt+Right | Forward | MS |
| Alt+Up | Up to the parent folder, with the folder you left selected | MS |
| Enter | Opens the selected items. One folder opens in this tab, several folders each in a new tab | Known |
| Ctrl+Enter | Opens the selected folders in new background tabs | Known |
| Shift+Enter | Opens the selected folders in a new window | Known |
| Ctrl+Shift+Enter | Runs the selected program as administrator | Known |
| Ctrl+N | New window at this location | MS |
| Ctrl+T | New tab, at the end, active | MS |
| Ctrl+W | Closes the tab. On the last tab, closes the window | MS |
| Ctrl+Shift+T | Reopens the last closed tab, with its history | Bex |
| Ctrl+Tab, Ctrl+Shift+Tab | Next and previous tab, in strip order, wrapping | MS |
| Ctrl+1 to Ctrl+8 | That tab. Nothing happens if there is none | MS |
| Ctrl+9 | The last tab, as in browsers. Explorer goes to the ninth | Bex |
| Ctrl+Shift+, | Moves tabs to the side, or back to the top | Bex |
| Ctrl+Shift+Left, Right with focus on a tab | Moves that tab. Up and Down when tabs are on the side | Bex |
| Alt+E | "Open Bex with Win+E", only while the [card of the first start](#the-card-at-the-first-start) offers it | Bex |
| F6, Shift+F6 | Next and previous pane: list, preview, the card of the first start while it is there, tab strip, address bar, command bar, navigation pane | MS |
| Tab, Shift+Tab | Next and previous stop. Each bar, pane and header is one stop, and arrows move inside it | Known |
| Ctrl+Shift+E | Expands the navigation pane to the current folder | MS |
| Ctrl+Shift+P | Command palette | Bex |
| Ctrl+E, Ctrl+F, F3 | Search box | MS |
| Ctrl+` | New terminal tab in this folder | Bex |
| F11 | Full screen | MS |
| F5, Ctrl+R | Refresh | MS for F5 |
| Alt+F4 | Closes the window | MS |
| Win+E | Belongs to Windows and opens File Explorer, unless the person turns on "Open Bex with Win+E" (section 18). Then every press opens a new Bex window, as File Explorer does | |

### In the list

| Keys | Does | Source |
| --- | --- | --- |
| Up, Down, Left, Right | Moves and selects. In Details, Left and Right scroll sideways. In the icon views they go to the item beside, over the end of a line too | MS |
| Home, End | First and last item | MS |
| PageUp, PageDown | Moves by one screen less one row, in the icon views one line. The first press goes to the edge of what is visible | Known |
| Shift with any of these | Selects from the anchor to the new place | MS |
| Ctrl with any of these | Moves focus only | MS |
| Ctrl+Shift with any of these | Adds the range to what was already selected | Known |
| Ctrl+Space | Selects or deselects the focused item | Known |
| Up, Down to a group header | Selects the items of the group. In the icon views Left and Right go there too, over the edge of a group | Known |
| Left, Right on a group header | Closes the group, opens it. Right on an open one goes to its first item | Known |
| Enter on a group header | Closes or opens the group | Bex |
| Space | If the focused item isn't selected, selects it. Otherwise opens Quick Look, and Space again closes it | Bex |
| Ctrl+A | Selects everything. Includes collapsed groups | MS |
| Letters, digits, most punctuation | Type-ahead, described below | Known |
| Esc | See below | |

### Doing things to files

| Keys | Does | Source |
| --- | --- | --- |
| F2 | Renames. Pressed again while renaming, selects the name, then the extension, then both | MS, Known |
| Tab, Shift+Tab while renaming | Saves and renames the next or previous item | Known |
| Delete, Ctrl+D | Moves to the Recycle Bin | MS |
| Shift+Delete | Deletes permanently, after asking | MS |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, paste. A picture or text is pasted as a new file (section 13) | MS |
| Ctrl+Shift+C | Copies the full paths, quoted, one per line | Known |
| Ctrl+Z, Ctrl+Y | Undo and redo the last file operation | MS |
| Ctrl+Shift+N | New folder, ready to be named | MS |
| Alt+Enter | Properties | MS |
| Shift+F10, Menu key | Context menu of the selection, at the focused item. With nothing selected, the folder's menu | MS |

### Views

| Keys | Does | Source |
| --- | --- | --- |
| Alt+P | Preview pane on or off | MS |
| Ctrl+Shift+1, 2, 3 | Extra large, large, medium icons | MS |
| Ctrl+Shift+6 | Details. Bex has no Small icons, List and Tiles, so Ctrl+Shift+4, 5 and 7 do nothing | MS |
| Ctrl+Shift+8 | Details. Bex has no Content view | Bex |
| Ctrl+wheel | Details, then icons from 48 to 256 px, 16 px for each notch. From 48 px back to Details | Bex |
| Ctrl+Plus on the number pad | Fits every column to its content | MS |

Alt+Shift+P is Explorer's details pane. Bex has one pane, so it does the same as Alt+P.

### In the navigation pane

Up and Down move the focus without opening anything. Enter or Space opens. Right expands, or goes to the first child. Left collapses, or goes to the parent. Ctrl+Enter opens a new tab. On the number pad, + expands, - collapses, and * expands
everything below. Letters do type-ahead over what is visible. Alt+Shift+Up and Alt+Shift+Down move a pinned folder one place up or down.

### Esc

Esc does the first of these that applies, and only that one:

1. Closes the open tooltip, menu or submenu
2. Cancels a drag or a selection rectangle, restoring the earlier selection
3. Cancels a rename, keeping the old name
4. Closes the palette, Quick Look, or a dialog
5. Leaves address editing, restoring the path
6. Clears the search and goes back to the folder with the earlier selection
7. Stops a folder that is still loading, a list from memory whose waiting bar shows ([section 5](#changing-folder)), or a search that is still running
8. Cancels a cut, so the icons return to normal

It never clears the selection, cancels a file operation or closes a tab. In the card of the first start it only goes back to the list.

### Type-ahead

- Goes to the next item whose name starts with what was typed, ignoring case and accents, and selects it. It wraps at the end.
- The text resets after **1,000 ms** without a key. The same value as Explorer's is not confirmed: test it on the VM. Win32 list boxes use four times the double-click time.
- The same letter again and again goes through the items that start with it.
- The first letter searches from the item after the focused one. Later letters keep the current item if it still matches.
- A space counts as a letter when there is already text, so "new f" works. Otherwise Space is Quick Look.
- While the text is live, the matching letters in the focused row are highlighted.
- No match: nothing moves, nothing sounds, and the text is kept.
- Keys that belong to a shortcut never reach type-ahead.

## 3. Selection and focus

Three separate things: the **selection** (any number of items), the **focus** (one item, where the keyboard is) and the **anchor** (one item, where ranges start). A row can have focus without being selected.

| Input | Selection | Focus | Anchor |
| --- | --- | --- | --- |
| Click | Only this item | This item | This item |
| Ctrl+click | Toggles this item | This item | This item |
| Shift+click | Only the range from the anchor to here | This item | Stays |
| Ctrl+Shift+click | Adds the range from the anchor to here | This item | Stays |
| Arrow, Home, End, Page | Only the new item | New item | New item |
| Shift+arrow | Only the range from the anchor to the new item | New item | Stays |
| Ctrl+arrow | Unchanged | New item | Unchanged |
| Ctrl+Shift+arrow | Adds the range from the anchor | New item | Stays |
| Ctrl+Space | Toggles the focused item | Stays | This item |
| Space on an unselected item | Adds it | Stays | This item |
| Ctrl+A | Everything | Stays | Stays |
| Click on empty space | Nothing | Stays, without a ring | Stays |
| Ctrl or Shift+click on empty space | Unchanged | Stays | Stays |
| Right-click on a selected item | Unchanged | This item | Stays |
| Right-click on an unselected item | Only this item | This item | This item |
| Right-click on empty space | Nothing | Stays | Stays |
| Type-ahead | Only the match | The match | The match |
| Click on a group header | The items in the group. On its chevron: nothing changes, and the group closes or opens. A double-click does that too | First of them | First of them |

- Selection happens when the button goes **down**. The exception is a plain press on one of several selected items: it waits for the button to come up, because it may be the start of a drag.
- The anchor and the selection follow the items, not their positions. Sorting, grouping, a new file appearing or a refresh keep both. If the anchor disappears, the focused item takes over.
- If a selected item is deleted by someone else, it leaves the selection quietly.
- After a delete, the item that took the place of the first deleted one gets focus and selection. After deleting the last item, the one before it does.
- A new folder starts with the first item focused but not selected, and no ring. The first Down selects it. Going back or up restores what was selected, except what has another name by now.
- The focus ring shows only after keyboard input, and disappears with the next mouse press.
- When the list loses focus or the window is inactive, the selection turns neutral. It is never hidden.

## 4. Mouse

| Input | Where | Does |
| --- | --- | --- |
| Double-click | Item | Opens it |
| Double-click | Empty space in the list | Nothing. Going up here is a common accident |
| Slow second click | Name of the only selected item | Rename, see below |
| Middle-click | Folder, breadcrumb, navigation pane item | Opens a background tab |
| Ctrl+click | Breadcrumb, navigation pane item | The same |
| Middle-click | Tab | Closes it |
| Back and forward buttons | Anywhere | Back and forward |
| Right-click | Item, empty space, tab, header, navigation item | Context menu, when the button comes up |
| Shift+right-click | Item or empty space | Windows' own full context menu |
| Ctrl+wheel | List | Changes the size of the icons, and between them and Details (section 3) |
| Shift+wheel | List | Scrolls sideways |
| Wheel | List | Three rows per notch, or the Windows setting |

**Opening a picture.** When the program for a picture is an app that shows the files around it, as Windows' Photos does, it gets the folder too, so that its arrows go on to the next picture as from File Explorer.

- The same with Enter, a double-click, "Open" in the menu, in the preview pane and in Quick Look, and with "Open with" when such an app is chosen there.
- Next and previous follow the list: by name, date modified, date created, size or type, in both directions, and by name where these are equal.
- What does not match the list: groups are passed by, and with a search in "This folder only" the pictures that it leaves out are there too. Hidden files are passed by while Windows hides them.
- A picture opens alone, as every other file does, from search results, from an archive or S3, and from the rows of a folder shown in the preview pane, because these are not the list of its folder.
- Everything else opens by itself: other types, videos (Windows' Media Player asks for no neighbours, from File Explorer either), and pictures whose program is not a packaged app, which looks into the folder itself if it wants to.
- If Windows refuses to open a picture with its folder, it is opened alone at once, without a message.

**Slow second click.** Rename starts when all of these hold: the item was already the only selected item, the list already had focus, the click is on the name's text, the pointer moved less than the system drag distance, and the double-click time
passed without another click or key.

**Selection rectangle.** Starts from empty space, and in Details also from any column other than the name of an unselected row. Items are selected as soon as the rectangle touches them, by row in Details and by cell in the icon views. Ctrl toggles
the items it touches, Shift adds them. Within 24 px of the top or bottom edge the list scrolls, faster the closer the pointer gets.

### Drag and drop

A drag starts after 4 px (the system drag distance) from an icon, a name, or anywhere on a selected row.

| Modifier | Result | Tag beside the pointer |
| --- | --- | --- |
| None, same drive | Move | "Move to invoices-2026" |
| None, another drive or network share | Copy | "Copy to releases" |
| Ctrl | Copy | "Copy to …" |
| Shift | Move | "Move to …" |
| Alt, or Ctrl+Shift | Shortcut | "Create link in …" |
| Any, to or from S3 | Copy | "Upload to nightly", "Download to Downloads" |
| Over a program | Open with it | "Open with Notepad" |
| Any, over Recycle Bin in the navigation pane | Deletes, as the Delete key does | "Move to Recycle Bin" |
| Any, over a terminal | Types the paths, quoted | "Paste path" |
| Not allowed | Nothing | "Can't move here", with the no-drop pointer |

- Changing the modifier during the drag changes the tag at once.
- Dragging with the right button asks when dropped: "Copy here", "Move here", "Create shortcuts here", "Cancel".
- Targets: folders in the list, empty space (this folder), breadcrumbs, navigation pane items, tabs, and the places between the rows under Pinned, where the tag says "Pin releases" or "Pin 3 folders" and a line shows the place ([section 8](#moving-and-dropping-under-pinned)).
- Resting on a tab for 500 ms switches to it. Resting on a closed navigation pane item for 800 ms opens it. Folders in the list don't open by themselves.
- Dropping a folder on itself or inside itself is not allowed. Dropping items where they already are does nothing, except with Ctrl, which makes copies.
- Esc cancels. Dropping outside Bex gives the files to the other program, with real paths. What comes from S3 can be dropped on every folder, tab and place in Bex, and on nothing outside it yet: other programs refuse it.
- **Out of an archive** files are dragged from an archive that is open as a tab, and one at a time from the list of an archive in the preview pane and in Quick Look. Always a copy: the archive stays as it is, and Shift moves nothing. Folders are not dragged; of a selection only the files are.
  - Bex extracts the files to a temporary folder first, and the drag starts when they are there. For a small file that is at once. After 300 ms the status bar says "Getting “report.pdf” ready to drag…", with several files "Getting 3 items ready to drag…", for as long as the button is held.
  - Letting go before that, or Esc, gives it up: the unfinished copy is removed, nothing is clicked, selected or renamed.
  - All files or none: if one can't be extracted, nothing is dragged, and a dialog says why: "Can't drag “report.pdf”".
  - The copies stay until Bex closes, because the other program may still be reading them. One that is being read right then goes at the next start, and one that somebody has changed stays.

### Columns

- Click a header to sort. Click again to reverse. Name and Type start with A to Z, dates with newest, sizes with largest.
- Drag the line between headers to resize. Double-click it to fit the content of the loaded rows.
- Drag a header to move the column. Name stays first.
- Right-click for the header menu.

## 5. Navigation and the address bar

### Changing folder

1. The tab title, address and selection in the navigation pane change on the next frame.
2. The old list stays for up to 100 ms, because most folders are ready by then. After that it is cleared.
3. Rows appear in blocks as they are read. The first block fills the screen. Order is final once reading ends, and before that new rows go in where they belong without moving what is under the pointer more than once a second.
4. Icons start as the generic one for the type and are replaced when the shell answers. A file never shows the icon of a folder. Row height never changes. On a network drive, the icons that programs, shortcuts and the like have of their own, and thumbnails, are fetched once their rows have stayed in view for 200 ms, from the top down, and drawn several at a time.
5. The Type column has Windows' name for a type from the first moment. Only a type that nobody has seen since Bex started says "PDF File" until Windows has answered. When another program takes over a type, open folders follow.
6. Pressing Back at any time cancels the load.

**Folders the tab has been in** show at once, with what was selected and where the list was scrolled to, on Back, Forward, Up and any other way that leads there. That is the list as it was. The folder is read again behind it, and what has changed since then goes in, out or to its new place without moving the first visible row.

- Up to 8 folders of one tab are kept, up to 200,000 items in one tab and 400,000 in all tabs. The one that was left first goes first, and all of them go with the tab. Folders in S3, folders that are empty or were not read to their end, and larger ones are read from the start, as when they are opened for the first time.
- What was on a USB stick, a disc or a share with a letter is forgotten when Windows says that a drive has come, gone or changed.
- Until the folder has been read, what is done works on the names in the list, and a file that is gone by then fails as any file that has just been deleted. An item that turns out to have another name leaves the selection. An edit of a name ends when its item is gone.
- Delete and Shift+Delete wait until the folder has been read, because another file can have the name by now. On a disk nobody notices. If everything that was selected is as the person saw it, Delete goes on as always. If something is gone, has another name, or has another size or date, the question of section 13 comes for what is still selected, with what is there now, also where the setting says that the Recycle Bin needs none. The same for a Delete in the first second after such a change. If nothing is selected any more, nothing happens. Selecting something else, or leaving the folder, takes the Delete back. A drag starts only once the folder has been read, too. Cut works at once and on the names: whatever has the name when it is pasted is moved as a whole, and Undo brings it back.
- Who scrolls the list before the folder has been read stays where they are.
- When reading takes longer than 300 ms, as on a slow server, the waiting bar moves over the list. After 5 seconds the status bar says "26 items, still waiting for \\files01…". When it fails, the message of section 20 takes the place of the rows, as for a folder that disappears while it is open.
- Once the waiting bar shows, Esc stops the reading. The rows stay as they were, the bar and the "still waiting" go, and a Delete that waited is taken back. Such a list is still an old one: Delete, or the start of a drag, reads the folder again first, and so does F5. Before the bar shows there is nothing to stop, and Esc does the next thing on its list.

**The selected folder is read ahead.** When one folder has been selected with a key or a click for 100 ms, Bex starts to read it, so that Enter finds the list ready. One at a time, and only an ordinary folder on the fixed disk that the person's own folders are on: not a link, not a folder of a cloud drive, nothing on a server, a USB stick or a second disk, which may be asleep. The list goes when something else is selected or when it has more than 200,000 items. When it is opened, it is compared with the folder once more, as one that was kept.

History holds 100 entries per tab. Each has its selection and scroll position. Press and hold Back or Forward for 400 ms, or right-click it, for the list.

Up goes to the parent folder, from a drive to This PC, from This PC to Home. Home has no Up. From the top of an S3 location, Up goes to Home.

### Breadcrumb

- The location icon, then one button per folder with a chevron between them. Click a name to go there. Click a chevron for a menu of the folders beside the next one, with the current one checked and type-ahead.
- Clicking the icon or the empty part of the bar edits the path. So do Alt+D and Ctrl+L.
- The chevron at the right end lists the last 20 typed or visited places.
- Right-click: "Copy address", "Edit address", "Open in new tab", "Open in terminal".

### Editing

- The full path appears, selected. Known folders show their real path.
- Suggestions come from the folders below what has been typed, then from history. They never overwrite the text. Down goes into the list, Tab takes the first suggestion, and `\` continues inside it.
- Enter goes there. Ctrl+Enter opens a new tab. Esc or clicking elsewhere restores the breadcrumb.
- Enter closes the suggestions at once. If finding the place takes longer than 300 ms, a thin moving bar below the field says that it goes on. Esc gives up.
- The folder opens with the path as it was typed. Capitals that the disk writes in another way are corrected in the address, the tab and the history when the disk has said so. A path with a short Windows name in it (`C:\LONGFO~1\sub`, and `%TEMP%` on some PCs) is the exception: its real names are looked up first, and the folder opens under them.
- Spaces and quotes around the text are ignored, and `/` counts as `\` in Windows paths.

| Typed | Result |
| --- | --- |
| `C:\Users\sam\Downloads` | That folder |
| `C:\…\report.pdf` | Its folder, with the file selected |
| `..\releases`, `releases` | From the current folder |
| `~` | The user's folder |
| `file:///C:/My%20files` | The same as a path |
| `\\files01\drops`, `\\files01` | The share, or the list of shares |
| `%APPDATA%`, `%TEMP%\logs` | Expanded, then as a path |
| `Recycle Bin` | It opens in File Explorer, unless there is a folder or file with that name here |
| `shell:downloads`, `shell:startup` | The folder. If it isn't a real folder, such as `shell:appsfolder`, it opens in File Explorer |
| `Downloads`, `This PC`, `Home`, `Storage` | That place, when no folder with that name is here |
| `s3://backups-prod/nightly/` | An S3 tab. The bucket's saved location is used. In an S3 tab, a location on the same server comes first. If there is none, "Add S3 location" opens with the bucket filled in |
| `https://s3.dc1.example.internal/backups-prod/nightly/` | What "Copy S3 URI" copies. An S3 tab, on that server and never on another one: see [Addresses of places in S3](#addresses-of-places-in-s3) |
| `cmd`, `powershell`, `pwsh`, `wsl`, `bash` | A new terminal tab in this folder. The address stays. `bash` is Git Bash; without Git for Windows it is a program like any other |
| `notepad notes.txt`, `code .`, `services.msc` | Runs the program with this folder as its working directory. If Windows refuses: "Windows can't start “code”." and Windows' reason. Nothing when the person said no to the administrator prompt |
| Any other `https://…` | The default browser |
| Anything else | "Bex can't find “dowloads”. Check the spelling and try again." appears under the field, and the text stays for correction |

## 6. Search and the command palette

### Search box

Placeholder: "Search Downloads". In S3 it is "Filter by prefix", in a terminal "Find in terminal", in settings "Find a setting".

- Results start with the first letter, without pressing Enter. Matches in this folder come first, in the same frame. Matches in subfolders follow as they are found.
- On a disk the folders below are read at once. On a network location Bex waits 150 ms first, once per search and not again at every letter.
- **While letters are typed the list isn't emptied.** Of the rows that were there, those with the new text stay until the first new result is there or the search is over; the others go at once. Only if none of them has the new text, what was there stays for a tenth of a second at most, so that nothing blinks, and after that "Searching “names”…" stands in the middle until something is found.
- Rows that only stay are there to be read, because they may be out of date. A click, a double click, the menu, a drag, Enter and Delete do nothing with them, nothing is selected, and the status bar doesn't count them. Down or Enter from the box waits for the first real result.
- The names that were read are kept while the search is open, so that the next letter needs no new reading: at most 96 MB of them, about a million items, and for a minute after the last letter. Beyond that size the rest is read again for every word, and nothing is missing. When the last reading ended more than a second ago, or has been going on for more than three, the next letter shows what is known at once and everything is read again (until then up to twice 96 MB): "searching…" stands in the status bar, and what was made, changed, renamed or deleted since by anybody is put right by the time that goes away. Only a list that ends at 100,000 results isn't compared to its end. Letters that follow quickly are answered from names that can be up to about four seconds old, so a file that another program has made or deleted in that time can be missing from the finished list, or still be in it, until the next letter. After a change by Bex itself, the next letter reads everything again, and a search that is still running looks once more at the folders that were changed: a renamed result is there once, under its new name, and what an undo brings back is there again.
- Matching is on names: every word must be in the name, in any order. `*` and `?` work as usual. `.pdf` finds an extension.
- Results replace the list, in Details, with Name, Folder, Date modified, Type and Size. Matches are highlighted. Sort is by relevance (starts with, then contains) until a header is clicked.
- The status bar says "214 results", and while running "214 results, searching…".
- Down or Enter goes to the first result and selects it, so that the next Enter opens it. "Open file location" is first in a result's menu after Open.
- Back from a place that was opened out of the results, or from "Open file location", searches again and shows the results.
- The chevron in the box chooses "This folder and subfolders" (default), "This folder only" or "This PC".
- Searching inside files: later.

### Command palette

Opens with Ctrl+Shift+P, 44 px from the top. Typing filters commands, open tabs, pinned and recent folders, in that order of weight, by the letters in order. Up, Down and Enter work, Esc closes, and focus goes back where it was.

- Empty, it shows the five last used commands.
- Commands have the same names as in menus, with their shortcut. Those that can't run now are left out.
- Text with a `\` or that starts with `s3://`, `https://`, `http://` or `~` is a path: the first row is "Go to C:\Users\sam" with folder suggestions below.
- No match: "No commands or folders match “trm”."

## 7. Tabs

| Kind | Icon | Title |
| --- | --- | --- |
| Folder | The folder's shell icon | Folder name. For a drive, "Local Disk (C:)" |
| S3 | Bucket | Last part of the prefix, or the location's name |
| Terminal | `E756` | What the program sets, or the shell's name |
| Storage | `EB05` | "Storage (C:)" |
| Home, Settings | `E80F`, `E713` | "Home", "Settings" |

If two folder tabs have the same title, each adds its parent: "logs (site-a)", "logs (site-b)". The tooltip is always the full path.

- **New:** `+` or Ctrl+T opens what Settings says, Home at first, at the end of the strip. A new tab made from a link or folder opens right after the current one. The chevron offers "New folder tab", then each terminal: "PowerShell", "Command Prompt", "Ubuntu", then "Storage" and each S3 location.
- **Close:** the button, Ctrl+W or middle-click. The tab to the right becomes active, or the left one at the end. While the pointer stays in the strip, tab widths don't change after a close, so that the next close button is under the pointer.
- **Motion:** a tab that opens or closes grows into the strip or shrinks out of it, see the [design language](design-language.md#10-motion). Its content doesn't wait for that. The tabs that a window opens with are there at once.
- **Reorder:** drag along the strip. Releasing outside puts it back. Dragging to another window: later.
- **Overflow:** tabs shrink to 100 px, then the strip scrolls with the wheel, with a 24 px arrow at each end. The active tab is always scrolled into view.
- **Reopen:** the last 20 closed tabs, with history, selection and scroll position. A terminal reopens as a new session in the same folder.
- **Restore:** on by default. At start only the active tab loads. Others load when first shown, so ten tabs cost no more than one.
- **Down the side:** the same tabs, menu and keys. The strip resizes from 140 to 320 px, or collapses to icons with its button. Up and Down replace Left and Right.
- Closing a terminal that is running something asks: "Close this tab? “robocopy” is still running." with "Close tab" and "Cancel".
- Closing the window asks once for all its tabs: "Close this window? “robocopy” is still running. “ping” is still running." with "Close window" and "Cancel".

**Tab menu:** New tab · Duplicate tab · Open in new window — Close tab (Ctrl+W) · Close other tabs · Close tabs to the right — Reopen closed tab (Ctrl+Shift+T) — Put tabs on the side (Ctrl+Shift+,). With tabs on the side, the third group says "Close tabs below" and the last item "Put tabs on top".

## 8. Navigation pane

| Section | Contains |
| --- | --- |
| Home | One item, no header |
| Recycle Bin | One item, no header: see [below](#recycle-bin) |
| Pinned | What Explorer calls Quick access. The folders pinned in File Explorer, in its order, then those pinned in Bex, then Clover's bookmarks: see [below](#pins-of-file-explorer-and-clover) |
| Recent | At most five folders that the person worked in, and below them what File Explorer lists: see [below](#recent). Not there while it would be empty |
| This PC | Drives, with free space and a meter. Network drives and removable drives too |
| S3 | Saved locations, then "Add S3 location…", which is always last. Not there when it is [hidden](#hiding-s3) |
| Network | Computers, looked up only when opened |

- A click opens in the current tab. The chevron only expands. Children are read when a node opens.
- The highlighted item is the deepest one that contains the current folder. It never opens nodes by itself: Ctrl+Shift+E does.
- **Pin:** "Pin to navigation pane" in a folder's menu, or drag between two rows of the section. **Unpin:** in its menu. **Reorder:** drag, with a 2 px accent line showing the place, or "Move up" and "Move down" in its menu. See [below](#moving-and-dropping-under-pinned).
- A pinned folder that is gone stays, greyed. Clicking it says "“Vendor drops” isn't available." with "Unpin" and "Try again". Its tile on Home is greyed too and says "Not available" where the others say what they are in. Bex looks for those on the disks of this PC when it starts and when its window comes to the front. It never looks for one on another computer by itself: that turns grey when somebody opens it and it doesn't answer, and is normal again when it does.
- Drives show "71 GB free". From 90% used, the meter is red. A drive that hasn't answered within a second shows its name only, and never blocks the rest.
- Network drives that Windows remembers but has not connected show "Not connected" there. Opening one connects it.
- Free space updates after each operation, and when the window comes to the front. There is no timer. A drive that stops answering loses its number.
- Section headers open and close with a click, and remember it.

| Item | Menu |
| --- | --- |
| Recycle Bin | Open · Empty Recycle Bin |
| Pinned folder | Open in new tab · Open in new window — Open in terminal · Scan storage — Unpin · Move up · Move down · Copy as path — Properties |
| Recent folder | The same with "Pin to navigation pane" in place of "Unpin", and "Remove from Recent" after it |
| Drive | Open in new tab · Open in new window — Open in terminal · Scan storage — Pin · Eject (removable) or Disconnect (network) — Rename · Properties |
| This PC header | Map network drive… · Hide drive usage |
| S3 location | Open in new tab — Copy S3 URI — Edit… · Remove… · Properties |
| S3 header, and "Add S3 location…" | Add S3 location… — Hide S3 |
| Network computer | Open in new tab · Copy as path |

Removing an S3 location asks: "Remove “backups-prod” from Bex? The bucket and its files stay as they are." with "Remove" and "Cancel".

### Recycle Bin

"Recycle Bin", between Home and Pinned, so right above the first pinned folder (asked for by the owner on 31 Dec 2026). Bex has no view of the bin: this is the way to Windows' own.

- A click, Enter and a middle-click open it in File Explorer, also while "Open folders from other apps in Bex" is on. The tab stays where it is. The tooltip says "Opens in File Explorer". "Recycle Bin" in the address bar and "Open Recycle Bin" in the command palette do the same.
- It is no pin: it can't be moved or unpinned, and no pinned folder gets above it. It has Windows' icon of the empty bin, whatever is in it: Bex doesn't follow that.
- **Files dropped on it** go to the Recycle Bin as with Delete: at once, or after "Move “plan.docx” to the Recycle Bin?" where Settings ask, and with the same undo. Ctrl and Shift make no difference. Where there is no Recycle Bin, Bex asks whether to delete for good. Not taken: things from S3, whole drives, what is in the bin already, and files that the other program doesn't let go of.
- **"Empty Recycle Bin"** lets Windows ask and show how far it is. It is never greyed, because Bex would have to ask the disks before the menu opens. With nothing in the bin the status bar says for 8 seconds: "The Recycle Bin is empty already."
- When it doesn't work, a dialog says "Can't open the Recycle Bin" or "Can't empty the Recycle Bin", with Windows' reason and "Close".

### Hiding S3

"Hide S3" in the menu of its header, or the switch "Show S3 in the navigation pane" in Settings, S3 locations. It applies at once, in every window, and for the next start.

- The section is gone from the navigation pane, the saved locations from the menu beside "New tab", and "Add S3 location" from the palette.
- After "Hide S3" the status bar says for 8 seconds: "S3 is hidden. Settings, S3 locations, shows it again." That switch is the only way back.
- Nothing is deleted or closed: saved locations, their keys and open S3 tabs stay. An address that starts with `s3://` still opens, a pinned or recent folder in S3 too, and the page S3 locations in Settings keeps all its rows.

### Recent

Right below Pinned, at most five folders.

- **What counts:** a folder in which the person opened a file, pasted or dropped something, or moved, renamed, created, deleted, compressed or extracted something. Moving counts for both folders, copying only for the one that gets the copy. A folder that was only passed through doesn't count: those are behind F4 in the address bar. Folders on disks and shares and places in S3 count, places in an archive, the list of a server's shares and search results don't.
- **Nothing that is in Pinned.** A folder that gets pinned leaves the section.
- **A calm order:** a new folder comes in on top, and the one that was worked in longest ago drops out. One that is shown stays where it is when it is used again or clicked, and is not the next to go then. A click never moves anything.
- **File Explorer's frequent folders** fill the places below while there are fewer than five of Bex's own, in Explorer's order from the start of Bex. One that is worked in keeps its place and is Bex's own from then on.
- **"Remove from Recent"** keeps a folder away, also after a restart and when Explorer lists it, until the person works in it again. The next one comes up at the bottom: Bex remembers 20.
- **From memory only.** Bex looks at no folder to draw the section, so each has the usual folder icon. One that is gone, or on a server that is off, says so when it is opened, as anywhere else.

### Recent files of File Explorer

"Recent" on Home shows the files that were opened from Bex and those that File Explorer lists, 20 at most, the one that was opened last first. Explorer says when each was opened. The same file is there once, with its latest time. A file for which Explorer has no time comes last.

Both this and the frequent folders are read with Explorer's pins, at the same moments, and are never written. The switch for Explorer's pins in Settings is for them too. Where Windows doesn't keep recent items, because of its setting or a company's policy, there are none, without a word.

### Moving and dropping under Pinned

- **Dragging a row** starts after 4 px. The row stays at its place, faded, and a picture of it goes up and down with the pointer. The 2 px accent line shows between which rows it lands. The other rows move only when it is let go.
- Near the top or the bottom of the pane the pane scrolls, as far as the section goes. Esc, or letting go beside the section, changes nothing. The end of a drag is never a click. What is open inside a row goes with it.
- **Folders from a list, File Explorer or the desktop** are pinned when they are dropped between two rows, that is in a quarter of a row's height on both sides of where they meet, or on the header, which is the first place. The line and the tag say so. Nothing happens to the folders themselves, and Ctrl and Shift make no difference. One that is pinned already moves to that place.
- **On the half in the middle of a row** the row is filled, there is no line, and the files are moved or copied into that folder as everywhere else.
- Between two rows only folders are taken. With a file among them the pointer says no, and there is no line.
- "Move up" and "Move down", with Alt+Shift+Up and Alt+Shift+Down in the navigation pane, do the same one place at a time. They are greyed at the ends.

### Pins of File Explorer and Clover

People who come to Bex have their folders pinned in File Explorer, or bookmarked in Clover, an add-on that gives File Explorer tabs and a bookmarks bar. Bex shows both from the first start, without a button or an import.

- **One way, and read-only.** Bex never writes to Explorer's pins or to a file of Clover. Pinning back into Explorer is a later step.
- **One list, until the person moves a row:** Explorer's pins, exactly in Explorer's order (decided by the owner on 28 Dec 2026), then Bex's own that Explorer doesn't have, in the order in which they were pinned, then Clover's in Clover's order. Bex's own start with Desktop, Downloads, Documents and Pictures. Where Explorer has them, or any other of Bex's own, they stand at Explorer's place. Without Explorer's pins, because the switch in Settings is off or they can't be read, Bex's own come first. The same folder is shown once, where it comes first. Upper and lower case, `/` and `\`, and a separator at the end make no difference. A drive letter and the share behind it count as two places, as in Explorer.
- **Bex's own order** (asked for by the owner on 31 Dec 2026). From the first row that is moved or folder that is dropped there on, the list stands as the person put it, whichever program a row comes from: in the navigation pane, on Home and in the command palette, in every window and after a restart. Explorer and Clover hear nothing of it and keep their own order.
  - A folder that is new in a list goes right behind the row before it in that list, wherever that row is now, and stays there. The first of its list goes to the end. Sorting the pins in Explorer moves nothing in Bex.
  - A folder that is unpinned, or whose program is switched off in Settings, leaves the list, and the others stay as they are. If it comes back, it comes back to its place. Bex remembers 100 such folders.
  - Clover's bookmark folders, the row "Clover bookmarks" and what is in them can't be moved. They come after the other rows then, in Clover's order.
  - Settings has "Use File Explorer's order" while the order is another one.
- **Only folders.** Explorer's "frequent" folders are not pins (they are in [Recent](#recent)), and libraries, the Recycle Bin, searches, files, archives, web pages, and `shell:` and `javascript:` addresses are left out without a word.
- **Clover's bookmark folders** are rows in the section, closed at first. One within another is a row of its own with both names, "Customers › Acme", so nothing is more than one level down. The rows stand as the bookmark folders do in Clover: "Customers" comes before "Customers › Acme", also when Acme is the first thing in it, and two bookmark folders with the same name are two rows. More than 10 bookmarks that are in no bookmark folder are in a row "Clover bookmarks", closed at first too, so that This PC and its network drives stay in view. A bookmark keeps the name it has in Clover, without the characters that turn text around. On Home and in the command palette there are no groups.
- **Where one comes from** is the second line of its tooltip: "Pinned in File Explorer" or "Bookmarked in Clover". The first is its path. A screen reader says it after the name.
- **Unpin** hides one of these in Bex only, for good, and leaves it where it is. The status bar says so for 8 seconds: "“Team” is hidden in Bex only. It stays pinned in File Explorer." or "It stays in Clover's bookmarks." The same goes for a folder of Bex's own that Explorer or Clover has too. "Pin to navigation pane" brings it back as Bex's own, and Settings brings back all of them. Settings counts those that Explorer or Clover still has.
- **A file on a server** can't be told from a folder without asking the server, so it is listed until somebody opens it. When the server says that it is no folder, it is left out until Bex starts again.
- **Changes** outside show when Bex's window comes to the front, and with F5 on Home or This PC. There is no timer, and nothing is read before the first frame. So that no row changes its place after it, Bex starts with the pins that Explorer had the last time; at the very first start, and when they were changed meanwhile, the rows move once. Until Explorer has answered, the rows that only Explorer has show the usual folder icon.
- A list that can't be read, because the file is in use, damaged or larger than 4 MB, changes nothing: Bex goes on with what it knew, writes a line in its log and tries again the next time.
- **When some are missing,** the log and "Copy diagnostic info" say why: how many items Quick access has and how many say that they are pinned, or which part of `%LOCALAPPDATA%\Clover\User Data\Default\Bookmarks` isn't there. "Copy diagnostic info" also says what explains another order: how many of a program's are also Bex's own, come earlier in Explorer's or Clover's list, are hidden, or are no folders, and the shape of Clover's file in numbers, such as "bar 1 [ 2 x1 ] 3; other 2" for one bookmark, a bookmark folder with two and one that was left out, and three more. They name no folder of the person.

## 9. Command bar

Left to right. **|** is a divider. Items in italics have only an icon.

| Tab | Commands |
| --- | --- |
| Folder | New ▾ **\|** *Cut, Copy, Paste, Rename, Share, Delete* **\|** Sort ▾, View ▾ **\|** Extract ▾ (only when every selected item is an archive), *See more*, then at the right end Preview |
| Home | The same. Cut, Copy, Rename, Share and Delete are off until a recent file is selected |
| S3 | Upload ▾, New folder **\|** Download, *Copy, Paste, Rename, Copy S3 URI, Delete* **\|** Sort ▾, View ▾, *See more*, Preview |
| Terminal | New terminal ▾ **\|** *Copy, Paste* **\|** Open folder, Clear, *See more* |
| Storage | Rescan, Stop **\|** Open file location, *Delete* **\|** All files ▾, *See more* |
| Settings | No command bar |

Enabled when:

| Command | Needs |
| --- | --- |
| New | A folder you can write to |
| Cut, Delete | A selection you can change |
| Copy, Share | A selection. Share needs files, not only folders |
| Paste | Files on the clipboard and a folder you can write to. A picture or text will do where it can be pasted as a new file (section 13) |
| Rename | One or more items |
| Download | A selection in S3 |
| Stop | A scan is running |

- **New:** Folder (Ctrl+Shift+N) · Shortcut — the file types Windows registers, such as Text Document. On this PC, Folder and each type have the icon that Windows shows for them; until Windows has given it, a drawn one.
- **Sort:** Name · Date modified · Type · Size — Ascending · Descending — Group by ▸
- **View:** Extra large icons · Large icons · Medium icons · Details — Row height ▸ (Compact, Default, Comfortable) · Group by ▸ — File name extensions · Hidden items · Folder sizes — Preview pane (Alt+P). The first group is one choice, the third is on or off for each. At a size between the three, none of the first group is marked.
- **Group by:** None · Name · Date modified · Type · Size — Ascending · Descending. The last two are for the groups, and greyed out without any. Choosing a grouping starts with the newest or the largest first, and with names and types from A.
- **See more:** Undo move (Ctrl+Z) · Redo — Select all · Select none · Invert selection — Copy as path · Open in terminal · Scan storage · Open in File Explorer — Properties — Put tabs on the side · Settings. The last two belong to the window and end the menu of every kind of tab: in a terminal after Find… · Select all.

"Undo" names what it undoes: "Undo move", "Undo rename", "Undo delete".

Tooltips on icon-only buttons give name and shortcut: "Rename (F2)". Buttons with labels have a tooltip only when a shortcut exists. The first tooltip comes after the pointer has been on a control for 400 ms. While one shows, and for a second after it, the next control's tooltip is there at once.

## 10. List and views

- **Details** columns: Name, Date modified, Type, Size. From the header menu also Date created, Attributes, Dimensions (pictures), Length (media). Others: later.
- **Icons.** One grid, with pictures from 48 to 256 px: Medium is 48, Large 96, Extra large 256, and Ctrl+wheel stops at every 16 px between. The view and the size are remembered for each folder, as the sort order is. The picture stands above the name. A name has two lines at most and is shortened in its middle, so that its end and extension stay; a right-to-left name reads from the right. There are no column headers: the Sort menu does their work. A click beside the picture and the name, but in the cell, is a click on the item.
- **Thumbnails** in the icon views are those that Windows has for the type: pictures, videos, and PDF and Office files where a program for them brings one. Only items in view are asked for, and what has scrolled away is no longer waited for. The icon of the type stands there until the thumbnail comes, and nothing moves when it does. Finished ones are kept up to 32 MB, and until 30 seconds after the last icon view was left. In S3 and in archives there are only icons.
- **Order.** By name or type, folders come first. By date or size they mix with files, because a big or new folder is what you are looking for. Names sort as people count: `file2` before `file10`.
- **Folder sizes** are counted for the folders on screen first, when the disk is quiet. Known sizes are reused until something changes inside. When sorting by size, unknown folders go last and the order updates at most once a second, never while a button is down or within a second of a key.
- **Sizes** are in the largest unit with three digits: `9.41 KB`, `74.6 KB`, `612 MB`, `1.84 GB`. Under 1,024 bytes: "812 bytes". Units are 1,024-based, as in Windows. The tooltip on a size gives exact bytes.
- **Dates** use the short formats from Windows region settings.
- **Changes on disk** appear within 200 ms and don't move what is under the pointer. If more than 1,000 changes come at once, the folder reloads instead.
- **Groups** are File Explorer's. A header has a chevron, the name and the number of items; it spans the width in the icon views too, and the cells begin a new line below it. Empty groups are not there. Inside a group the folder's own order holds, which choosing a grouping doesn't change.
  - Name: 0 – 9, A – H, I – P, Q – Z, Other. Hebrew names are in Other.
  - Date modified: A long time ago, Earlier this year, Last month, Earlier this month, Last week, Earlier this week, Yesterday, Today, Tomorrow, Later this week, Next week, Later this month, Later this year, Sometime in the future. A week begins on the day set in Windows. The nearest name wins: yesterday is "Yesterday" also when it was last month. After midnight the groups change when the folder is sorted, refreshed or opened, or when its tab or window comes to the front, not by themselves.
  - Type: the text of the Type column, from A to Z.
  - Size: Empty (0 KB), Tiny (0 - 16 KB), Small (16 KB - 1 MB), Medium (1 - 128 MB), Large (128 MB - 1 GB), Huge (1 - 4 GB), Gigantic (>4 GB), Unspecified. Folders are Unspecified.
  - The menu of a header has "Collapse all groups" and "Expand all groups". A closed group is filled as a selected row is when all its items are selected. Selecting from above a closed group to below it takes its items along. Letters pass closed groups by, and so does walking in Quick Look. An item that is looked for, made or renamed opens its group.
  - Closed groups stay closed while the tab is open, also after Back. Another grouping and the next start open them.
  - Headers scroll with the list. Search results start without groups. Of an S3 folder that is still being read, the groups have what has come so far.
- **Item tooltip**, after a second on the icon or name: the full name if it was shortened, then type, size and date. For folders the first five names inside, if already known.

### Rename

- The name without its extension is selected. For folders, all of it.
- Enter or clicking elsewhere saves. Esc cancels. Tab saves and goes to the next item. The row stays where it is until the next refresh or sort, so Tab continues in the order you see.
- Typing `\ / : * ? " < > |` is refused, with a tooltip under the box: "A file name can't contain any of these characters: \ / : * ? " < > |".
- The name exists: "There's already a file named “report.pdf” here." appears under the box, which stays open.
- A changed extension asks: "Change the extension from .txt to .md? The file might open in a different app, or not at all." with "Change" and "Keep .txt".
- Several items: the text typed for the first is used for all, numbered: `Photo (1).jpg`, `Photo (2).jpg`.

## 11. Preview pane and Quick Look

### Preview pane

Shows the focused item when one is selected. Its "Open" button, and the one of Quick Look, opens the item as Enter in the list does. Terminal, Storage and Settings tabs have no preview pane beside them, also when it is switched on. In Storage, Alt+P opens Quick Look for the selected tile, as in a narrow window.

The pane is open until the person closes it (Alt+P, the Preview button, Settings), and then stays closed over every start. Before 0.1.4 it was closed at first: the first start of a newer Bex on the settings of an older one opens it, once.

| Selection | Shows |
| --- | --- |
| Nothing | "Select a file to preview it." |
| One file | The content. The Details button ("i") beside Open shows facts below it that the list doesn't have, and hides them again: only the content is there until somebody presses it. The choice holds for every file and window, and over a restart. The button is there for every single file, also one without such facts, and not for a folder or an archive |
| One folder | The list of what is in it, folders first, and above it one line with the number of items and the size, counted while you wait: "12 files, 3 folders, 1.2 GB", with " so far" at the end until it is all counted. A click on a folder in the list expands or collapses it, once it is known what is in it. In the pane its rows act like those of a list ([below](#rows-of-a-folder-in-the-pane)). A double-click on a row opens it: a file as Enter in the main list does, and a folder becomes the one that the tab shows, so that Back returns. In Quick Look too, which then closes. On a network drive and in S3 only what is directly inside is counted, and the size is left out if there are folders in it |
| Several | In the middle: "3 items selected", total size, and the count of each type. It follows when one of the files gets another size. The size is left out if there is a folder among them that nobody has counted. The pane says the same while Quick Look shows one of them. Quick Look stays on its item when other files change or go; if its own one goes, it shows the next, or the one before. It follows when the focus moves. More than 5,000 items are only counted: no size and no types |
| An archive | Its list of files, below the same line as for a folder. For a protected one it ends with ", protected with a password". Clicks do the same as in the list of a folder: a double-click on a folder goes into the archive at that folder. In the pane its rows act [like those of a list](#rows-of-a-folder-in-the-pane). A file can be dragged out of the list ([section 4](#drag-and-drop)); a folder can't. Nothing opens or is dragged where the name in the archive is one that Windows refuses, or could mean two items |
| A `.tar.gz` (or `.tar.xz`, `.tar.bz2`, `.tar.zst`) that is large | Such a file has no list, so all before an entry has to be unpacked to find it. After 256 MB unpacked or 5 seconds it stops, and says "More than 1,234 files, 5 folders". On a network drive it stops after 16 MB read or 1 second (5 seconds if the file itself is no larger than 16 MB), in S3 after 16 MB read or 5 seconds. If nothing was found until then: "This file is too large to preview (4.20 GB)." with "Preview anyway", which goes on with the limits of this PC. A plain `.tar` has its headers read and the files skipped; on a network drive it stops after 16 MB read, too, and in S3 after 16 MB read or 5 seconds |
| A single compressed file (`.log.gz`) | Its text, of a long one the first 4 MB up to the last whole line. Then "First 37,558 lines" is below, and the fact says "Lines: First 37,558". Where the last line is a long one, its first part stays, "Only the first part is shown." is below, and the fact says "Lines: More than 37,558" (nothing if there is only that line). If reading fails on the way, all that came before is shown, with "This file can't be read to the end." below. Zeros after the end of a `.gz` are no error. One that is no text is a list with its name, without a size if that isn't known |
| A text of more than 16 MB, or any text on a network drive that is longer than 64 KB | Its first lines at once. Its lines are counted as far as somebody scrolls. Before that, the first 16 MB of a file on this PC are, and elsewhere as much as fills the view, up to 1 MB. Meanwhile the scroll bar is as long as the size of the file says, and the fact says "Lines: About 26,000,000", in two digits. If fewer than ten lines were found by then (a file with one very long line), there is no such fact yet, and the bar has room for 500 lines, so that one can go on to what comes after them. Scrolling, dragging the bar and End go anywhere. What lies between has to be read first: after 300 ms the line of progress at the top says that it goes on ("Loading the preview"). Scrolling back ends it. The bar then goes to where these lines are, and whoever went to the end stays at the end. Once all is counted, the fact is exact, and prose that is short enough is broken at the edge; until then it scrolls sideways. In S3 and inside an archive the bar goes about 4 MB beyond what was read, and further each time somebody gets there: End goes that far, and the next End further. Ctrl+A and Ctrl+C copy the whole text, up to 64 MB, counted or not |
| A PowerPoint deck | Its slides, one below the other. A deck whose first slide has pictures comes together with that slide; a white sheet stands for it only if it takes longer than 80 ms to draw, or in Quick Look the first time that it is opened in a size. In Quick Look the large slide is drawn first, then the small ones beside it, from the top of those that can be seen |
| A sheet of more than 100,000 rows | The first of them, and "First 100,000 rows" below |
| A long sheet, while only its first rows are read | The rows that are there, at once. The rest is read as soon as somebody scrolls, or when the selection has rested for a second. Until then the scroll bar is as long as if the sheet had only the rows that were read, and while the rest is read it gets shorter. The column with the row numbers has its final width from the start: the file says how many rows the sheet has. Where it doesn't, or can't be right, the size of the sheet and the length of its first rows say about how many there are. The column never gets narrower, so it can have room for a digit more than it needs. If there are more rows than that, it gets wider once, when the last one is known, or before that if a longer number is on the screen |
| A Word document with pictures | Its text first, with a grey box as large as each picture. The first two pictures come as soon as they are ready, the others a few times a second, in the order of the text. Nothing moves when they come |
| A Word document with a table of more than 400,000 cells | The first rows of it, and "First 6,349 rows" below them, in the text. A row that holds more than a few pages of text has its cells cut, with "…" at the end |
| A table in a Word, Markdown or RTF file | It fills the width of the text. Numbers, dates, invoice numbers and short words are never broken: the columns with long text give way. A table that is still too wide scrolls sideways (Shift+wheel, or the bar below it or at the bottom of the view) and starts at the right if it runs from right to left. A number at the edge of the view is shown as "####", as in a sheet |
| A sheet or CSV file | A column is as wide as the widest cell of the rows seen so far, and up to 320 px while others need the room. It gets wider when rows with wider cells come into view, and what is at the start of the view stays where it is. A number or date that does not fit is shown as "####", never without its first or last digits, also where the edge of the view goes through its column; text ends with "…". Drag the line between two columns in the top row to resize, double-click it to fit |
| An XLSX sheet saved right to left | Mirrored as in Excel: column A and the row numbers at the right, the sideways scroll bar starts at the right |
| An Excel sheet with charts or pictures on it | Its cells, and "Charts are not shown.", "Pictures are not shown." or "Charts and pictures are not shown." below. A chart that has a sheet of its own is said below every sheet |
| A web page, on a PC without Microsoft Edge WebView2 (Windows 11 has it, Windows 10 not always) | Its source, and "The source of the page. Showing the page needs Microsoft Edge WebView2, which this PC doesn't have." below. If there is one that fails: "The source of the page. Microsoft Edge WebView2 didn't start or is too old to show the page." |
| A file it can't show | Large icon, and "No preview for .bak files." |
| A file over the limit | "This file is too large to preview (4.20 GB)." with "Preview anyway" |
| What the limit is about ("Largest file to preview" in Settings) | What has to be read before there is something to see, not always the size of the file. There is one limit for this PC and for network drives, 128 MB unless Settings says something else: a network drive never previews by itself what this PC would ask about. In S3 it is 64 MB for a PowerPoint file and 8 MB for every other one, and never more than the limit of this PC; choosing 1 GB or no limit in Settings doesn't raise it. A file that is only in the cloud (OneDrive) has 8 MB too, a PowerPoint file as well, because opening it fetches all of it. A text, a table in a CSV file, a program and a video are read in parts and have no limit anywhere, nor has an archive, apart from what is said about a large `.tar.gz` above. A PowerPoint file on this PC or on a network drive has none either: only the list of its parts and the slides that are looked at are read, however many photos and videos there are in it. A Word file on this PC counts with its text, as it is packed in the file, and not with its pictures; everywhere else it counts with its whole size, because all its pictures would be fetched. Every other file counts with its whole size. The size in the sentence is always that of the file |
| A PDF on a network drive that Windows can't open | One that needs a password asks for it at once, whatever its size, and nothing more of it is read; so it does when the password is wrong. For anything else (a file that was cut off while it was copied, which its last bytes tell, or one protected with the newest kind of encryption, which Windows' own reader doesn't know) Bex reads the whole file to try it itself: by itself up to 64 MB, and above that only after "This file is too large to preview (120 MB)." with "Preview anyway" |
| A damaged file | "This file is damaged or not what its name says." |
| A file that can't be read | "“long.csv” was moved or deleted." "You don't have permission to open this file." "This file is open in another program." "Can't reach this file. Check the network or VPN." "This file is archived and has to be restored before it can be read." (S3) For anything else "This file can't be read." What the system says about it is in the log and never in the pane |
| One that takes too much | "This file took too long to open." or "This file is too large or complex to preview." |

- While Down is held, what is quick to show is shown, and the rest waits for 80 ms of rest: the list always goes first. The old preview stays until the new one is ready, for a tenth of a second at most. After that the icon stands there, so that no content is seen under another file's name ([preview.md](../research/preview.md), section 8.3).
- **A photo that was passed** is the one exception. One that a held key left while it was being decoded may finish, if it is on a disk of this PC, and is shown if there is nothing else to show: large photos go by instead of an empty pane. The name in the header is always that of the selected file. The picture may be of a file that was passed at most half a second ago; it stays for a tenth of a second at most, and goes when the selection has rested for a tenth of a second. Then only the selected file is shown, and it never waits for a passed one. The facts below are empty until they are those of the picture or of the selected file. Going back to such a photo shows it at once.
- **A PDF or presentation that was seen a moment ago** shows its first page, its facts and its number of pages at once, while it is opened again. Only two documents stay open; of the others the picture of the first page is kept, in memory only, as long as there is room for it among the other finished previews. It is not used when the size or the date of the file is another one, goes when the page can't be drawn any more, and not kept for files on a network drive, in S3 or in an archive, nor for a file that needed a password.
- Leaving a file stops its loading and releases the file, so it can always be renamed or deleted. A passed photo that may finish gives way at once to anything that Bex does with it.
- **A file that changes while it is shown** is shown as it is now, 0.2 s after the last change that the folder hears of. A file that never comes to rest, such as a log, is read again once a second, less often if reading it takes long, and not any more once it is quiet. What was there stays until the lines on the screen are read again, but for no more than 10 s, and a text stays at the line that was at the top, also for whoever is at its end: it doesn't run along with a log. If that line is gone, the end of the text is shown. A folder on a network drive may hear of a change late or never, and S3 says nothing: F5 or selecting the file again shows it then.
- Media doesn't start by itself; a sound has [a player](#the-player). Pages scroll, Ctrl+wheel zooms, Ctrl+0 fits.
- Text can be selected and copied. Nothing can be edited until the pencil is pressed ("Edit text" and "Edit tags", below).
- Files that came from the internet are shown without running macros, scripts or remote content.
- A file that is online only is not downloaded for a preview: "This file is online only." with "Download".

#### Rows of a folder in the pane

The rows in the preview of a folder or an archive act like the rows of a file list. This is only so in the pane: in Quick Look the list behind it keeps the keyboard.

- A press on a row selects it, a file or a folder, with the colours of the list ([section 3](#3-selection-and-focus)), and gives it the keyboard. A folder that can expand does that too. One row is selected at a time: Ctrl and Shift add nothing.
- The main list keeps its own selection, which then has the grey of a list without the keyboard. Every command is about the row that has the keyboard: keys, the command bar and the context menu. As soon as the keyboard leaves the pane (Esc, F6, a click in the list or beside the rows), nothing in the pane is selected any more. A menu or a question that was opened from the row doesn't count as leaving, nor does another window.
- Up, Down, Page Up, Page Down, Home and End go from row to row. Right expands a folder or goes into it, Left collapses it or goes to the folder around it. After F6 the first of them selects a row.
- Enter and a double-click open the row as described above. After a file was opened, the keyboard stays on the row.
- The right button, Shift+F10 and the Menu key open the context menu that the item has in a list. Quick Look is left out. On a share or in S3 it opens once the folder of the item was read.
- Rename (F2), Delete, Cut, Copy, Paste, Undo and Properties work as in the list of the folder that the row is in. Paste and "New folder" put things there. The list in the pane is then read again; what was expanded stays so.
- A row can be dragged out, as from a list. Out of an archive only a file can.
- Not from the pane: Quick Look, going to a name by typing it, renaming with a second click, and dropping files on a row.

### The player

A file with sound that Windows plays (`.mp3`, `.m4a`, `.flac`, `.wav`, `.wma` and the others of its kind) is shown as a player, in the pane and larger in Quick Look. Double-click and Enter open the person's own program, as for every file.

- It shows the cover, the title, the artist, and "Album, 2019". A file without a title shows its name there; one without an artist "Unknown artist"; one without a cover a square with a note. What a file doesn't say is left out, and its line stays empty so that nothing moves from one track to the next. A cover that isn't square is cut to a square.
- The cover's own colour lies faintly behind the upper part, as strong as the text on it can bear (4.5:1) and at most 14 percent in light and 20 in dark. No cover, no colour. The colour is worked out from the picture on this PC.
- From 560 px on the cover is at the left and the rest beside it. The cover is never larger than 360 px. In a low window the player scrolls.
- **Nothing plays until Play is pressed.** Selecting something else, closing the pane, Quick Look, the tab or Bex stops it and lets go of the file. So does a pause of 10 seconds, and Play then goes on at the same place. At its end a sound stops: Bex doesn't go on to the next one.
- **Previous and next** go to the sound before and after this one in the order of the list, among the 100 rows on each side, and move the selection. It goes on playing if it was. At the ends the buttons are off. With several items selected in Quick Look they stay among those.
- **Volume** is one for all sounds and is kept over a restart, and so is mute. It is Bex's own: Windows' volume is not touched.
- Windows' media keys and its media overlay know the title, the artist, play, pause, previous and next.

| Key, while the pane has the keyboard (F6, or a click in it) | |
| --- | --- |
| Space, K | Play or pause. On a button Space presses that button |
| Left, Right | 5 seconds back or on. On the volume: 5 percent |
| Home | To the start |
| M | Mute |

While the list has the keyboard, all these keys are the list's. In Quick Look only Space is the player's: Left and Right go through the selected items.

| When | It says |
| --- | --- |
| 0 bytes | "This file is empty." |
| No MP3 inside | "This file is damaged or isn't an MP3." |
| Play, and Windows doesn't know what is inside | "Windows can't play this file." |
| Play, and nothing to hear it with | "No speakers or headphones were found." |
| Play, on a Windows N without its media parts | "Windows needs the Media Feature Pack to play sound." |
| Play, and the file can't be read any more | The sentence for a file that can't be read, as above, or "This file can't be read." |

These take the place of the times, and nothing else changes.

#### Editing the tags

The pencil ("Edit tags") at the top right is there for `.mp3` files. It is off, and its tooltip says why, for a read-only file ("This file is read-only."), in an archive ("Extract the file first.") and in S3 ("Copy the file to this PC first."). It turns the player into a form, in the same place; the sound goes on.

- **Fields**, in the order of Tab: Title, Artist, Album, Album artist, Track, Disc, Year, Genre, Composer, Comment. The keyboard starts in Title with its text selected. The arrow in Genre offers 16 usual genres; anything else can be typed. A changed field has a thin accent line at its left.
- **Several artists**: each has a field of its own, in the order they are written; the first is the main artist. The plus in the last field ("Add artist") adds one below it and goes there, and so does Enter in the last field while it says something. With two or more, every field has a cross ("Remove artist"). Backspace in an empty added field takes it away and goes back to the one before; holding the key down stops at the empty field. Empty fields are not written, and the same name is written once. Album artist works the same way ("Add album artist", "Remove album artist"). The player shows them with ", " between.
- **Track and Disc** are one field each, side by side: "3", or "3/12" with the total. Spaces around the slash are taken and not written.
- **The picture**: "Change picture…" or a click on it asks for a JPEG or PNG file. One can be dropped on it, also from the list beside it ("Use as the picture"), or pasted with Ctrl+V while the clipboard has a picture and no text. "Remove picture" takes the front cover out; if the file has another picture, such as a back cover, that one is shown afterwards.
- **Save** (Ctrl+S, and Enter in a field where it adds no artist) is off until something is different and right. The player lets go of the file, the tags are written as ID3v2.3, or as ID3v2.4 when there is more than one album artist, and it goes on where it was, playing if it played. The status bar says "Tags saved." What the form doesn't show stays in the file.
- **Cancel** and **Esc** go back to the player, and ask first if something was changed.
- With changes that aren't saved, these two, selecting something else, closing the pane, Quick Look or the tab, and going to another tab ask "Save changes to the tags of “01 Copper Morning.mp3”?" with "Save", "Don't save" and "Cancel". Cancel goes back to the file and the form as it was. A tab that is closed already has no Cancel. Closing the window asks the same, with "They are lost if you don't save them." below it.

| When | It says |
| --- | --- |
| A year that isn't one | "Year takes four digits.", below the field |
| Track that is neither "3" nor "3/12", or over 9,999 | "Track takes a number, or a number and the total, like 3/12.", below the field |
| The same for Disc | "Disc takes a number, or a number and the total, like 1/2.", below the field |
| The name of an artist with a slash, when the artists were changed and ID3v2.3 will be written | "A slash separates artists in this kind of file, so other programs will read this as two.", quietly below the artists. It can be saved |
| A picture over 2 MB | "This picture is 2.51 MB. Large pictures make the file slow to open in some players.", quietly below the picture. It can be saved |
| A picture over 16 MB | "The picture is larger than 16 MB." |
| Neither JPEG nor PNG | "Choose a JPEG or PNG picture." |
| A picture that can't be read | "The picture can't be read." |
| Saving fails | "“a.mp3” is read-only." "“a.mp3” is open in VLC." with "Close VLC" below it, which closes the program and saves. "You don't have permission to change “a.mp3”." "Bex can't save “a.mp3” here without changing who may open it." "The connection to nas was lost." "“a.mp3” was moved or deleted." "There isn't enough space on the drive." "Another program has just changed “a.mp3”. Save again." Otherwise "The tags of “a.mp3” could not be saved." The form stays with all that was typed |

#### Editing a text file

The pencil ("Edit text") in the header of the pane and of Quick Look is there while plain text or code is shown that Bex can write again exactly as it was: up to 1 MB, in UTF-8 with or without a byte order mark, or in UTF-16 with one. It is there for the same files as a Markdown document, a CSV or TSV table and a web page too, and opens the text they are made of. A larger file, one that is cut off, and a text whose encoding was guessed have none; of a document or a table with a guessed encoding that is said after the pencil is pressed. It is off, and its tooltip says why, for a read-only file, in an archive and in S3, with the sentences of the tags. Nothing of the editor exists before the pencil is pressed.

- The text becomes an editor in the same place, at the same scroll position and zoom, with the caret at the top line that is shown. It has no colours while it is edited. A thin accent line at its left and "Not saved" below it say that something is different; they go when it is as it was again.
- A document, a table or a page turns into its text, and is drawn again after Save and Cancel. The editor of a table begins at the line of the row that is at the top, and the table comes back with the row that was at the top of the editor. The editor of a Markdown document begins at the paragraph at the top, if its first words are found in the text, else at the start; the document comes back where it was. A web page begins at its start, both times.
- **Save** (Ctrl+S) is off until something is different. The file keeps its encoding, its byte order mark or the lack of it, the line end of every line that wasn't touched, its attributes, rights, creation date and streams. A new line ends like its neighbour. The preview comes back, and the status bar says "File saved." The text that was saved stays on the screen until the new preview is there: nothing older is seen in between, and nothing empty.
- **Cancel** and **Esc** go back to the preview, and ask first if something was changed. So do selecting something else, closing the pane, Quick Look or the tab, and going to another tab: "Save changes to “notes.txt”?" with "Save", "Don't save" and "Cancel". Cancel goes back to the text as it was. A tab that is closed already has no Cancel. Closing the window asks the same.
- When the editing ends, the keyboard goes back to where it was before the pencil: normally the list with the same file, so that Down goes to the next one. If the pencil was pressed with the keyboard, back to the pencil. Never to the whole pane. The same after editing tags.
- If another program changed the file meanwhile, the editor stays as it is, and Save asks "“notes.txt” was changed by another program." "If you overwrite it, those changes are lost." with "Overwrite" and "Cancel". The keyboard starts on Cancel.
- Where a file can't be opened for editing, the reason is shown in the place of the text, with "Close". "“notes.txt” has letters that Bex can't be sure to save as they are." "“notes.txt” is too long to be edited here." "“notes.txt” could not be read."
- Saving fails with the sentences of the tags; otherwise it says "“notes.txt” could not be saved." The editor stays with all that was typed.
- More than 32 MB of text isn't taken: "This is too much text to paste here."

| Key, in the editor | |
| --- | --- |
| Arrows, Ctrl+Left, Ctrl+Right | One letter or line, one word. With Shift they select, as do all keys below |
| Home, End, Ctrl+Home, Ctrl+End | Start and end of the line, and of the text |
| PageUp, PageDown | One page |
| Ctrl+A, Ctrl+X, Ctrl+C, Ctrl+V | Select all, cut, copy, paste |
| Ctrl+Z, Ctrl+Y | Undo, redo |
| Tab | A tab. Shift+Tab leaves the text |
| Ctrl+S, Esc | Save, Cancel |

### Quick Look

- **Space** opens it for the selection and closes it. While it shows a sound, Space plays and pauses instead, and Esc closes. It opens on the next frame with name and icon.
- Up and Down move the list's selection and the preview follows. With several items selected, Left and Right go through them: "Item 2 of 3".
- The list keeps the focus, so F2, Delete and Enter do what they always do. Enter opens the file in its app and closes Quick Look.
- F11 or the button fills the window. Space or Esc closes from there too.
- PageUp, PageDown, Home and End move through a document. A video does not play: it shows a still picture and its facts, and Enter opens it in its program.
- Clicking outside closes it, and the click still counts.
- It never takes part in Alt+Tab, and closes with the tab.

## 12. Context menus

Order matters more than length: people find items by position. An item that can't apply is left out. One that applies but can't run now is disabled. `—` is a separator, and `[…]` is the row of labelled icons at the top.

### Items

| Target | Menu |
| --- | --- |
| **File** | [Cut, Copy, Rename, Share, Delete] — Open (Enter) · Quick Look (Space) · Open with ▸ — Compress to ▸ · Copy as path (Ctrl+Shift+C) · Copy network path · Properties (Alt+Enter) — Show more options (Shift+right-click) |
| **Folder** | [Cut, Copy, Rename, Share, Delete] — Open (Enter) · Open in new tab (Ctrl+Enter) · Open in new window (Shift+Enter) — Pin to navigation pane · Open in terminal · Scan storage — Compress to ▸ · Copy as path · Copy network path · Properties — Show more options |
| **Archive** | As a file, with a group after Open with: Extract here · Extract to “name\” · Extract to… |
| **Program** | As a file, with "Run as administrator" (Ctrl+Shift+Enter) after Open |
| **Picture** | As a file, with "Set as desktop background" and "Rotate right" after Open with |
| **Several items** | [Cut, Copy, Rename, Share, Delete] — Open — Extract here · Extract each to its own folder (all archives) — Compress to ▸ · Copy as path · Copy network path · Properties — Show more options |
| **Search result** | As its type, with "Open file location" after Open |
| **Item in an archive** | [Copy] — Open · Quick Look — Extract to… · Properties |

- Paste is in the row when the target is a folder and the clipboard has files, or a picture or text that can be pasted there as a new file (section 13).
- "Open with" lists the apps Windows suggests, then "Choose another app". Each app has its own icon, as File Explorer shows it; until Windows has given it, its place is empty. "Compress to" has "ZIP file", "7z file" and "TAR file".
- "Show more options" opens Windows' own menu, including everything other programs added to it. It is slower, so it is never loaded before it is asked for.
- "Copy network path" is there only for what is on a network drive with a letter. It copies `\\server\share\Projects\plan.docx` for `S:\Projects\plan.docx`, one per line and without the quotes of "Copy as path": it is made to be sent to a colleague, and File Explorer's address bar opens no path in quotes. The start is what the letter was mapped to, as Windows says it: a DFS path is followed no further. If Windows can't say, as when the drive was disconnected while the menu was open, the clipboard stays as it is and the status bar says for 8 seconds: "Nothing was copied: Windows doesn't say which network folder S: stands for."
- Menus open within one frame. Nothing in them waits for another program.

### Empty space

View ▸ · Sort by ▸ · Group by ▸ — Paste (Ctrl+V) · Undo move (Ctrl+Z) — New ▸ — Open in terminal (Ctrl+`) · Scan storage · Copy as path · Copy network path — Properties (Alt+Enter) — Show more options

### Elsewhere

| Target | Menu |
| --- | --- |
| **Column header** | Fit this column · Fit all columns — Name (checked, disabled) · Date modified · Type · Size · Date created · Attributes · Dimensions · Length |
| **S3 object** | [Copy, Rename, Delete] — Download · Quick Look · Open — Copy S3 URI · Copy link ▸ (1 hour, 1 day, 7 days) — Properties |
| **S3 folder** | [Copy, Rename, Delete] — Open · Open in new tab — Download · Upload here… — Copy S3 URI · Properties |
| **S3 empty space** | View ▸ · Sort by ▸ — Paste — Upload files… · Upload folder… · New folder — Copy S3 URI |
| **Storage tile or row** | Open · Open file location · Quick Look — Delete — Copy as path · Properties |
| **Terminal** | Copy · Paste — Find… · Clear — Open folder |
| **Status bar operations** | Pause all · Cancel all |

Tabs are in [section 7](#7-tabs), navigation pane items in [section 8](#8-navigation-pane).

**Working a menu.** Up and Down move and wrap, and pass greyed-out items by. Right or Enter opens a submenu, Left or Esc closes it and leaves the menu open. The first letter of an item chooses it, or moves between items with the same letter. A submenu opens after the pointer is still on its item for 120 ms, or at once with a click. Moving along the item counts as still, moving down over it doesn't. It stays open while the
pointer crosses toward it. A menu and a submenu are complete in their first frame and gone in the next, see the [design language](design-language.md#10-motion). A submenu whose items are looked up, such as "Open with", shows once they are there. Only when that takes more than 150 ms does it show "Loading…" first. Until it shows, keys do nothing but Left and Esc, which call it off. Clicking outside closes the menu, and that click does nothing else. A right-click outside closes it and opens the menu of what is there. In the list of a dropdown, F4 and Alt+Up or Alt+Down close it without changing the choice, as they open it.

## 13. File operations

### What the person sees

| How long it takes | What shows |
| --- | --- |
| Under half a second | Only the result, in the status bar: "Moved 12 items" and "Undo", for 8 seconds |
| Longer | A small meter and "1 operation" in the status bar |
| Until the person answers | "1 operation needs an answer" with the caution sign in the status bar, and no meter unless another operation is at work. A click opens the flyout, where "Choose…" is |
| Over 2 seconds | The flyout opens once by itself. If closed, it stays closed for that operation |

Items that have arrived in the folder on screen show up as they finish and are selected at the end, if the selection hasn't changed since.

**Flyout.** Title "File operations". Newest first. Each has a title, a meter, "812 MB of 1.84 GB, 610 MB/s" and "About 2 seconds left". Time appears after 2 seconds, rounds to 5 seconds under a minute and to minutes above, and never jumps up and down. It goes up only when it was much too short, or too short for 3 seconds. None shows while nothing arrives.

| State | Second line | Action |
| --- | --- | --- |
| Getting ready | "Counting items… 1,914" | Cancel |
| Comparing names | "Comparing names… 1,914 of 15,000" while the only thing that happens is that files with the same names are found. The status bar says "Comparing names… 1,914" in place of the meter and "1 operation" | Pause, Cancel |
| Running | Amount, speed, time left | Pause, Cancel |
| Waiting | "Waiting for another operation on Projects (P:)" | "Start now" |
| Server doesn't answer | "Lost the connection to \\files01. Still trying…", or "Can't reach \\files01. Still trying…" while nothing is done yet. For a server whose certificate is refused: "The certificate of backups-prod isn't trusted. Still trying…", and trusting it in a tab lets the operation go on. No speed and no time left. For S3 it names the bucket | Pause, Cancel |
| Paused | "Paused at 43%" | Resume, Cancel |
| Needs an answer | "Waiting for your choice on 3 files" | "Choose…" |
| Finished | "148 MB in 0.4 seconds" | "Undo" |
| Finished with problems | "211 of 214 items copied" | "Show 3 problems" |
| Cancelled | "Stopped after 812 of 1,914 items" | "Undo" |

Titles: "Copying 214 items to P:\releases", "Moving…", "Deleting…", "Extracting vendor-firmware-2.4.1.zip", "Compressing 12 items to photos.zip", "Uploading…", "Downloading…". After: "Copied", "Moved", and so on. Finished ones leave after 10 seconds, or 5 minutes with problems.

The taskbar button shows the combined progress, red when something failed, yellow when something waits.

Closing the last window while something runs asks: "2 operations are still running. If you cancel them, what is done so far stays as it is." with "Finish, then close", "Cancel them and close" and "Keep Bex open". After the first one the status bar says "Bex closes when this is done." with "Keep Bex open", and the flyout opens. If one of them fails, Bex stays open.

**When a question comes by itself.** Within 5 seconds of starting or answering the operation, its dialog opens. Later, and whenever the keyboard is in a text field or a terminal, only the flyout opens, without taking the keyboard. A key only answers a dialog that came by itself when the person can have seen it, because Enter and Space press "Continue", and what that replaces is gone. The dialog ignores keys in its first second, for half a second after every key that came too early, and for 3 seconds after a key it has no use for: a letter, an arrow, Ctrl+L. A Space after such a key is part of a text and starts those 3 seconds again. Esc, which decides nothing, only waits for the first two. The first key that counts, or a click in the dialog, ends all of this. The times are measured when a key arrives. After "Decide later" the operation asks nothing by itself any more until the person answers one of its questions.

### Pasting a picture or text

- With no files on the clipboard, Paste makes a file of the picture there, `Pasted picture.png`, or else of the text, `Pasted text.txt` (UTF-8, the text as it is). A picture keeps its transparency.
- If the name is taken, the file gets a number, as with Keep both: `Pasted picture (2).png`. It is selected and its name is open for editing, like that of a new folder. Pasted into a folder in the list, it is only put there. Undo takes it away again, as "Undo new file".
- Only in a folder on this PC or on a network drive. In S3, in an archive, on Home and in search results, Paste is for files alone.
- What doesn't work is said like that of a new file, and nothing is left behind: "Couldn't create “Pasted picture.png”. There is more than 256 MB on the clipboard.", "The picture on the clipboard can't be read.", "It isn't on the clipboard any more." or "Another program is using the clipboard."

### Conflicts

Files without a conflict are copied first. Then one dialog asks about the rest.

- Title "Replace or skip files". Text: "3 files in **P:\releases** have the same names as files you're copying."
- One row per file: name, what is being copied, what is already there, with the newer date in semibold and "newer" or "older" in words. Where both are equal, "same size and date" stands instead of the size of the one that is there. The choice is "Replace", "Skip" or "Keep both".
- Starting choices: Replace if the new one is newer, Skip if it is older or has the same size and date. The content isn't compared, and nothing says that it is the same.
- "Apply to all": Replace · Skip · Keep both · Replace older files.
- A file that has changed since it was listed here is never replaced by that answer, "Apply to all" included. The dialog comes once more with only those files, as they are now, and with new starting choices. Skip and Keep both touch nothing that is there, so they are not asked again.
- "Continue" is the main button. "Decide later" and Esc leave the copy waiting in the flyout. "Cancel copy" stops and keeps what was copied.
- Keep both gives the new file a number: `report (2).pdf`.
- Folders with the same name merge without asking.
- Pasting into the same folder never asks. It makes `report - Copy.pdf`.
- Cutting and pasting into the same folder by another path (a letter made with `subst`, a mapped drive, a link) moves nothing and says "“report.pdf” is in that folder already."

### Deleting

- Delete moves to the Recycle Bin without asking, unless the setting says to: "Move 12 items to the Recycle Bin?" with "Move to Recycle Bin" and "Cancel".
- Shift+Delete always asks. One item: "Delete “report.pdf” permanently? You can't undo this." Several: "Delete 12 items (148 MB) permanently? You can't undo this." Buttons "Delete permanently" and "Cancel". Focus starts on Cancel.
- For the double-click time after a click opened a dialog, the dialog ignores the pointer: the second half of a double click must not answer a question that nobody has read. Nor does the second half of a double click on an answer reach what was behind the button.
- Where there is no Recycle Bin, one question for all of them: "Delete 12 items permanently? They're on a network drive, which has no Recycle Bin. You can't undo this." Other reasons: "It's on a drive that has no Recycle Bin." (also on a letter made with `subst`: File Explorer deletes for good there too) "It's too large for the Recycle Bin." "It's in S3, which has no Recycle Bin." and, for several reasons, "The Recycle Bin can't take them." Same buttons, and focus starts on Cancel. What the Recycle Bin does take goes there without waiting for the answer.

### Problems

The rest of the operation goes on. Problems are collected in one list with "Try again", "Skip" and "Skip all".

| Problem | Text | Buttons |
| --- | --- | --- |
| In use | "“Q4 capacity review.pptx” is open in PowerPoint. Close it and try again." Several: "is open in Word and Excel. Close them and try again.", "in Word, Excel and Acrobat", "in Word, Excel and 2 more". If the program is unknown: "is open in another program." | Close PowerPoint (see below), Try again, Skip |
| Being deleted | "“report.docx” is being deleted and can't be used any more." Somebody has deleted it, and it goes when the last program that has it open closes it. Windows calls that a missing permission; Bex never does. The other way round, Bex says it only where Windows' inner code does: a file that somebody has no permission for is never said to be deleted. | Skip. Try again too, if it is not the item itself but what has its name in the target. OK alone, if the operation is a delete: see below |
| No permission | "You need administrator permission to change “hosts”." | Continue as administrator, Skip |
| No permission, on a server | "You don't have permission to change “handin” on this server." For the source of a copy, which only has to be read: "to open “plan.docx” on this server." | Try again, Skip |
| May not replace, on a server | "You don't have permission to replace “report.pdf” on this server." For several files in one folder: "to replace files in “handin” on this server." Only if a file may be added to that folder; otherwise it is the row above, and names the folder. | Keep both, Skip |
| Disk full | "Projects (P:) is full. This copy needs 12.4 GB more." | Scan storage, Try again, Cancel copy |
| Too large for the drive | "“win-build.vhdx” is too large for USB (E:). Files on FAT32 drives can be up to 4 GB." | Skip, Cancel copy |
| Source gone | "“notes.txt” was moved or deleted." | Skip |
| Connection lost | "Lost the connection to \\files01. 812 of 1,914 items were copied." | Resume, Stop |
| Certificate refused | "The certificate of backups-prod isn't trusted. Open it in a tab to look at the certificate. 1 of 3 items were copied." | Resume, Stop |
| Name not allowed | "“aux.txt” isn't a name Windows allows." | Rename, Skip |
| Read-only | "“plan.docx” is read-only." | Change it anyway, Skip |
| Whole drive, share, server or bucket | "“projects” is a whole shared folder. Bex never deletes, moves or renames one. Open it to change what's in it." In the same way "is a whole drive", "is a whole bucket"; for a server "“\\files01” is a server. Bex never deletes, moves or renames one." Refused before anything is touched, on every road: keys, menus, drags, undo, `bex-cli`. | Skip |
| Emptied, but still there | "Everything in “held” was deleted. The empty folder itself is still there, because it's open in another program." Other reasons: "it's open in PowerPoint", "you don't have permission to delete it", "Windows couldn't delete it". | As for the reason |
| Into itself | "“team” can't go into itself." If it is the same folder under another name: "“a.txt” is in that folder already." | Skip |
| Moving would lose data (alternate streams, to FAT, exFAT or S3) | "“plan.docx” has additional data that USB (E:) can't hold. If you move it there, that data is lost." | Move it anyway, Skip |
| Unknown | "Couldn't copy “x.bin”. Windows says: *system text* (0x80070570)." | Try again, Skip |

A delete that ends like this has worked, only not yet: a program holds the file in a way that can't be seen beforehand, or somebody looks at the folder. So it is not "Skipped". The question is called "“a.txt” is not gone yet" and has one button, OK, which is also the button for a list of nothing but these. Afterwards the status bar and the panel say "“a.txt” will be deleted when it is closed", or "2 items will be deleted when they are closed". Behind other things that were done: "Deleted 8 items permanently, skipped 1. “a.txt” will be deleted when it is closed." The grey line in the panel counts them: "8 items in 2 seconds, 1 skipped, 1 still open".

"In use" is also the text when a file can't be *replaced* because somebody has it open, for which Windows gives the same code as for a missing permission: an administrator couldn't help. Bex's own previews are never the reason. They close the file, and show the new one afterwards. The same goes for deleting. On a network drive, a file that anybody has open is not deleted, also if their program would allow it: a server would only mark it, nobody could open it from then on, and it would go when they close it, whatever the person has chosen by then. So "Skip" leaves the file as it was, and "Try again" deletes it once it is closed. On a FAT or exFAT disk it is the same. On other disks of this PC, a file whose program allows it is deleted at once, as in File Explorer. An empty folder on a network drive goes when the last who looks at it leaves it. A file with several names (hard links) counts as open there if it is open under any of them. And a preview that nobody scrolls lets its file go after three seconds, so that other people on a shared drive can save over it.

**Closing the program that has it open.** The first button is "Close PowerPoint", with the name that Windows gives the program. It is "Close it" when that name is longer than 22 characters, and "Close them" for several programs. It does what a click on the X of that program's windows does (`SC_CLOSE`, not a bare `WM_CLOSE`: some programs take that for the Task Manager and don't ask), so the program itself asks about unsaved work; Bex never ends one by force. Then the question says "Waiting for PowerPoint to close. It may be asking you something." (several: "Waiting for Word and Excel to close. They may be asking you something."), and its first button is grey. "Try again", "Skip" and Esc still work. A program that is still there after 0.7 seconds comes to the front, unless the person has gone to another one. As soon as it has let go of the item, Bex goes on by itself, with everything else that only this program held too. After 20 seconds the question is back as it was, and nothing has been done. The main button, for Enter, stays "Try again".

There is no such button when one of the programs can't be closed like that: a service, a part of Windows, File Explorer, Bex itself, a program of somebody else or with more rights than Bex, and one without a window of its own, such as a command line. It is named all the same. For a folder, Bex names who has something in it open, or uses it as its current folder; it looks for up to 2 seconds, and not on network drives. What somebody on another PC has open is "another program". In the list of several problems, a row has "Close PowerPoint" and "Skip"; "Try again" is below the list, for all. All of this goes for every operation that finds a file in use, not only for deleting.

What needs an administrator is asked once for all of it, with one prompt from Windows, and the text names the folder when that is what is protected: "You need administrator permission to change “tools”."

On a network drive an administrator is never offered: the server decides, and becoming administrator on this PC changes nothing there. What a server refuses for the same reason is one question for all of it, like what needs an administrator. A folder that only takes files (one may add them, and not change or delete them again) takes files of any size from Bex, under their own names. What was half written there when a copy is stopped or the connection is lost is deleted by the server, because the person couldn't.

### Undo

Undo and redo cover move, copy, rename, new folder or file, delete to the Recycle Bin, extract and compress. Fifty steps, shared by all windows, until Bex closes. Undoing a copy or an extract moves the new files to the Recycle Bin. If something changed since, Bex says so and does nothing:
"Can't undo the move. “report.pdf” has changed since." Permanent deletes and everything in S3 can't be undone, and say so before they happen.

- Pressing Undo several times undoes one after the other. If one of them doesn't work, those after it are not tried.
- **Undo never reaches past the last thing that was done.** What can't be undone has its place among the steps all the same. Ctrl+Z says so and changes nothing, and only the next Ctrl+Z is about the step before: "Can't undo the copy. The file it replaced is gone." or "The 3 files it replaced are gone." After a permanent delete "Can't undo the delete. It was permanent." After anything in S3 "Can't undo the copy. Nothing in S3 can be undone." When the disk was too full to note what was done "Bex couldn't write down what it did." While the last operation still runs or waits "Can't undo the copy. It isn't finished yet." with "Show". Redo does the same: "Can't redo the copy. What it made was deleted permanently." What did nothing, because everything was skipped or it was stopped before, has no place.
- File Explorer keeps the same order after a copy or a move that replaced a file: Ctrl+Z is about that one, and the next about the step before (seen on Windows 11 24H2). Two things **Bex** does differently. File Explorer deletes the copy, and neither the new nor the old file is left in the folder. After a permanent delete its Ctrl+Z undoes the step before the delete and says nothing.
- The next Ctrl+Z counts only when the person can have read that: one that comes within a second does nothing, and starts that second again. So neither pressing it twice nor holding it down undoes something older. The same goes after "“report.pdf” has changed since."
- A copy that replaced another file stays, because the other one is gone. That is said at once: "Copied 5 items. Undo won't bring back the 3 files it replaced." and afterwards: "Undid copy of 5 items, except 3 that replaced other files". What was moved goes back in any case: "Undid move of 5 items. The 3 files it replaced can't be brought back." For a delete: "Deleted 5 items. Undo won't bring back the one that was deleted permanently."
- When every file replaced another one, there is no "Undo", and the count is said all the same: "Copied plan.txt. It replaced 1 file, which can't be brought back." or "Copied 3 items. It replaced 3 files, which can't be brought back." For S3: "Copied plan.txt. It replaced 1 file. Nothing in S3 can be undone." It also stands behind "Stopped copying after 3 items" and behind a problem.
- Of an operation that was stopped, it names what was done and not what was chosen: "Stopped copying after 1 item" and then "Undid copy of 1 item".
- When it doesn't work now but may later, it can be tried again: "Can't undo the move. Bex can't reach \\files01."
- "Can't undo the delete. “report.pdf” isn't in the Recycle Bin any more."
- Undoing a copy where there is no Recycle Bin asks first: "Delete 3 items permanently? Undoing the copy removes them. They're on a network drive, which has no Recycle Bin. You can't undo this."

## 14. Archives

- Reads ZIP, 7z, TAR with gzip, bzip2, xz or zstd. Creates ZIP, 7z and TAR.
- Until Bex reads RAR, CAB and ISO, they are files like any other: Enter hands them to Windows, which opens or mounts them, and there is no Extract.
- **Enter** opens an archive like a folder, read-only. Files can be previewed, copied and dragged out. Opening a file inside extracts a read-only copy to a temporary folder. Dragging one extracts an ordinary copy, with the date it has in the archive, and gives that to the target ([section 4](#drag-and-drop)).
- **Extract here** puts the contents next to the archive, exactly as they are inside.
- **Extract to “name\”** makes a folder with the archive's name without its extension, or without both for a packed TAR: “t70\” for t70.zip, t70.tar.gz and t70.tgz. The menu names the folder that is made. If the archive holds a single folder with that same name, there is no second level.
- **Extract to…** asks for a folder, starting with the one the archive is in. It has "Show files when finished", on by default.
- The command bar's Extract button does Extract to “name\”. Its chevron has all three.
- Afterwards the new folder is selected. With "Extract here", the new top-level items are.
- Several archives: one operation each, all in one row of the flyout, "Extracting 4 archives".
- **Compress to** starts at once, next to the items, named after the single item or the folder, and opens the name for editing. No dialog.
- Files that are copied in an archive with Ctrl+C can be pasted in Bex, not in other programs. Pasting extracts them.
- A protected archive asks for its password when it is opened like a folder, and again when a file in it is opened if that was cancelled. The same question comes when a file is dragged and the password isn't known yet; that drag is over, and the next one works. The answer holds for the list, the preview and everything opened from it. While the names are protected too, the list says "“payroll.7z” is protected." with the button "Enter password…".
- Progress, conflicts, problems and undo are the same as for copying, but for one starting choice: a newer file from an archive starts with "Keep both", because what it would replace is gone for good. Extraction goes to a hidden temporary name first, so a cancelled one leaves nothing half-written. That folder is always a new one: if Bex was ended by force and somebody has changed a file in the hidden folder that stayed, extracting again leaves it alone.
- If Bex is ended by force (Task Manager, power), the next start of Bex on that PC removes the unfinished files it left, without a message. It removes only what it wrote down itself and nobody has changed since. When in doubt a file stays.

| Case | Text |
| --- | --- |
| Encrypted | "“payroll.7z” is protected." Field "Password", buttons "Extract", or "Open" when it was opened, and "Cancel" |
| Wrong password | "That password doesn't open this archive." |
| Damaged | "“logs.zip” is damaged. 212 of 230 files could be extracted." or "Nothing could be extracted." Button "Show problems" |
| Damaged, when it is opened | "“logs.zip” is damaged or is not an archive." Button "Try again" |
| Unsafe names | "3 files in “x.zip” tried to extract outside this folder and were skipped." |
| Missing part | "Part 3 of “backup.7z” is missing. Put backup.7z.003 in the same folder and try again." |
| Unsupported | "Bex can't open RAR archives.", for one that is called .zip |

Files extracted from an archive that came from the internet keep that mark.

## 15. S3

### Add S3 location

| Field | Rules |
| --- | --- |
| Name | Filled with the bucket's name, or the server's, until edited. If another location has that name, a number is added: "s3.company.local (2)". Left empty, it fills again. Must be unique |
| Endpoint | Has to be filled in: Bex goes to no server that nobody typed, not even to Amazon's. Hint: "For example https://s3.company.local:9000". `https://` is added when missing |
| Region | `us-east-1`. If a test finds another one, that takes its place |
| Bucket | May be empty, which lists every bucket the account can see |
| Prefix | "Optional, for example releases/2026/" |
| Sign in with | "Profile in .aws\credentials" · "Access key" · "Environment variables" · "No sign-in (public bucket)" |
| Profile, or Access key ID and Secret access key | Depends on the choice above. The secret is hidden and has a show button |
| Use path-style addresses | On |

- Pasting `s3://bucket/prefix`, or a bucket URL, in Bucket fills the matching fields. So does pasting one in Endpoint while Bucket is empty.
- "Test connection" says what it learned: "Connected. The bucket is readable. Uploading and deleting are not allowed for this profile." or the error below. "Add" runs the same test. If it fails, the button becomes "Add anyway". A test takes 25 seconds at most. A server that is busy gets 4 seconds: "s3.company.local is busy (503). Try again in a moment." Over http:// it begins with "Connected, without encryption."
- The answer stands between the fields and the buttons, and doesn't scroll away with the fields in a low window.
- Secrets go to Windows Credential Manager, never to Bex's settings file. Profiles are read from the AWS files each time and not copied.

### Browsing

- Prefixes look like folders and come first. Columns: Name, Last modified, Type, Storage class, Size. Folder sizes are not counted, because each count costs requests: "Calculate size" is in the menu.
- The first page of 1,000 shows as soon as it arrives. More pages load by themselves up to 10,000 objects, then when you scroll near the end.
- Status bar while loading: "1,000 objects, loading more…". Done: "4,218 objects". At the limit: "First 10,000 objects".
- Name order is right at any time, because S3 lists by name. Sorting by another column needs every object. If some are missing: "Sorted the first 10,000 objects." with "Load all".
- The search box filters by prefix on the server. "Nothing in nightly/ starts with “db-”."
- Refresh is manual. S3 doesn't report changes.
- Objects in Glacier or Deep Archive show a clock on their icon. Opening or downloading one says "“2024.tar.zst” is archived. Restoring it takes hours and may cost money." with "Restore…" and "Cancel".

### Addresses of places in S3

- "Copy S3 URI" copies a web address that names the server, because the same bucket can be on several: `https://s3.dc1.example.internal/backups-prod/nightly/plan%20b.docx`. It is the endpoint as it was typed, with its port and path, then the bucket, then the key with everything encoded that chats and mail would cut or change. A folder ends in `/`. The bucket is in the path, also where Bex itself asks for it in front of the server's name. Several items are one to a line.
- It isn't signed and lets nobody in. "Copy link" makes the links that do.
- The address bar and the palette open such an address in a saved location of that server: the one that starts closest to it, or else one that shows all buckets. `https://backups-prod.s3.dc1.example.internal/nightly/` is understood too. Whether it says http or https makes no difference: Bex asks the endpoint that was saved.
- If that server has no location for the bucket, or the server isn't saved, "Add S3 location" opens with endpoint, bucket and prefix filled in. It never opens the same bucket on another server.
- Bex asks no server that isn't saved, so for one of those it goes by the look of the address: a part of the server's name begins with "s3" or contains "minio", or the port is 9000, there is a bucket, and nothing begins with `?` or `#`. Every other web address goes to the browser.
- While the address bar is edited, it says `s3://backups-prod/nightly/`.

### Changing

- Download goes to Downloads, and "Download to…" asks. Upload, download and copy use the flyout, run several parts at once, and resume after a lost connection.
- Paste and drop upload. What is dragged to a folder on this PC is downloaded, and to another place in S3 copied.
- Opening an object opens a copy in the temporary folder. The copy is read-only, so that a program asks where to save instead of saving where nobody looks. The status bar says "Opened a read-only copy of “report.docx”. Changes to it don't go to S3." until something else is selected. Copies are deleted after a day, but never one that somebody changed, nor what was saved beside it.
- Rename copies and then deletes. For a folder with objects in it: "Rename this folder? S3 will copy 1,204 objects (86.0 GB) and delete the originals." with "Rename" and "Cancel". An empty folder is renamed at once.
- Delete always asks: "Delete 2 objects (81.9 GB) from backups-prod? S3 has no Recycle Bin." with "Delete permanently" and "Cancel". If the bucket keeps versions, the second sentence is "Earlier versions stay in the bucket." With a folder among them, the title has its name and the last line says what is in it: "Delete “nightly” from backups-prod? S3 has no Recycle Bin. You can't undo this." and "Deletes 1,204 objects (86.0 GB).", or "There are no objects in it."
- Both questions show at once and count while they are open: "Counting…", then "Counting… 3,000 objects so far". "Rename" waits for the count. "Delete permanently" doesn't. If counting fails, the question says so: "Bex couldn't count what is in it."
- "New folder" makes an empty object that ends in `/`, and opens its name for typing.
- The address of an object opens its folder with the object selected. An address where nothing is: "There's nothing in S3 at “nightly”." and "Check the address. What you upload here makes the folder."
- When a location is read-only, Upload, Rename, Delete and New folder are disabled, with the tooltip "This profile can't change objects here."

| Problem | Text | Button |
| --- | --- | --- |
| No access | "The profile dc1-readonly can't list this bucket. Ask for s3:ListBucket on backups-prod." | Edit location |
| Wrong key | "S3 doesn't recognize this access key." | Edit location |
| Wrong secret | "The secret key doesn't match the access key." | Edit location |
| Sign-in expired | "The sign-in for profile dc1-admin has expired. Run aws sso login --profile dc1-admin and try again." | Open terminal, Try again |
| No such bucket | "There's no bucket named backups-prd at s3.dc1.example.internal." | Edit location |
| Wrong region | Fixed silently when S3 says which one is right | |
| Clock is wrong | "This PC's clock is 9 minutes off, so S3 refuses to sign in. Set the time and try again." | Open time settings |
| Can't reach it | "Can't reach s3.dc1.example.internal. Check the network or VPN." | Try again |
| Refuses connections | "s3.dc1.example.internal refuses connections. Check the port in the endpoint, and whether the S3 server is running." | Try again, Edit location |
| Untrusted certificate | "The certificate for s3.dc1.example.internal isn't trusted by Windows. This PC doesn't know whoever issued it. Ask IT whether this is the server's certificate before you trust it." For one the server made itself, the second sentence is "The server made it itself: it is self-signed." | Show certificate…, Edit location |
| Issuer's certificate missing | "The certificate for s3.dc1.example.internal can't be checked: this PC doesn't have the certificate of whoever issued it, and the server doesn't send it. Other programs fetch such a certificate from the network without a word. Bex can ask pki.example.internal for it." When the one above the issuer is missing: "… this PC doesn't know the authority above whoever issued it, and the server doesn't send its certificate. Other programs …" | Fetch certificate from pki.example.internal, Show certificate…, Choose certificate…, Edit location |
| The same, and the certificate names no address | "… and the server doesn't send it. Bex can't fetch it, because the certificate doesn't say where it is. Ask IT whether this is the server's certificate before you trust it." For an address that Bex never asks: "… Bex can't fetch it: the certificate names an address for it, but none that starts with http://. Ask IT …" | Show certificate…, Choose certificate…, Edit location |
| Fetching the issuer's certificate | "Asking pki.example.internal for the missing certificate…" | Stop |
| It couldn't be fetched | "Bex asked pki.example.internal for the missing certificate, but it didn't answer. The certificate for s3.dc1.example.internal still can't be checked. Ask IT for a file with the certificates above it." Instead of "it didn't answer": "this PC can't find a server with that name" · "it can't be reached" · "it has none there (HTTP 404)" · "it wants a sign-in, which Bex doesn't give" · "it names another address, which Bex doesn't follow" · "what it sent isn't a certificate" · "the certificate it sent isn't the one that issued this one" | "Fetch certificate from pki.example.internal", or "Try to fetch it again" once it was asked, Show certificate…, Choose certificate…, Edit location. When the sentence is a warning (the two rows "Another certificate than …"), it stays as it is, with one more behind it: "Bex asked pki.example.internal for a certificate that is missing, but it didn't answer." "Show certificate…" is the first button then, because whoever makes a certificate chooses where its issuer's would be |
| Fetched, and one more is missing at another server | "The certificate for s3.dc1.example.internal can't be checked yet: Bex fetched a certificate that was missing, and the one above it is missing too. Other programs … Bex can ask ca.example.com for it." | Fetch certificate from ca.example.com, Show certificate…, Choose certificate…, Edit location |
| Fetched, and the authority is unknown | "The certificate for s3.dc1.example.internal isn't trusted by Windows. Bex fetched the missing certificate from pki.example.internal. The chain is complete now, but it ends at an authority this PC doesn't know. Ask IT whether this is the server's certificate before you trust it." | Show certificate…, Edit location |
| A chosen file doesn't reach it | "Bex can't get from the certificate for s3.dc1.example.internal to the one in root.pem: one in between is missing, or it is the wrong file. Ask IT for one file with all certificates above the server's." If the certificate names an address: "… Other programs fetch such a certificate …" as above, with its button | Show certificate…, Choose certificate…, Edit location |
| No encryption | In the pane: "Can't connect". "Can't make a secure connection to s3.dc1.example.internal." and one of: "This PC and the server have no version of encryption in common. Ask IT: the server has to allow TLS 1.2, with a cipher that Windows has, because this PC doesn't have TLS 1.3. No Windows 10 has it." · on a PC that has TLS 1.3: "… Ask IT: the server has to allow TLS 1.2 or 1.3, with a cipher that Windows has." · "This PC and the server may have no version of encryption in common. …" · "The server hangs up when encryption begins. It may not like the version. …" · "The server refused this PC. It may want a certificate from it, which Bex can't give. Ask IT." · "What answers there doesn't use encryption. Check the port in the endpoint, or ask IT." · "Windows' number for the reason is 0x80090304." No certificate was judged, so nothing here speaks of trust | Try again, Edit location, Copy details |
| Certificate for another name | "The certificate of this server is for another name, not for 10.20.0.15. Ask IT which address to use for it." | Show certificate…, Edit location |
| Expired certificate | "The certificate for s3.dc1.example.internal expired on 1 March 2026. Whoever runs the server has to renew it. Ask IT whether this is the server's certificate before you trust it." One that isn't valid yet: "… isn't valid before 1 March 2026. Check the clock of this PC." | Show certificate…, Edit location |
| Another certificate than the trusted one | "The certificate of s3.dc1.example.internal isn't the one you trusted before. The server may have a new one, it may be several machines with a certificate each, or somebody is between this PC and the server. Ask IT which it is before you trust it." If only another saved location trusts one for this address, the first sentence is "The certificate of s3.dc1.example.internal isn't the one that is trusted for this address in the location Reports." | Show certificate…, Edit location |
| Another certificate than the one Windows trusted | "Until now Windows trusted the certificate of s3.dc1.example.internal. Now the server shows another one. The server may have a new one, it may be several machines with a certificate each, or somebody is between this PC and the server. Ask IT which it is before you trust it." | Show certificate…, Edit location |
| Answers without encryption (dialog only) | While a location is added: "s3.dc1.example.internal:9000 doesn't use encryption, so the endpoint has to start with http://. Then everybody on the network in between can read and change what you transfer." | Use http:// |
| Answers without encryption, and shouldn't (in the pane only where Bex knows that it did) | "s3.dc1.example.internal:9000 answers without encryption now. It used encryption before. Somebody may be between this PC and the server. Ask IT." If nobody knows that it did, the first two sentences are "… answers without encryption, but this location is set to use it." or "… but the location Reports is set to use it." | |
| Certificate file is none | "There's no certificate in notes.txt. Choose a .pem, .crt or .cer file." | Edit location |
| No saved location | "Bex has no saved S3 location for this place. Add it in the navigation pane." If the saved locations could not be read, the two sentences below instead | |
| Slow down | Retried with growing pauses. After 30 seconds: "S3 is busy. Still trying…" | Stop |

**The saved locations can't be read.** When nothing in `connections.json` makes sense, Bex starts without locations and says so where they were: the first row below S3 in the navigation pane is "Locations couldn't be read", with a warning sign. Its tooltip, and the page of a tab from last time, say "The saved S3 locations couldn't be read. Their file is damaged. Bex has kept it as C:\Users\dana\AppData\Local\Bex\connections.corrupt.json. Add the locations again." The row opens a dialog that says the same, and is gone after that and at the next start. If the file could not be opened or moved, Bex doesn't write over it: "… Bex can't read C:\Users\dana\AppData\Local\Bex\connections.json, and doesn't write over it. It tries again when you add a location: if it still can't, that location is gone when Bex ends." Once it could read the file after all, its locations are there and the row is gone; if it is damaged, the row says that. A file with something else in the place of the locations counts as one in which nothing makes sense.

### Certificates

A server is trusted when Windows accepts its certificate. When Windows refuses it, nothing has been sent to the server yet but the greeting of the encrypted connection: no address, no key and no signature.

**An S3 location works with its endpoint and keys alone.** What Bex does then, without anybody's help, for a server of the location's own endpoint:

1. *Only the issuer's certificate is missing*, and the server's own certificate names an `http://` address for it: Bex asks there, once for each certificate and start of Bex, at most three times for one address of a server, for five seconds at most. "Checking the server's certificate…" is above the list while that lasts. Whoever leaves the place meanwhile has been refused nothing, so its row has no label. If Windows accepts the server then, that is all, and nobody is told.
2. *Windows still refuses it, and nothing is known about this address:* Bex remembers exactly this certificate, connects, and says so once, in a line above the list and beside the result of "Test connection". Only the server that proves in the handshake that it has the key of that certificate is remembered.
   - "Windows doesn't know the certificate of nas: the server made its certificate itself. Bex has remembered this certificate and will stop if it ever changes." With "Show certificate…", "Don't trust it" and a cross ("Close"). Closed, the line doesn't come back for that certificate; until then it does, also after a restart.
   - The reasons, joined with commas and "and": "the server made its certificate itself" · "this PC doesn't know whoever issued it" · "a certificate above it is missing" · "it is made for another name" · "it is out of date" · "it isn't valid yet by the clock of this PC" · "it isn't made for servers" · "Windows has something else against it" · "Windows refuses it". When the server sends its issuer's certificate, the end is "… will stop if it ever changes to one that isn't from the same authority."
   - "Don't trust it" forgets the certificate and ends the connection. From then on this location asks at this address, as with "Ask me first", until somebody trusts a certificate there, and nothing is remembered by itself for that server in the other locations either. "Forget" in the properties and in the dialog does the same.
   - The line is also above a page that says something else about the place, such as that the keys have no access. The result of "Test connection" has only "Show certificate…": the location isn't saved yet, and "Cancel" remembers nothing.
3. *Later* the same certificate connects without a word. Another one is refused as "Another certificate than the trusted one", and nothing is sent. The one exception is a renewal: the server sends its issuer's certificate both times, the same key of that issuer has really signed both, the names are the same ones, and the new one is valid now. Then it takes the old one's place: "The server nas has a new certificate from the same authority. Bex has remembered it in place of the old one." With the same buttons.

Never without a person, whatever the settings say: a server whose certificate Windows accepted until now, a certificate that was withdrawn or that Windows is set to distrust, an address of `https://` that answers without encryption, and a connection without encryption for another reason. When another saved location trusts another certificate for the same address, that counts as changed.

"The same address" is the server, with all its names in front: with virtual-host addresses `reports.nas:9000` belongs to `nas:9000`. A bucket's address that shows another certificate than the one that is known for its server is refused like a changed one. What Windows accepted is written down from the first "Test connection" on. Two copies of Bex on one data folder know what the other one has remembered, and neither overwrites it. An entry of `connections.json` that can't be read any more counts as a reason to ask, never as "nothing is known". A location with a certificate file remembers nothing: its own file, the `ca_bundle` of the profile it signs in with, or, only for a location that signs in with what the environment has, the one that `AWS_CA_BUNDLE` names. With another sign-in, such as an access key, Bex doesn't look at that variable.

Two settings (section 18) decide about it. "Ask me first" brings the page "Untrusted certificate" with "Show certificate…". With "Refuse", nothing that was trusted counts, also not by a person, until the setting is changed back. That is so at the moment it is chosen: connections that rest on such a certificate end, and the tabs of these locations read again. What was listed goes from the screen; the page then ends with "Ask IT to let Windows trust it. In Settings, Bex is set to refuse certificates that Windows doesn't know.", and in front of the certificate there is no trust button.

What a person can do. Two things can be done about it, both for one saved location only. The same dialog offers both.

| | Trust this certificate | Choose a certificate file |
| --- | --- | --- |
| For | Everybody who can compare a fingerprint with IT | Whoever got the certificate of the company's authority from IT |
| Remembers | The SHA-256 of that one certificate, for that address (`https://`, host and port) | The file. What it signed is trusted, and nothing else, not even what Windows trusts |
| Sets aside | Windows' whole verdict: who issued it, for which name, until when | Only that Windows doesn't know the authority. Name and dates still count |
| After a renewal | Asks again | Goes on |

- **Fetch certificate** is a third thing, and trusts nobody. Many servers leave out the certificate of whoever issued theirs. It names an address for it, and other programs go there without a word. Bex asks by itself once (above), and only for the issuer of the server's own certificate. Where that is switched off, was taken back, or is about a certificate further up, it asks when somebody presses the button that has the name of that server on it, "Fetch certificate from pki.example.internal": on the page of the tab, beside the result of "Test connection", and in front of the certificate. After a try of its own that failed, the button is "Try to fetch it again", below the sentence that names the server and the reason.
  - What comes is kept with the location, and Windows judges the server anew. Is the authority at the top known to Windows, or in the chosen file, the location works from then on, without the network. If not, it is refused as before.
  - The name on the button is the server that is really asked. Who made the certificate wrote the address, so Bex asks only plain `http://` addresses with nothing hidden in them: no `ldap:`, no `file:`, no `\\server`, no `https:`, no name and password in front of an @, no number that only a computer can read. The name has no letters but a to z, so one in another alphabet shows as `xn--…`. Of a long one the middle is cut out and the end stays.
  - One request, without a sign-in, without cookies, and not to anybody else: a server that names another address isn't followed. 15 seconds and 64 KB at most. "Stop" ends it. (Five seconds when Bex asks by itself.) Only the certificate that has really signed the one below it is taken, by itself or in a `.p7b`.
  - If the one above is missing too, Bex goes on, four at most, as long as it is the same server. Another server is another button with another name on it.
  - Afterwards a message says "Bex fetched the missing certificate from pki.example.internal. Windows trusts the server now." ("The server is trusted now." with a chosen file.) In the location's dialog the result begins with it. A copy that waits goes on.
- Both can be set. A connection is then accepted by whichever fits. IT's own remedy is better than either: the authority's certificate in every PC's Windows store, and Bex never asks.
- In the location's dialog the result has "Show certificate…" and "Choose certificate…", which opens the file. In a tab the second button is "Edit location".
- "Show certificate…" opens the certificate that was refused, titled "Certificate of s3.dc1.example.internal": Shown by, Issued to, For, Issued by, Valid, Windows' reason, Issued through, then SHA-256 with a copy button. "Trust this certificate", "Choose file…" and "Cancel". The keyboard starts on "Cancel".
- Whoever made the certificate wrote its names, and that can be an attacker. So "Issued to" and "Issued by" are in quotation marks, on one line without invisible characters, and at most 64 characters long. Under "For", what can't be the name of a server is "a name that can't be shown". No sentence quotes them, here or beside the error, and none sends people to a name from the certificate.
- Below that: "If IT gave you a file with the certificates above this one, up to the authority at the top, choose that file instead. Then every server with a certificate from there is trusted in this location, also after a renewal."
- SHA-256 and what trusting means stay above the buttons when the rest has to scroll: "Trust it only if it is your company's. If it isn't, somebody between this PC and the server can read and change everything you transfer. Anybody can make a certificate with these names, so ask IT for the SHA-256 fingerprint and compare the two."
- "Issued through" is the way up from the server's certificate, one line each, with where it came from: "“nas.example.internal”: sent by the server", "“Example Issuing CA”: missing on this PC". Also "found in Windows", "from the chosen file" and "fetched from pki.example.internal on 24 December 2026". It isn't there when the way has only one step. What IT has to install is in the last line. The names are cleaned and quoted like the others.
- "Show certificate…" in the line about a remembered certificate opens the same dialog about that one, with "Close" and "Don't trust it". Its meaning is: "Bex has remembered this certificate for this location. Nobody has checked it: ask IT for the SHA-256 fingerprint and compare the two. If they differ, somebody between this PC and the server can read and change everything you transfer."
- With "Refuse", the buttons in front of a refused certificate are "Close" and "Choose file…", and its meaning is "In Settings, Bex is set to refuse certificates that Windows doesn't know, so it can't be trusted here."
- "Copy details", below what trusting means, puts all that is known about the refusal on the clipboard as plain text, for whoever can explain it: Bex's version and the SHA-256 of its program, Windows' version, edition and build (a Windows Server is called that: "Windows Server 2022 build 20348"), the address, which versions and ciphers this PC offered and what the server chose or answered, every certificate the server sent (subject, issuer, dates, signature, key, SHA-256, and the addresses in it), where each issuer was found, what was fetched, from where and when, with which structure Windows was asked for encryption, every flag and number of Windows' judgement by name, the sentence Bex showed, and what was decided in this location: what Bex fetched by itself and from where, or why it couldn't, and which certificates were remembered, when, why and by whom. For a certificate that was accepted before Bex was started, and whose server wasn't asked since, it begins with "This certificate was accepted before Bex was started, and the server hasn't been asked again since. What Windows said then is at the end.", and has the certificate and the decisions. Never an access key, a secret, or anything of a bucket. The button then says "Details copied". On the page of a connection without encryption, and beside the result in the location's dialog, the same button copies what there is, and a message says "Copied the details".
- The trust button is only there, in front of the certificate, and not beside the error. What is trusted is the certificate on the screen: Bex doesn't connect again to fetch it.
- If it is another one than before, the dialog begins with the sentences of the error in red, and "Cancel" is the accent button. "Trusted before" shows the SHA-256 of the one that was trusted, until when it is valid, and when it was trusted, or "remembered by Bex on". The old one stays trusted until it is forgotten, because a server of several machines may show several.
- To say so, Bex remembers which certificates Windows accepted at the addresses of saved locations: the last 8 of each, in `connections.json` as `vouched`. They trust nothing. When a location is removed, those of its server go if no other location uses it.
- Windows' reasons: "The server made it itself (self-signed), so nobody else vouches for it." · "This PC doesn't trust whoever issued it." · "A certificate above it is missing on this PC, and the server doesn't send it." · "It is for another name, not for 10.20.0.15." · "It expired on 1 March 2026." · "It isn't valid before 1 March 2026. Check the clock of this PC." · "Whoever issued it has withdrawn it. Somebody may have stolen its key." · "Windows is set to distrust it." · "Its signature is wrong: somebody may have changed it." · "It isn't made for servers." · "Windows refuses it." The first one ends with Windows' number for it: "(0x800B0109)".
- What a location trusts is listed in its dialog and in the properties of its start and of its buckets, as "Trusted certificate": "s3.dc1.example.internal: 01:23:45:67:89:AB:CD:EF…, valid until 1 March 2027", with "Forget", whose tooltip is "This location stops until somebody trusts a certificate again." The rest is in the tooltip of the certificate. The properties are in the menu of a location in the navigation pane too, and open with the keyboard on "Calculate size", so that Enter forgets nothing. The button goes when it is pressed, and the keyboard is then on what is counted, so Esc still closes them. In the dialog, forgetting and trusting count when it is saved, and a dialog in which only "Forget" was pressed is saved without a test, whatever the sign-in. In properties, at once. "At once" is for a copy that is running too: connections that rest on a certificate that was forgotten end. Below one that Bex remembered by itself is when and why: "Remembered by Bex on 24 December 2026: the server made its certificate itself", or "…: a new one from the same authority".
- What was fetched is listed below that, as "Fetched certificate": "“Example Issuing CA”", with "Fetched by Bex from pki.example.internal on 24 December 2026" on a second line and a "Forget" of its own. The tooltip has the whole address and the SHA-256. 16 are kept, and the oldest goes first.
- With virtual-host addresses each bucket is a host of its own: what is trusted is listed for each, and compared with what is known about the whole server.
- Nothing turns the check off: a certificate that Bex remembers is one certificate, for one address of one location. `bex-cli` remembers and fetches nothing by itself. It refuses, says what the certificate is, and `s3 add --accept` trusts it; what a location in Bex trusts counts there too. What was trusted and forgotten is in the log, with address, fingerprint and Windows' reason.

## 16. Terminal tab

- Opens in the current folder: Ctrl+`, "Open in terminal", the new-tab chevron, or `cmd`, `powershell` or `bash` in the address bar.
- Shells: PowerShell 7 if installed, Windows PowerShell, Command Prompt, "Git Bash" if Git for Windows is installed, each WSL distribution. The default is in Settings. If the default is uninstalled, the first of them opens.
- The address bar shows the shell's folder and follows it when the shell reports it. Going somewhere with the address bar or navigation pane opens a folder tab, and never types into the shell.
- Because programs in a terminal need most keys, Bex keeps only these:

| Keys | Does |
| --- | --- |
| Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+1 to 9 | Switch tabs |
| Ctrl+Shift+W, Ctrl+Shift+T, Ctrl+Shift+N | Close tab, reopen closed tab, new window |
| Ctrl+Shift+P | Command palette |
| Ctrl+Shift+F | Find in terminal |
| Enter or F3, Shift+Enter or Shift+F3, in Find | The match above, the match below. The keyboard stays in the box: a command at the prompt must not run |
| Ctrl+Shift+C, Ctrl+Shift+V | Copy, paste |
| Ctrl+C | Copies if text is selected. Otherwise goes to the program |
| Ctrl+V | Paste |
| Ctrl+Shift+Up, Down, PageUp, PageDown | Scroll |
| Ctrl+`, F6, F11, Alt+F4 | As elsewhere |

- Everything else, including Ctrl+W, Ctrl+T, Ctrl+L, Ctrl+F, Ctrl+N, Alt+Left and Esc, goes to the program.
- Drag selects, double-click selects a word, triple-click a line, Alt+drag a block. Selecting doesn't copy. Right-click opens the menu.
- Ctrl+click opens a link or a path. A path opens a folder tab with the file selected. Files dropped on the terminal become quoted paths.
- Pasting several lines asks once: "Paste 14 lines? They may run as soon as they are pasted." with "Paste", "Cancel" and a "Don't ask again" box.
- 10,000 lines of history. "Clear" empties it and keeps the prompt.
- When the shell ends: "The shell exited with code 0. Press Enter to close this tab." with "Start again". The tab stays, and what the shell wrote can still be copied.
- Can't start: "Bex couldn't start pwsh.exe. The file wasn't found." with "Terminal settings".

## 17. Storage tab

- Opens from "Scan storage", the new-tab chevron, `Storage` in the address bar, or a click on the "71.4 GB free" text in the status bar.
- It is for one drive at a time, or a folder on it. The address bar shows "Storage > Local Disk (C:) > Users", and Back, Forward and Up work.
- **First visit:** the scan starts at once. The headline is "Scanning Local Disk (C:)…", with "412,000 files, 168 GB so far" and a waiting bar. The map fills in and redraws at most twice a second. "Stop" keeps what was found: "Stopped after 412,000 files."
- **Later visits:** the last map shows immediately: "Scanned yesterday at 4:12 PM. Updating…". It then follows changes on disk while it is open.
- If Bex may not read the drive's file table, it walks the folders instead and says so once: "Scanning is about ten times faster as administrator." with "Restart as administrator". The factor must be measured before this text ships.

| Input | Does |
| --- | --- |
| Hover a tile | Details beside the pointer after 100 ms, and the row in the list highlights. Moving to another tile updates at once |
| Click a tile | Selects it. The command bar then acts on it |
| Double-click a folder, its label, or Enter | Goes inside. By mouse, the rectangle grows |
| Double-click a file | Opens its folder with the file selected, in a new tab. It doesn't run it |
| Backspace, Alt+Up, or a breadcrumb | Back out |
| Arrows | To the nearest tile in that direction |
| Space | Quick Look |
| Delete, Shift+Delete | As in a list. The tile goes away, its space becomes free, and the totals change at once. Undo brings it back |
| Click a category in the legend | Shows only that category, the rest fades to 25%. Click again for all |
| "All files" | Filter by size (over 100 MB, over 1 GB) and by age (not changed for 1 year, for 3 years) |
| Rescan, F5 | Reads the drive again |

- "Largest items" lists files and whole folders that matter by themselves, such as a repository or a recordings folder, and never both a folder and most of what it contains. It is the same selection as the map, and it is how the map works for keyboard and screen reader users.
- Deleting a system file such as `pagefile.sys` is disabled: "Windows uses this file. Change its size in Windows Settings."
- Only what is on the screen can be selected. An item that a filter hides, or that leaves the list without having a tile, isn't selected any more, and it isn't again when the filter goes.
- Deleting a folder of which the filter hides a part asks first, for the Recycle Bin too: "Delete all of “Projects”?", "The filter hides 1,204 of the 1,206 files in this folder, 3.00 GB. All 1,206 will be deleted." with "Delete" and "Cancel", starting on Cancel. Where there is a question anyway, there is only that one, and it says this first: for Shift+Delete, in S3, and when the settings ask before the Recycle Bin: "Delete “Projects” permanently?", "The filter hides 1,204 of the 1,206 files in this folder, 3.00 GB. All 1,206 will be deleted. You can't undo this." The same when there is no room for the list and the selected item has no tile: "Delete “notes.txt”?", "It has no tile of its own on the map. It's in C:\Work."
- Folders it couldn't read are named: "2.2 GB in 3 folders couldn't be read." opens the list, with "Scan as administrator".
- When the place isn't there any more, a rescan takes the map away and says so, with "Try again" (section 20). When it can't be read for another reason, the map stays, and the reason stands beside the headline: "Can't reach projects. Check the network or VPN."
- Hard links count once. Online-only files count for what they take on this drive.

## 18. Settings

A tab, opened with "Settings" in See more or the palette. Every change applies at once. There is no Save button.

**Each section is a page of its own.** The list on the left names them, and a click there, or Up and Down in it, shows the rows of that section and no others. Scrolling stays within them. The tab starts with Appearance, and comes back to the page it was on. Where the window is too narrow for a navigation pane, the list shows icons only, with the names as tooltips.

**"Find a setting"** looks in all pages. What it finds is shown together, each setting below the name of its section, and no section is marked on the left. Choosing one there ends the search and shows its page. Clearing the box shows the page from before.

| Section | Setting | Choices, default first | Explanation shown |
| --- | --- | --- | --- |
| Appearance | Theme | Use system setting · Light · Dark | |
| | Window background | Automatic · Solid | "Automatic tints it with your wallpaper where Windows can. Choose Solid if you can see through it." |
| | Row height | Default · Compact · Comfortable | "28 pixels. Compact is 24, comfortable is 32." |
| | Animation | Use system setting · Off | "Follows Accessibility, Visual effects in Windows Settings." |
| Tabs | Tab position | Along the top · Down the side | "You can also switch with Ctrl+Shift+Comma." |
| | Show tab names when tabs are down the side | On | "Off shows icons only." |
| Files and folders | File name extensions | On | |
| | Hidden items | Off | |
| | Protected system files | Off | "Windows needs these. Turn this on only if you know why." |
| | Folder sizes | On | "Bex counts folders in view when the disk is idle." |
| | Ask before moving items to the Recycle Bin | Off | "Deleting permanently always asks." |
| | Show folders pinned in File Explorer | On | "With the files and folders used there last. Bex only reads them. Unpinning one in Bex leaves it in File Explorer." |
| | Show Clover bookmarks, only where Clover's data is found | On | "The bookmarks that are folders. Bex never changes them." |
| | Order of pinned folders, only while it is not the one of File Explorer, with "Use File Explorer's order" | | "You changed the order in Bex. File Explorer keeps its own." |
| | Hidden pinned folders, only while there are some, with "Show again" | | "2 folders that you unpinned in Bex are still kept by File Explorer or Clover." |
| Startup | Open new tabs to | Home · This PC · A folder… · Same as current tab | |
| | Reopen tabs from last time | On | |
| | Open folders from other apps in Bex | Off | Off: "Also “Show in folder” in a browser. On a company PC, ask IT first: security software may report it." On: "File Explorer still opens folders on the desktop and its own. Turn this off before you delete bex.exe, or other apps can't open folders." |
| | Open Bex with Win+E | Off | Off: "Also the File Explorer button on the taskbar. On a company PC, ask IT first: security software may report it." On: "Also the File Explorer button on the taskbar, not the one in Start. Turn this off before you delete bex.exe, or Win+E stops working." Offered once by [the card at the first start](#the-card-at-the-first-start) |
| Preview | Preview pane | On | |
| | Largest file to preview | 128 MB · 20 MB · 1 GB · No limit | |
| S3 locations | Show S3 in the navigation pane | On | On: "Off also takes it out of the menu for new tabs and the command palette. Saved locations and open tabs stay." Off: "This switch is the only way to bring S3 back. Saved locations and open tabs stay." See [Hiding S3](#hiding-s3) |
| | A certificate Windows doesn't know | Remember it the first time, and stop if it changes · Ask me first · Refuse | For the one that is chosen: "Bex connects and tells you once. Nobody has checked that certificate, but a different one later is refused, unless the same authority renewed it." · "Bex connects to a new server after you have looked at its certificate and trusted it. What it remembered before still counts." · "Bex connects only if Windows accepts the certificate, or a file you chose for the location does. What was trusted before doesn't count." |
| | Fetch a missing issuer certificate | On | On: "If a server leaves it out, Bex asks for it over http at the address in the server's own certificate, once for each certificate." Off: "Nothing is fetched until you press the button for it." |
| | The list, each with Edit… and Remove…, then Add S3 location… | | |
| Terminal | Default shell | PowerShell, then the others found, such as Command Prompt and Git Bash | |
| | Text size | 13 | |
| | Warn before pasting several lines | On | |
| About | Version, "Copy diagnostic info", which says "Diagnostic info copied" until the page is left | | |
| | Update Bex by itself, only in a build with an update address ([Updates](#updates)) | On | On: "Once a day Bex asks github.com for a newer version." Off: "Bex asks github.com only when you press the button." The name is that of its own server |
| | The state in words, with "Check for updates", or "Restart" once a version is ready. Only in such a build | | Below, under Updates |
| | Open-source software in Bex | "Open-source licences" opens the text in the program for text files | |

A box with choices is as wide as its longest one, and at least 176. If that leaves less than 320 for the name and the sentence, the box goes below them. So no choice is ever cut off while there is room.

"Copy diagnostic info" names the version of Bex and of Windows, the size of the window, the background, the graphics card, and what the pins and bookmarks need. It names no person, folder or file. One line says whether a screen reader or any other program has asked an open window of Bex for its elements, because drawing costs clearly more from then on: "Accessibility asked for by another program", "Accessibility not asked for", or "Accessibility off for this run" where a test switched it off.

"File name extensions" is on, unlike in Windows, because hiding them helps malware look like documents.

"Window background" is about the strip with the tabs. "Automatic" is Mica where Windows is known to draw it, and a plain colour everywhere else: before Windows 11 22H2, on Windows Server, in a Remote Desktop session, with a contrast theme, without transparency effects and with battery saver (a PC that is plugged in may not tell Bex about energy saver; Windows then draws a plain colour of its own). Bex follows a change of any of these while it runs. "Solid" is the plain colour everywhere, for a PC that says it draws Mica and doesn't. The window is never see-through.

**Open Bex with Win+E.** Windows keeps this setting, for this person only; Bex reads it each time the page comes to the front, so the switch always shows whether Win+E opens this `bex.exe`. It applies at once, in both directions. New people hear of it from [the card at the first start](#the-card-at-the-first-start).

- Each press opens a new window with one tab at "Open new tabs to", in front and with the keyboard, on the desktop the person looks at. Windows that are open or minimized stay as they are. Presses that come before the window of the last press can be seen open no further ones. When Bex isn't running, a press starts it as usual, with the tabs from last time.
- The key also decides what the File Explorer button on the taskbar and `explorer` in the Run box open. The button does so only while no File Explorer window is open: with one it brings that window forward, as always. Each press then opens one more window of Bex, and Bex has its own icon on the taskbar, also when that button started it. File Explorer stays in Start, under Win+X, and in Bex as "Open in File Explorer" (See more and the palette): the folder of the tab, or This PC where there is no folder. Folders that other apps open have a switch of their own, below.
- When something else has the key, the explanation says so before anything is changed: "Win+E opens Files.App.Launcher.exe now. Turning this on replaces that, and turning it off puts it back." or "Win+E opens another copy of Bex now: D:\Tools\bex.exe. Turn this on to open this one instead."
- When that copy can't be started, it says so instead: "Win+E doesn't work now: the copy of Bex that it opens is gone, D:\Tools\bex.exe. Turn this on to open this one instead." or "Win+E doesn't work now: it opens a copy of Bex that can't be reached, T:\bex.exe. Turn this on to open this one instead." Bex looks for the file on a thread of its own, and a server that is off takes about 20 seconds to say nothing. Until then the sentence is the one above.
- When `bex.exe` was moved or renamed, the next start puts the new path in. While the old file still exists it is another copy, and keeps the key. A `bex.exe` in a temporary folder, on a share or on a removable drive doesn't take the key by itself: it would soon be dead again. There [the card](#the-card-at-the-first-start) says that Win+E is dead. The switch works there, for whoever wants that.
- "Off" is File Explorer, or the other program that had the key before. It is never another copy of Bex, because nobody remembers after weeks which one that was. Only "Undo" on the card gives the key back to a copy.
- When the key names a `bex.exe` on a drive or server that doesn't answer, that one keeps it, for it may come back. Win+E is dead until then, so [the card](#the-card-at-the-first-start) says so, also to somebody who has answered it before.
- When Windows refuses, the switch stays off and the explanation says why: "Windows doesn't let Bex change this. It may be locked by your company." or "Windows can't open bex.exe with Win+E from a path this long. Move it to a folder with a shorter one."

**Open folders from other apps in Bex.** Windows keeps this one too, for this person only, and everything said above about the key holds for it: it applies at once, "off" puts back what was there, a `bex.exe` that moved puts its new path in at the next start, and a copy that still exists keeps it. No card offers it.

- A folder or drive that another program opens comes in a new tab of the window that was used last on the desktop the person looks at, beside the current tab, and that window comes to the front. If Bex has no window on that desktop, it opens one there. When Bex isn't running it starts, with the folder in front of the tabs from last time. The same goes for `bex.exe` started with a path.
- "Show in folder" and "Open file location" of other programs open the folder first and select the file a moment later, in view. When the program names several files, the first is selected. It is the tab of that folder that is nearest to the one in front, so two programs that ask at once get one tab each. If no tab of that window shows the folder any more, the file gets a new one.
- These still open File Explorer: a double-click on the desktop or inside a File Explorer window, the Run box, shortcuts to folders, `explorer.exe` with a folder or with `/select`, and everything without a path on a disk or a share: Control Panel, the Recycle Bin, This PC, libraries, a zip. So does "Open" in File Explorer's own menu, and with it a program that asks Windows for the verb "open" by its name, which Windows can't tell apart. When a File Explorer window already shows the folder, "Show in folder" selects the file there.
- File Explorer itself opens folders and drives exactly as with the switch off, whatever other programs have added to its menu. Up to 0.1.10 a double-click could run such an entry instead ("Add to VLC media player's Playlist"). The first start of a newer Bex repairs that by itself. Only somebody who has changed Windows' default for folders by hand since then keeps that, and finds the switch off.
- When something else has it, the explanation says so: "Other apps open folders in Files.App.Launcher.exe now. Turning this on replaces that, and turning it off puts it back." or "Other apps open folders in another copy of Bex now: D:\Tools\bex.exe. Turn this on to open this one instead."
- When that copy can't be started: "Other apps can't open folders now: the copy of Bex that they open is gone, D:\Tools\bex.exe. Turn this on to open this one instead." or "Other apps can't open folders now: they open a copy of Bex that can't be reached, T:\bex.exe. Turn this on to open this one instead."
- Unlike the key, it can't be turned on for a `bex.exe` in a temporary folder, on a share or on a removable drive, because without it no other program can open a folder: "bex.exe runs from a temporary folder, and without it other apps can't open folders. Copy it to a folder on this PC and start it there." Instead of "a temporary folder" it names the share or the drive. And from 260 characters on: "Windows can't start bex.exe from a path this long. Move it to a folder with a shorter one."

### The card at the first start

Nobody looks for a switch they have never heard of. So Bex offers "Open Bex with Win+E" once, on a card at the lower edge of the window. It is no dialog, no wizard and no tour: the list works from the first frame on, and whoever ignores the card loses nothing. Picture: [`first-start`](mockups/first-start.light.png).

**Where.** Along the bottom of the content, across list and preview pane, above the status bar, in every tab that has a place for the preview pane (Home, This PC, folders, archives, S3). Terminal, Storage and Settings tabs don't have it, and it is there again when the person comes back from one. It belongs to the window and not to Home, because many people start with the tabs from last time and never see Home. It is at the bottom because then no row moves, neither when the card comes nor when it goes: the list only gets shorter or longer at its end.

**When.** Decided once each time Bex itself starts, before its first window. The card shows when all of this is true:

| | |
| --- | --- |
| It was not answered yet, or Win+E is dead because its `bex.exe` is gone or can't be reached | A dead key counts before the answer, and before the place of this `bex.exe`: nothing else says why Win+E does nothing. The mark below. It is missing on an empty data folder, and in the settings of every Bex before the card, so both kinds of people see it |
| Win+E doesn't open this `bex.exe` | If it does, the mark becomes `answered` without a card. That is also so when somebody else wrote the command, a script of the company for one |
| Bex was started without a folder or file | With one, somebody or some program wanted that place. The card waits for the next start without one. A start by Win+E never has the card, because Win+E then opens this `bex.exe` |
| Bex didn't crash last time | The line "Bex closed unexpectedly." comes first, and the card waits for the next start. **Not in this version:** nothing records a crash yet, so this is always true |
| Windows' policy "Turn off Windows Key hotkeys" is off | `NoWinKeys` = 1 under `Software\Microsoft\Windows\CurrentVersion\Policies\Explorer`, for the person or the PC. Win+E does nothing there |
| Windows answered who has the key | If the registry can't be read there is no card, and the next start asks again |

- Only one window has it: the one that is in front at that start. Windows opened later, by Ctrl+N or by starting `bex.exe` again, don't.
- All of it is read on the thread that reads the settings: the registry, the path of `bex.exe`, and `GetDriveTypeW` for its drive. No file is touched and no server is asked. The first frame doesn't wait for it: what isn't known by then comes as a late card.
- One case is always late. When another copy of Bex has the key, that copy may be gone, and the start is about to put this one in its place (see above). So Bex looks again after that, and shows the card only if another copy still has the key. It finds out at the same time whether that copy can be started.
- What it says is asked again when its window comes back from behind another one, as in Settings: another copy of Bex may have taken the key or given it back. The text then changes in place. If Win+E opens this `bex.exe` by then, the card goes, and the mark is `answered`. Whether the other copy can be started is asked again too, on a thread of its own. When it can again, because its drive is back, the card goes if there was an answer before, and otherwise asks as if nothing had happened. When it can't any more, the card says so.
- A late card waits while a mouse button is down, or a menu, a dialog, Quick Look or a text field has the keyboard. The focused item, if it was in view, stays in view.
- The card is not drawn while it would leave less than 200 px for the list with its header. In the smallest window, 640 x 400, there is no card. It comes when the window has grown, and that is no answer.

**How it is remembered.** One value in `settings.json`, `win_e_offer`. Missing means `not-yet`.

| Value | Written when | Then |
| --- | --- | --- |
| `not-yet` | | The card shows at each start until there is an answer. Closing the window is no answer |
| `bad-place` | "Not now" on a card that says that `bex.exe` is in the wrong place | No card while `bex.exe` runs from such a place. One as soon as it runs from a good one, since that is what the card asked for |
| `answered` | "Open Bex with Win+E" was pressed and worked; "Not now" or "Close" on any other card; the switch in Settings was used, either way; the installer asked, whatever was chosen there ([section 22](#22-the-installer)); Win+E opens this `bex.exe` at a start | Never again, in no version. "Undo" doesn't change it |

It is written when it happens, not when Bex closes. An older Bex that writes `settings.json` again leaves out what it doesn't know, so `answered` is also in `state.json`, as `offer.wine` in the list `closed_sections`, which every version keeps. Either one counts. "Not now" on the card about a dead key is remembered beside it with the path of the copy that it was about, as `offer.wine.dead=T:\bex.exe`: so that card comes once for each such copy, also after an answer, and not at every start. Only the last path is kept. From a bad place it is `offer.wine.dead-here=`, which counts only in bad places: started from a good one, Bex can help and says so. It writes `bad-place` then, unless there is an answer already. A change of the switch in Settings takes the card away at once.

**What it says.** A first line, a second text, and one or two buttons. The first case that applies counts.

| Case | First line | Second text | Buttons |
| --- | --- | --- | --- |
| Another copy of Bex has the key and is gone. This one is in a good place: only while the card is there, since a start takes the key by itself | "Win+E doesn't work now: the copy of Bex that it opens is gone." | "That copy was D:\Tools\bex.exe. Win+E can open this one instead. This changes Windows for you only." | "Open Bex with Win+E" · "Not now" |
| The same, and this one is in a bad place | As above | "That copy was D:\Tools\bex.exe. This one runs from a temporary folder. Copy bex.exe to a folder on this PC and start it there: Win+E then opens that one." Or "from the network", "from a removable drive", and "This one has a path that is too long for Win+E." | "Show bex.exe" · "Not now" |
| Another copy of Bex has it, on a drive or server that doesn't answer | "Win+E doesn't work now: it opens a copy of Bex that can't be reached." | "That copy is T:\bex.exe. Win+E can open this one instead. This changes Windows for you only." | "Open Bex with Win+E" · "Not now" |
| The same, and this one is in a bad place | As above | "That copy is T:\bex.exe. This one runs from the network. Copy bex.exe to a folder on this PC and start it there: Bex then asks again." | "Show bex.exe" · "Not now" |
| `bex.exe` is in a temporary folder: under `%TEMP%` or `Temp` of Windows. A zip opened in File Explorer or 7-Zip starts it from there | "Win+E can open Bex once bex.exe has a place to stay." | "It runs from a temporary folder now, as it does when it is started inside a zip, and Windows may empty that. Copy bex.exe to a folder on this PC and start it there: Bex then asks again." | "Show bex.exe" · "Not now" |
| It is on a network share, by `\\server` or by a drive letter | "Win+E can open Bex once bex.exe is on this PC." | "It runs from \\files01\tools now. From there Win+E would be slow, and do nothing while the network is away. Copy bex.exe to a folder on this PC and start it there: Bex then asks again." | "Show bex.exe" · "Not now" |
| It is on a removable drive or a disc | "Win+E can open Bex once bex.exe is on this PC." | "It runs from USB Drive (E:) now. Win+E would do nothing while that drive is away. Copy bex.exe to a folder on this PC and start it there: Bex then asks again." | "Show bex.exe" · "Not now" |
| Its path has 260 characters or more | "Win+E can open Bex once bex.exe has a shorter path." | "Windows can't start it with Win+E from a path this long. Move bex.exe to a folder with a shorter one and start it there: Bex then asks again." This card can't appear yet: from such a path no window opens, and Bex says that in [a message box](#when-no-window-can-be-opened) instead. Seen on Windows 11 with 262 characters, while 250 work | "Show bex.exe" · "Not now" |
| Another program has the key | "Win+E opens Files.App.Launcher.exe now. It can open Bex instead." Without a name: "Win+E opens another program now. It can open Bex instead." | As when File Explorer has it | "Open Bex with Win+E" · "Not now" |
| Another copy of Bex has it | "Win+E opens another copy of Bex now. It can open this one instead." | "The other one is D:\Tools\bex.exe. This changes Windows for you only." | "Open Bex with Win+E" · "Not now" |
| File Explorer has it | "Win+E can open Bex instead of File Explorer." | "It changes Windows for you only. The taskbar's File Explorer button opens Bex too, the one in Start doesn't. On a company PC, ask IT first: security software may report it." | "Open Bex with Win+E" · "Not now" |
| **After the yes** | "Win+E opens Bex now." | "So does the File Explorer button on the taskbar. Undo this here, or later in Settings, Startup. Turn it off there before you delete bex.exe, or Win+E stops working." | "Undo" · "Close" |
| The same, and another program had the key | "Win+E opens Bex now." | "So does the File Explorer button on the taskbar. Undo puts Files.App.Launcher.exe back, here or later in Settings, Startup. Turn it off there before you delete bex.exe, or Win+E stops working." | "Undo" · "Close" |
| The same, and another copy of Bex had it | "Win+E opens Bex now." | "So does the File Explorer button on the taskbar. Undo gives Win+E back to the other copy of Bex. Settings, Startup, can give it back to File Explorer. Turn it off there before you delete bex.exe, or Win+E stops working." | "Undo" · "Close" |
| The same, and `bex.exe` is in Downloads | "Win+E opens Bex now." | The last sentence is: "Turn it off there before you delete bex.exe, which is in Downloads now, or Win+E stops working." | "Undo" · "Close" |
| Windows refuses the yes | "Win+E still opens File Explorer." or the name of the program that has it, or "another copy of Bex" | "Windows doesn't let Bex change this. It may be locked by your company." | "Close" |
| Anything else goes wrong with the yes | As above | "Windows couldn't change this." then the system's text | "Try again" · "Close" |
| "Undo" goes wrong | "Win+E still opens Bex." | One of the two texts above | "Try again" · "Close" |

- Downloads works, and `bex.exe` finds its key again after a move. So nobody is held up there: the half sentence after the yes is enough.
- A hard disk on a USB cable calls itself a fixed drive, and Bex believes it.
- A place is shown as the address bar would show it: a share by its path, a drive by its name in the navigation pane. Its middle is shortened when the text would need more than three lines. The tooltip has all of it.
- The card names the place and doesn't offer the switch there. The switch in Settings stays as it is: who looks for it knows what they do.

**What the buttons do**

- **Open Bex with Win+E** is the switch in Settings, and does the same. It works on a thread of its own. Until it is done, a frame or two later, presses do nothing. The buttons look as if they were off only when it takes longer than 100 ms, since grey for a frame is a flicker. Then the text and the buttons change in place, and the card keeps its height where the text has as many lines.
- **Undo** turns it off again, puts back what was there, and the card asks as before. Another copy of Bex gets the key back too, unless it is gone or can't be reached: then File Explorer gets it, or the other program that had it. That is where Win+E goes first in any case, so the Undo also holds when Bex is closed at once. When the other copy takes longer than 100 ms to answer, the card doesn't wait: it asks as it does when File Explorer has the key, and changes to "Win+E opens another copy of Bex now." once that copy has it back. Closed before that, Bex leaves the key where it is.
- **Not now** takes the card away. The status bar then says, on the left for 8 seconds: "You can open Bex with Win+E later: Settings, Startup." After a card about a wrong place it says "Bex asks again when bex.exe is in a better place.", and when the copy with the key is gone "Win+E works again when bex.exe is in a better place."
- **Show bex.exe** opens the folder of `bex.exe` in a new tab in front, with the file selected, ready for Ctrl+C. The card stays.
- **Close** takes the card away. After a yes the card also goes by itself when the person opens another place or another tab in that window: the list changes then anyway. There is no timer.
- A second press within the double-click time does nothing, so that a double-click on "Open Bex with Win+E" doesn't undo it. With the keyboard, neither button of the card listens for that long after its words have changed: nobody has read them yet.

**Keyboard**

- The card never takes the focus by itself. At the start the list has it, as always, and Enter opens the selected item.
- **Alt+E** is the yes from anywhere in the window, while the card shows "Open Bex with Win+E" and no dialog, menu or text field has the keyboard. It does nothing at any other time. It is in the tooltip of the button and in what a screen reader says about it. It is the yes and not only the way to the button, so that the key does what the button says. Whoever meant Win+E and hit Alt+E sees at once what happened, with "Undo" beside it.
- F6 comes to the card after the preview pane and before the tabs. Tab and Shift+Tab come to it between the preview pane and the status bar; each of its buttons is a stop. The first button gets the focus.
- Enter and Space press the button. Esc goes back to the list and answers nothing. Esc elsewhere doesn't touch the card.
- After a yes from the card with the keyboard, the focus is on "Close" and not on "Undo": a second Enter then does no harm. After "Undo" it is on "Not now". When the card goes, the focus goes to the list. After Alt+E from outside the card, and after any click, the focus stays where it was. Alt+E in the card counts as a yes with the keyboard.

**Screen reader.** Bex can't announce what appears by itself ([section 21](#21-accessibility-and-automation-names)), so nothing is said at the start. With F6 Narrator reads the group by its first line, then the button, then its description: the second text and "Alt+E". After a yes the focus is on "Close", whose description is the first line and the second text, so that the result is heard. After Alt+E nothing is said.

**Motion.** In the usual case the card is part of the first frame and nothing moves. Only a late card fades in, see the [design language](design-language.md#10-motion). Everything else happens on the next frame, with the mouse too.

**Size.** In [design-language.md](design-language.md#card-at-the-first-start). With one row it takes the place of about three rows of the list in a window of 1180 x 760.

**A second row** has a place, for a setting that needs a yes in the same way. Each row has its own picture, first line, second text and button, and is answered by itself; a row that was answered with yes shows its result while the other still asks. "Not now" is there once and answers every row that is still open; it is called "Close" when none is. Only the first open row has the accent button. Each row has a mark of its own. **Not in this version:** the mockup shows the space, not the words.

**Windows 10.** Nothing here needs Windows 11: the card is opaque, the keys on it are drawn with text and borders, and it has no icon. Not seen on Windows 10.

**Tests.** `run.ps1` and `measure.ps1` start with an empty data folder, so every start there would have the card. `BEX_LAYOUT` gets the word `no-offer` for those that don't test it, and both scripts pass it unless they are told not to. With it Bex neither shows the card nor writes the mark.

### Updates

Only a Bex that was built with an update address updates itself ([updates.md](../updates.md)). In every other one there is no card, no line in Settings and no connection.

**The card.** Once the new version is in place, the card along the bottom says so in one line: "Bex 0.1.8 is ready. Restart to update." · "Restart" · "Not now". It is the card of the first start with the same place and manners, but without keys and without a second text. It comes in the window that was used last. While the card about Win+E is there, it waits until that one is answered. It never takes the keyboard.

- "Not now", Close or ignoring it: the next start of Bex is the new version anyway. The card doesn't come again for the same version.
- "Restart" asks first whatever closing the windows would ask, in every window: "Restart Bex?", with what the busy tabs do, "Restart" · "Cancel"; and "2 operations are still running.", "Cancel them and restart" · "Cancel". One "Cancel" and nothing has happened. Then all windows close and come back with the same tabs, also when "Reopen tabs from last time" is off.
- If Windows doesn't start the new one, the windows stay, and the status bar says for 8 seconds: "Bex couldn't start again. Close it and open it yourself."
- Nothing else is ever said by itself: no box, no line in the status bar, nothing when it fails.

**In Settings, About.** The line changes by itself while the page is open:

| State | Line, and below it |
| --- | --- |
| Nobody has asked yet | "Not checked for updates yet" |
| Under way | "Looking for a newer version…", then "Getting Bex 0.1.8…" |
| Nothing newer | "This is the newest version" |
| In place | "Bex 0.1.8 is ready. Restart to update.", with "Restart" instead of "Check for updates" |
| In a temporary folder | "Bex can't update itself here", "It runs from a temporary folder. Copy bex.exe to a folder on this PC and start it there." |
| No right to change it | "Bex can't update itself here", "You may not change the folder that bex.exe is in." |
| No answer, or no such file | "github.com can't be reached, or has no update", "Nothing was changed." |
| Signature wrong | "What github.com offers isn't signed for this Bex", "Nothing was changed." |
| Size or hash wrong | "Bex 0.1.8 didn't arrive as it was signed", "Nothing was changed." |
| It didn't say its version | "Bex 0.1.8 doesn't start on this PC", "Nothing was changed." It is tried again only by the button, or when there is another one |
| No exe for this processor | "Bex 0.1.8 isn't there for this kind of processor", "Nothing was changed." |
| Something else | "The update didn't work", "Nothing was changed. Bex's log says why." |

Turning the switch on asks at once.

## 19. Status bar

Left: counts. Right: operations, place, view buttons.

| Situation | Left |
| --- | --- |
| Nothing selected | "26 items" |
| Files selected | "26 items" and "3 items selected, 1.86 GB" |
| Selection includes a folder still being counted | "3 items selected, 1.86 GB+" |
| Hidden items exist and are off | "26 items, 2 hidden" |
| Loading | "4,000 items, loading…" |
| Search | "214 results" |
| S3 | "1,000 objects, loading more…" |
| Terminal | "Windows PowerShell" and "128 × 41" |
| Storage | "403 GB in 1,284,906 files" |
| Files are dragged out of an archive and not ready after 300 ms | "Getting “report.pdf” ready to drag…" |
| Just finished | "Moved 12 items" and "Undo" for 8 seconds |
| The network path can't be copied | "Nothing was copied: Windows doesn't say which network folder S: stands for." for 8 seconds |
| "Not now" on the card of the first start | "You can open Bex with Win+E later: Settings, Startup." for 8 seconds |

Right: "2 operations" with a meter, or "1 operation needs an answer" (opens the flyout), then "71.4 GB free of 476 GB" (opens Storage), or the endpoint for S3, then buttons for Details and Large icons. "1 item" is singular.

## 20. Loading, empty and error states

Messages sit in the middle of the list, 14 / 20: one sentence in primary text, a second in secondary text if it helps, then at most two buttons. No pictures. The command bar and address bar keep working, so there is always a way out.

| Case | Text | Buttons |
| --- | --- | --- |
| Loading over 300 ms | The waiting bar under the header. No text and no placeholder rows. A list from before stays below it (section 5) | |
| Loading over 5 seconds | "Still waiting for \\files01…" | Stop |
| Empty folder | "This folder is empty." | |
| Only hidden items | "This folder has 3 hidden items." | Show hidden items |
| Searching, and nothing found so far | "Searching “names”…", from the moment the earlier rows have gone. After 5 seconds "Still searching “names”…" | Stop, after 5 seconds |
| No search results | "No items match “rackk”." | Search this PC |
| Filter hides everything | "No files over 1 GB." | Show all files |
| Folder is gone | "“invoices-2026” isn't here any more. It may have been moved, renamed or deleted." | Go to Downloads, Try again |
| No permission | "You don't have permission to open this folder." | Continue as administrator |
| Drive not ready | "There's no disk in DVD drive (E:)." | Try again |
| Drive removed | "USB (E:) was removed." | Go home |
| BitLocker | "Data (D:) is locked." | Unlock |
| Network | "Can't reach \\files01. Check the network or VPN." | Try again |
| Network drive, or its share is gone | "Can't reach projects (\\files01) (S:). Check the network or VPN." | Try again, Go home |
| Share needs a sign-in | "\\files01 needs a user name and password." | Sign in |
| Damaged | "Windows can't read this folder. The drive may be damaged." | Try again |
| Unexpected | "Something went wrong opening this folder." then the system's text and code | Try again, Copy details |
| Home, no recent files | "Files you open will show up here." | |
| No S3 locations yet | Only the "Add S3 location…" row | |
| Empty bucket or prefix | "Nothing in nightly/ yet. Drop files here to upload them." | Upload files |
| Terminal find, none | "No matches" inside the search box. Otherwise "12 matches", and "3 of 12" at one of them | |

If a folder disappears while it is open, the tab stays and shows the message: it doesn't jump to the parent. Its rows are gone for the mouse, the keys, the commands and the preview too. When it comes back, for example a USB stick, the list returns by itself.

A tab inside an archive looks at the archive's file again when the tab or the window comes to the front, and shows the new list if the file is another one.

After a crash, the next start restores the tabs and shows a line under the command bar: "Bex closed unexpectedly. Your tabs are back." with "Copy details" and a close button.

### When no window can be opened

Then Bex says so in a message box of Windows, titled "Bex", with one button, "OK". It needs nothing of Bex's own window. After "OK" Bex ends, with the exit code 1.

| Case | Text |
| --- | --- |
| No window came, and the path of `bex.exe` has 260 characters or more | "Bex can't open its window, because bex.exe is in a folder whose path is too long." and "Move bex.exe to a folder with a shorter path, for example C:\Tools, and start it there." It says the name that the file has |
| Any other reason: Windows refuses something that the window needs, the graphics driver is missing something or crashes, or Bex has a fault before there is a window | "Bex couldn't open its window. The reason: A dynamic link library (DLL) initialization routine failed. (0x8007045A)" The reason is Windows' own text in one line, or "it crashed in igd10iumd64.dll (0xC0000005)". Then "Start Bex again. If this comes back, restart the PC. If that doesn't help, press Ctrl+C here to copy this message, and send it to whoever looks after your PC." and, if there is a log, "The log is in C:\Users\sam\AppData\Local\Bex\logs\bex.log" |

- It comes only while no window of this start has been seen, never beside one. A start that hands its folder to the Bex that runs already is no failure.
- It doesn't come where nobody could press "OK": in a service, a task that runs while nobody is signed in, or over SSH. `BEX_NO_BOX=1` turns it off for scripts and tests. The exit code and the log are the same.
- A data folder that can't be made or read is no reason: Bex opens its window with the defaults.
- A drive that keeps short names, as C: does, hides the long path: File Explorer then starts `C:\Users\sam\LONGNA~1\bex.exe`, and the window opens as always. Many servers keep none, and there the box comes.

Writing rules: say what happened and what to do. No "please", no "sorry", no "oops", no exclamation marks. Name the file, drive or server. Error codes come last. A button says what it does, and the result uses the same verb.

## 21. Accessibility and automation names

UI tests drive Bex through Windows UI Automation, so names and ids here are a contract. **Changing an id breaks tests.** Names are English text that may be translated later: tests should prefer ids.

- Every interactive element has `.id(..)`, `.role(..)`, `.aria_label(..)` and `.accessibility_id(..)`. The last one becomes the AutomationId. Without both an id and a role, GPUI leaves an element out of the tree.
- The Control type column was read from `accesskit_windows` 0.35.3, which GPUI uses. Note two surprises: a column header is a DataItem and a toggle is a Button.
- In a list of ids, a leading dot repeats the part before it: `commands.new`, `.sort` means `commands.new` and `commands.sort`.
- Shortcuts go in `.aria_keyshortcuts(..)`, extra facts in `.aria_description(..)`.
- Dynamic ids use a stable key after a colon: a number for position, or the item's name. Names keep their case.

| AutomationId | Name | Role in GPUI | Control type |
| --- | --- | --- | --- |
| **Window** | | | |
| none, see the notes | Tab title, then " - Bex" | `Window` | Window |
| `caption.minimize`, `caption.maximize`, `caption.close` | "Minimize", "Maximize" or "Restore", "Close" | `Button` | Button |
| **Tabs** | | | |
| `tabs` | "Tabs" | `TabList` | Tab |
| `tabs.tab:1` and on | Title. Description: kind and full path | `Tab`, selected | TabItem |
| `tabs.tab:1.close` | "Close Downloads" | `Button` | Button |
| `tabs.new` | "New tab" | `Button` | Button |
| `tabs.newmenu` | "New tab options" | `Button`, expanded | Button |
| `tabs.collapse` | "Collapse tabs" or "Expand tabs" | `Button` | Button |
| `tabs.scrollleft`, `tabs.scrollright` | "Scroll tabs left", "Scroll tabs right", only while the tabs do not fit | `Button` | Button |
| **Navigation row** | | | |
| `toolbar` | "Navigation" | `Toolbar` | ToolBar |
| `toolbar.back`, `toolbar.forward`, `toolbar.up`, `toolbar.refresh` | "Back", "Forward", "Up", "Refresh" | `Button` | Button |
| `toolbar.nav` | "Navigation pane", in a window too narrow for the pane | `Button`, expanded | Button |
| `address` | "Address bar" | `Group` | Group |
| `address.hidden` | "Hidden folders", while the address has no room for all of them | `Button`, expanded | Button |
| `address.crumb:0` and on | Folder name | `Button` | Button |
| `address.crumb:0.menu` | "Folders in Users" | `Button`, expanded | Button |
| `address.recent` | "Recent locations" | `Button`, expanded | Button |
| `address.edit` | "Address". Value: the text | `TextInput` | Edit |
| `address.suggestions`, `address.suggestion:0` and on | "Suggestions", the place's name. Description: the path | `ListBox`, `ListBoxOption` | List, ListItem |
| `address.note` | "No recent locations" | `Label` | Text |
| `address.error` | The message | `Alert` | Text |
| `address.waiting` | "Looking up the address", while that takes longer than 300 ms | `ProgressIndicator` | ProgressBar |
| `search` | "Search Downloads". Value: the text | `SearchInput` | Edit |
| `search.clear`, `search.scope` | "Clear search", "Search options" | `Button` | Button |
| **Command bar** | | | |
| `commands` | "Commands" | `Toolbar` | ToolBar |
| `commands.<name>.menu` | "New terminal options": the chevron of a button that has variants | `Button`, expanded | Button |
| `commands.new`, `.sort`, `.view`, `.extract`, `.more` | "New", "Sort", "View", "Extract", "See more" | `Button`, expanded | Button |
| `commands.cut`, `.copy`, `.paste`, `.rename`, `.share`, `.delete` | "Cut", "Copy", "Paste", "Rename", "Share", "Delete" | `Button` | Button |
| `commands.preview` | "Preview pane" | `Button`, toggled | Button |
| `commands.upload`, `.newfolder`, `.download`, `.copyuri` | "Upload", "New folder", "Download", "Copy S3 URI" | `Button` | Button |
| `commands.newterminal`, `.openfolder`, `.clear` | "New terminal", "Open folder", "Clear" | `Button` | Button |
| `commands.rescan`, `.stop`, `.openlocation`, `.filter` | "Rescan", "Stop", "Open file location", "Filter" | `Button` | Button |
| **Navigation pane** | | | |
| `nav` | "Navigation pane" | `Tree` | Tree |
| `nav.home` | "Home" | `TreeItem`, selected | TreeItem |
| `nav.recyclebin` | "Recycle Bin". Description: "Opens in File Explorer" | `TreeItem` | TreeItem |
| `nav.scrollbar` | "Vertical scroll bar", only while there is something to scroll | `ScrollBar` | ScrollBar |
| `nav.splitter`, `tabs.splitter`, `preview.splitter` | "Resize navigation pane", and so on. Value: the width | `Splitter` | Separator |
| `nav.pinned`, `nav.recent`, `nav.thispc`, `nav.s3`, `nav.network` | "Pinned", "Recent", "This PC", "S3", "Network" | `TreeItem`, expanded | TreeItem |
| `nav.pinned:Downloads` | "Downloads". One from outside: "Team, pinned in File Explorer" or "Team, bookmarked in Clover". Description: its path | `TreeItem`, selected | TreeItem |
| `nav.pinned:\\files02\team` | The second pin with a name that is there already has its path in the id | `TreeItem`, selected | TreeItem |
| `nav.recent:reports` | "reports". Description: its path. The second with the same name has its path in the id, as with pins | `TreeItem`, selected | TreeItem |
| `nav.pinned.group:Customers`, for a second one with that name `nav.pinned.group:Customers#7` (the seventh bookmark folder in the file) | "Customers, bookmark folder in Clover" | `TreeItem`, expanded | TreeItem |
| `nav.pinned.group:Clover bookmarks` | "Clover bookmarks": those in no bookmark folder, if there are more than 10 | `TreeItem`, expanded | TreeItem |
| `nav.drive:C` | "Local Disk (C:)". Description: "71 GB free of 476 GB, 85% used" | `TreeItem`, selected, expanded | TreeItem |
| `nav.s3:backups-prod` | "backups-prod" | `TreeItem` | TreeItem |
| `nav.s3.add` | "Add S3 location" | `TreeItem` | TreeItem |
| `nav.s3.unread` | "Locations couldn't be read" | `TreeItem` | TreeItem |
| **List** | | | |
| `files` | "Files". Description: the folder's path | `List` | List |
| `files.row:0` and on, a row or a cell of an icon view | File name. Description: "PDF Document, 3.61 MB, modified 12/23/2026 8:55 AM" and "cut" when it is | `ListItem`, selected, position and size of set | ListItem |
| `files.row:0.name`, `.modified`, `.type`, `.size`, in search results also `.folder` | The text in that column. The icon views have only `.name` | `Label` | Text |
| `files.group:Today` and so on, by the name of the group | "Today, 4 items" | `Button`, expanded | Button |
| `files.header.name`, `.modified`, `.type`, `.size`, in search results also `.folder` | "Name", and so on. Description: "Sorted, ascending" | `ColumnHeader` | DataItem |
| `files.rename` | "Rename". Value: the text | `TextInput` | Edit |
| `files.message` | The empty or error text | `Label` | Text |
| `files.message.action:0` | The button's text. Tab reaches the buttons, Enter and Space press them | `Button` | Button |
| `files.scroll` | "Vertical scroll bar" | `ScrollBar` | ScrollBar |
| `files.scroll.across` | "Horizontal scroll bar", when the columns need more room than there is | `ScrollBar` | ScrollBar |
| `files.loading` | "Loading" | `ProgressIndicator` | ProgressBar |
| **Preview and Quick Look** | | | |
| `preview`, `quicklook` | "Preview of report.pdf", "Quick Look, report.pdf" | `Region`, `Dialog` | Group, Window |
| `preview.content`, `quicklook.content` | The text where there is any, otherwise "Picture, 2560 by 1440". "Text" while it is edited | `Document` | Document |
| `preview.open`, `quicklook.open` | "Open", "Open with PowerPoint" | `Button` | Button |
| `quicklook.previous`, `.next`, `.fullscreen`, `.close` | "Previous item", "Next item", "Full screen", "Close" | `Button` | Button |
| `preview.page`, `quicklook.page` | "Page 3 of 12", "Slide 3 of 12" | `Label` | Text |
| `quicklook.position` | "Item 2 of 3" | `Label` | Text |
| `player.title`, `.artist`, `.album` | What it says there | `Label` | Text |
| `player.seek`, `player.volume` | "Position", "Volume". Value: "12 seconds of 1 minute 35 seconds", "25 percent" | `Slider` | Slider |
| `player.elapsed`, `player.remaining` | "12 seconds played", "1 minute 23 seconds left" | `Label` | Text |
| `player.previous`, `.play`, `.next` | "Previous track", "Play" or "Pause", "Next track" | `Button` | Button |
| `player.mute` | "Mute" or "Unmute" | `Button` | Button |
| `player.edit` | "Edit tags" | `Button` | Button |
| `player.problem` | Why it doesn't play | `Alert` | Text |
| `behind.player.play`, … | The player in the pane, while Quick Look shows the same one | | |
| `tags` | "Edit tags" | `Form` | Group |
| `tags.title`, `.artist`, `.album`, `.album_artist`, `.year`, `.genre`, `.composer`, `.comment` | "Title", "Artist", "Album", "Album artist", "Year", "Genre", "Composer", "Comment" | `TextInput` | Edit |
| `tags.track`, `.disc` | "Track", "Disc" | `TextInput` | Edit |
| `tags.artist:<n>`, `tags.album_artist:<n>`, from 1 for the second | "Artist 2", "Album artist 2" | `TextInput` | Edit |
| `tags.artist.add`, `tags.album_artist.add` | "Add artist", "Add album artist" | `Button` | Button |
| `tags.artist.remove:<n>`, `tags.album_artist.remove:<n>`, from 0 | "Remove artist", "Remove album artist" | `Button` | Button |
| `tags.artist_note` | The sentence about the slash | `Label` | Text |
| `tags.picture`, `tags.change_picture` | "Change picture…", the picture itself and the button | `Button` | Button |
| `tags.remove_picture`, `tags.picture_note` | "Remove picture", and what is said about a large one | `Button`, `Label` | Button, Text |
| `tags.genres`, `tags.genre:0` | "Usual genres", and each of them | `Button`, `MenuItem` | Button, MenuItem |
| `tags.save`, `tags.cancel` | "Save" ("Saving…" meanwhile), "Cancel" | `Button` | Button |
| `tags.problem`, `tags.close_program` | Why it wasn't saved, and "Close VLC" | `Alert`, `Button` | Text, Button |
| `tags.unsaved` | The question about changes | `AlertDialog` | Window |
| `preview.edit`, `quicklook.edit` | "Edit text". Description, when it is off: why | `Button` | Button |
| `textedit` | "Edit text" | `Form` | Group |
| `textedit.text` | "Text". Value: the text up to 16 KB, otherwise the lines that are shown | `MultilineTextInput` | Edit |
| `textedit.text.scroll`, `.scroll_across` | "Vertical scroll bar", "Horizontal scroll bar" | `ScrollBar` | ScrollBar |
| `textedit.opening` | "Opening the text" | `ProgressIndicator` | ProgressBar |
| `textedit.state` | "Not saved" | `Label` | Text |
| `textedit.save`, `textedit.cancel` | "Save" ("Saving…" meanwhile), "Cancel", or "Close" when it can't be edited | `Button` | Button |
| `textedit.problem`, `textedit.close_program` | Why it wasn't saved or opened, and "Close VLC" | `Alert`, `Button` | Text, Button |
| `text.unsaved`, `text.changed` | The questions about changes, and about another program's | `AlertDialog` | Window |
| `preview.details` | "Details" | `Button`, toggled | Button |
| `preview.total` | "12 files, 3 folders, 1.2 GB", above the list of a folder or an archive | `Label` | Text |
| `preview.entries`, `quicklook.entries` | "Contents", the list of a folder or an archive | `List` | List |
| `preview.entry:0`, `quicklook.entry:0` | The name of the item in that row, counted from the top. Says in the pane whether it is selected | `ListItem` | ListItem |
| `preview.fact:pages` | "Pages: 6, A4 portrait", also "Total size: 1.2 GB" for several items | `Label` | Text |
| `preview.first_only`, `quicklook.first_only` | "First 100,000 rows" | `Label` | Text |
| `preview.left_out`, `quicklook.left_out` | "Charts are not shown." | `Label` | Text |
| `preview.no_browser`, `quicklook.no_browser` | The sentence below the source of a web page | `Label` | Text |
| `preview.column:1.resize`, `quicklook.column:1.resize` | "Resize amount" in a CSV file, "Resize column B" in a sheet. Value: the width | `Splitter` | Separator |
| **Card of the first start** | | | |
| `offer` | The first line of its first row. Description: the second text | `Region` | Group |
| `offer.wine`, `offer.wine.text` | The first line, the second text | `Label` | Text |
| `offer.wine.on` | "Open Bex with Win+E". Description: the second text, then "Alt+E" | `Button` | Button |
| `offer.wine.undo`, `.retry`, `.show` | "Undo", "Try again", "Show bex.exe". Description: the second text | `Button` | Button |
| `offer.close` | "Not now" or "Close". Description of "Close": the first line and the second text | `Button` | Button |
| `offer.update`, `offer.update.restart` | "Bex 0.1.8 is ready. Restart to update.", "Restart" | `Label`, `Button` | Text, Button |
| `status.offer` | "You can open Bex with Win+E later: Settings, Startup." | `Label` | Text |
| **Menus** | | | |
| `menu` | "Context menu", or the button's name | `Menu` | Menu |
| `menu.open`, `menu.quicklook`, `menu.extracthere`, … | The item's text | `MenuItem` | MenuItem |
| `menu.group`, `menu.group.none`, `.name`, `.datemodified`, `.type`, `.size`, `.ascending`, `.descending` | "Group by", and its choices | `MenuItem`, `MenuItemRadio` | MenuItem, RadioButton |
| `menu.collapsegroups`, `menu.expandgroups` | "Collapse all groups", "Expand all groups" | `MenuItem` | MenuItem |
| `menu.copynetworkpath` | "Copy network path" | `MenuItem` | MenuItem |
| `menu.moveup`, `menu.movedown` | "Move up", "Move down", for a pinned folder | `MenuItem` | MenuItem |
| `menu.fileexplorer` | "Open in File Explorer" | `MenuItem` | MenuItem |
| `menu.new-powershell`, `menu.new-cmd`, `menu.new-git-bash`, … | The shell's name, in the menu for a new tab | `MenuItem` | MenuItem |
| `menu.sub` | The name of the item it belongs to | `Menu` | Menu |
| `menu.loading`, `menu.empty` | "Loading…" after 150 ms, "Nothing here", in a submenu that looks its items up | `MenuItem`, disabled | MenuItem |
| `menu.history:0` and on | A place Back or Forward leads to, counted from the oldest | `MenuItem` | MenuItem |
| Checkable items | The item's text | `MenuItemCheckBox`, `MenuItemRadio` | CheckBox, RadioButton |
| `menu`, `menu.choice:0` and on, in the list of a dropdown | The dropdown's name, the choice | `ListBox`, `ListBoxOption` | List, ListItem |
| `tooltip` | The text | `Tooltip` | ToolTip |
| **Dialogs** | | | |
| `dialog.conflict`, `dialog.delete`, `dialog.rename`, `dialog.s3`, … | The title | `Dialog` | Window |
| `dialog.closetab`, `dialog.closewindow` | The question about a tab or a window that is busy | `Dialog` | Window |
| `dialog.primary`, `dialog.secondary`, `dialog.cancel` | The button's text | `Button` | Button |
| `dialog.closeprogram`, `problems.row:0.closeprogram` | "Close PowerPoint", in the question about a file in use and in a row of several problems | `Button` | Button |
| `dialog.objects` | How many objects of S3 the question is about | `Status` | Text |
| `conflict.row:0`, `conflict.row:0.choice` | File name, "Choice for report.pdf" | `ListItem`, `ComboBox` | ListItem, ComboBox |
| `conflict.all.replace`, `.skip`, `.keepboth`, `.older` | The button's text | `Button` | Button |
| `s3.name`, `.endpoint`, `.region`, `.bucket`, `.prefix`, `.profile`, `.keyid`, `.secret` | The field's label | `TextInput`, `PasswordInput` for the secret | Edit |
| `s3.secret.show` | "Show secret access key" or "Hide secret access key" | `Button` | Button |
| `s3.certificate`, `s3.certificate.clear` | The certificate this location trusts, "Trust what Windows trusts" | `Label`, `Button` | Text, Button |
| `s3.accepted:0`, `s3.accepted:0.forget` | A trusted certificate, "Forget". Description: whose it is, and the whole fingerprint | `Label`, `Button` | Text, Button |
| `s3.fetched:0`, `s3.fetched:0.forget` | A certificate that was fetched, "Forget". Description: the address it came from, and the whole fingerprint | `Label`, `Button` | Text, Button |
| `s3.result.fetch`, `s3.result.certificate`, `s3.result.action`, `s3.result.details` | "Fetch certificate from pki.example.internal", "Show certificate…", the other button beside the result, "Copy details" | `Button` | Button |
| `files.notice`, `files.notice.action:0`, `files.notice.close` | A line above the list about a place that works: what Bex did with its server's certificate, or "Checking the server's certificate…". Its buttons ("Show certificate…", "Don't trust it"), "Close". For the keyboard they are in front of the headers of the columns (Shift+Tab from the list), and pressing one leads back to the list | `Status`, `Button`, `Button` | Text, Button, Button |
| `s3.certificate.address`, `.subject`, `.names`, `.issuer`, `.chain`, `.valid`, `.reason`, `.sha256`, `.changed`, `.before`, `.meaning`, `.file` | What the refused certificate says. Description: its label | `Label`, `Alert` for `.changed` | Text |
| `s3.certificate.copy`, `s3.certificate.fetch`, `s3.certificate.details` | "Copy fingerprint", "Fetch certificate from pki.example.internal", "Copy details" or "Details copied" | `Button` | Button |
| `s3.signin`, `s3.pathstyle`, `s3.test`, `s3.result` | "Sign in with", "Use path-style addresses", "Test connection", the result | `ComboBox`, `CheckBox`, `Button`, `Alert` | ComboBox, CheckBox, Button, Text |
| **Operations** | | | |
| `status.operations` | "2 operations, 57%" | `Button`, expanded | Button |
| `operations` | "File operations" | `Group` | Group |
| `operations.item:0` | The title. Description: the second line | `ListItem` | ListItem |
| `operations.item:0.progress` | "Progress". Value: percent | `ProgressIndicator` | ProgressBar |
| `operations.item:0.pause`, `.cancel`, `.undo`, `.choose` | "Pause", "Cancel", "Undo", "Choose" | `Button` | Button |
| **Status bar** | | | |
| `status` | "Status bar" | `Status` | StatusBar |
| `status.count`, `status.selection` | The text | `Label` | Text |
| `status.drag` | "Getting “report.pdf” ready to drag…" | `Label` | Text |
| `status.space` | "71.4 GB free of 476 GB" | `Button` | Button |
| `status.details`, `status.icons` | "Details", "Large icons" | `Button`, toggled | Button |
| **Storage** | | | |
| `storage.summary` | "405 GB used, 71.4 GB free" | `Heading` | Text |
| `storage.category:archives` | "Archives and disk images, 99.9 GB" | `Button`, toggled | Button |
| `storage.map` | "Map of Local Disk (C:)" | `List` | List |
| `storage.tile:C:\VMs\win-build.vhdx` | "win-build.vhdx, 48.2 GB, 11.9%" | `ListItem`, selected | ListItem |
| `storage.largest`, `storage.largest.row:0` | "Largest items", name and size | `List`, `ListItem` | List, ListItem |
| `storage.largest.items`, `.folders`, `.files` | "Largest items", "Folders", "Files": which list | `Tab`, selected | TabItem |
| `storage.largest.sort` | "Sort" | `Button`, expanded | Button |
| `storage.drives`, `storage.drive:C` | "Drives", the drive with its used and free space: the page without a place | `List`, `ListItem` | List, ListItem |
| `storage.facts`, `storage.progress` | What is known so far, "Scanning" | `Label`, `ProgressIndicator` | Text, ProgressBar |
| `storage.legend`, `storage.notshown` | "Categories", "Not on the map, 15.3 GB" and why | `Toolbar`, `Label` | ToolBar, Text |
| `storage.missing`, `storage.unreadable` | "82 folders couldn't be read", the dialog's list of them | `Button`, `List` | Button, List |
| **Terminal, Home, palette, settings** | | | |
| `terminal` | "Terminal, PowerShell". Text: the visible lines | `Terminal` | Document |
| `terminal.message`, `terminal.restart`, `terminal.settings` | What happened to the shell, "Start again", "Terminal settings" | `Label`, `Button` | Text, Button |
| `home.drive:C`, `home.pinned:Downloads` | As in the navigation pane | `ListItem` | ListItem |
| `palette`, `palette.input`, `palette.row:0` | "Command palette", "Type a command or folder", the row's text | `Dialog`, `TextInput`, `ListItem` | Window, Edit, ListItem |
| `settings.nav:appearance` | "Appearance" | `ListItem`, selected | ListItem |
| `settings.theme`, `.background`, `.rowheight`, `.animation`, `.newtab`, `.shell` | The setting's name | `ComboBox` | ComboBox |
| `settings.explorerpins`, `.cloverbookmarks` | The setting's name | `Switch`, toggled | Button |
| `settings.s3.show`, `settings.s3.certificates`, `settings.s3.fetch` | "Show S3 in the navigation pane", "A certificate Windows doesn't know", "Fetch a missing issuer certificate" | `Switch`, `ComboBox`, `Switch` | Button, ComboBox, Button |
| `settings.pinorder.reset` | "Use File Explorer's order" | `Button` | Button |
| `settings.hiddenpins.show` | "Show again" | `Button` | Button |
| `settings.extensions`, `.hidden`, `.foldersizes`, `.confirmdelete`, `.restore`, `.wine` | The setting's name | `Switch`, toggled | Button |
| `settings.tabs.top`, `settings.tabs.side` | "Along the top", "Down the side" | `RadioButton` | RadioButton |
| `settings.updates` | "Update Bex by itself" | `Switch`, toggled | Button |
| `settings.checkforupdates`, `.restart` | "Check for updates", "Restart": one or the other | `Button` | Button |
| `settings.copydiagnostics`, `.licences` | "Copy diagnostic info" or "Diagnostic info copied", "Open-source licences" | `Button` | Button |

Notes for building it:

- The window itself has no AutomationId: GPUI makes its element, and gives no way to set one at the pinned commit. Find it by its class, `GPUI::Window`, and the process id.
- `.aria_keyshortcuts(..)` does not reach Windows: AccessKit 0.35 has no property for it there. A tooltip and a menu show the shortcut. Until AccessKit supports it, a test reads keys from `keymap.rs` and not from the tree.
- The list is virtual: only visible rows are in the tree. Give each `aria_position_in_set` and `aria_size_of_set`, so a screen reader says "row 212 of 40,000", and a test knows to scroll.
- `uniform_list` can't take a role. Put `files` on the focused element around it, and `.aria_active_descendant()` on the focused row.
- The treemap is painted on a canvas. Add its tiles with `.a11y_synthetic_children(..)`.
- GPUI has no way to mark live regions that I could find, so "Moved 12 items" and "Folder loaded" won't be announced by themselves. Look for a way in AccessKit nodes before v1 ships.
- Order in the tree is the F6 order starting at the tab strip.
- While a screen reader or a UI test is connected, GPUI turns off view caching. Don't measure speed then.

Beyond names:

- Everything works by keyboard, including resizing (focus a header or divider, then Left and Right by 8 px) and reordering tabs (Ctrl+Shift+Left and Right on a tab).
- Nothing depends on color alone. The full drive has its number, the category its name, the newer file the word "newer".
- Targets are at least 24 x 24. Close buttons, chevrons and check marks included.
- Text follows Settings > Accessibility > Text size. Row height grows with it.
- Contrast themes and reduced motion are in the design language, sections 4 and 10.

## 22. The installer

`BexSetup.exe`, for this person only. It is Windows' own plain dialog, always light, with the icon of Bex. No licence, no folder and no shortcut to choose. The two boxes have the names of the switches in Settings.

| Where | What it says |
| --- | --- |
| First page | "Install Bex", "For you only. No administrator is needed." |
| First box, and below it | "Open Bex with Win+E", "Win+E and the File Explorer button on the taskbar open Bex. Settings in Bex switches it back." |
| Second box, and below it | "Open folders from other apps in Bex", "Folders that other apps open, and “Show in folder” in a browser, open in Bex. Settings in Bex switches it back." |
| Below both | "On a company PC, ask IT first: security software may report these two changes." |
| Buttons | "Install" · "Cancel" |
| While it works | "Installing Bex", "This takes a few seconds." |
| Last page | "Bex is installed", "You find it in Start.", the box "Start Bex", ticked, and "Close" |
| There, when Windows refused a switch | "“Open Bex with Win+E” could not be switched on. Try it later in Bex: Settings, Startup." With both, one such sentence for each. "off" instead of "on" when a tick was taken away |
| Bex runs | "Bex is open. Close all its windows, then try again." with "Retry" · "Cancel". Cancel leaves the older Bex whole |
| Windows is too old | "Bex needs Windows 10 or 11, 64-bit." |

- **Both boxes are ticked** the first time (decided by the owner on 26 Dec 2026). Over an installed Bex they show what is on now, so that an update switches nothing on again. An installation without a window switches on only what is named. Taking a tick away switches it off, unless it belongs to another copy of Bex: that one keeps it.
- Whoever saw the boxes is not asked by [the card at the first start](#the-card-at-the-first-start), whatever was chosen. After an installation without a window the card does come, unless Win+E was named.
- A copy of Bex that had a switch before loses it to the installed one when the box is ticked. The person can delete that copy then.

**Uninstalling.** From "Installed apps" in Windows. "Uninstall Bex", "Win+E and folders open again what they opened before Bex.", "Your settings, tabs and pins stay on this PC, in C:\Users\Dana\AppData\Local\Bex.", "Uninstall" · "Cancel". While Bex runs it asks as above, also when it runs from the `bex.exe` before an update. When Windows refuses to give the two back, everything stays: "Bex stays installed: Win+E and folders could not be given back to what opened them before. This may be locked by your company." When somebody deleted `bex.exe` by hand while a switch was on: "bex.exe is missing, and Windows still opens it. Install Bex again, then uninstall it."

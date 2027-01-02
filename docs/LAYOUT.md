# aeri's window and keys

The window is a tree of splits, tab stacks and widgets that `layout.toml` describes, and the keys are a table in `keys.toml`. Both sit in the directory of `config.toml` (`~/.config/aeri` on Linux and macOS unless `XDG_CONFIG_HOME` says otherwise). aeri writes each with its default the first time it starts, and after that only when you change something in aeri, changing only that and keeping your comments: edit them freely, and delete one to get the default back. A change you make to a file takes effect at the next start, or for `layout.toml` when aeri next [saves to it](#what-aeri-saves-to-it), and for a file in [`layouts/`](#named-layouts) when you switch to it.

An application started from the Dock or Finder does not see variables set in a shell, so `aeri.app` may read other settings than `aeri-gui` started from a terminal does: `XDG_CONFIG_HOME` in your shell's profile does not reach it.

A file that cannot be used opens a window that says which file, line and column and what to change. Nothing in either file is ignored: an unknown key, widget, action or context is an error, so a misspelling cannot silently do nothing.

## `layout.toml`

```toml
name = "Default"   # optional

[window]
width  = 1400
height = 900
title  = "[{artist} — ]{title}"   # optional

[root]
kind     = "split"
axis     = "row"
sizes    = [1, 3]
children = [
    { kind = "widget", widget = "library-tree", settings = { levels = ["{albumartist}", "{album}"] } },
    { kind = "widget", widget = "playlist", settings = { columns = [{ title = "Title", format = "{title}" }] } },
]
```

`name` is what the layout is called in the Layout menu; a file without one is `My layout`. It is also a file name (see [named layouts](#named-layouts)), so it is at most 200 bytes, has no `/` or control character, and does not start with a dot or start or end with a space.

### What aeri saves to it

aeri saves what you change in [edit mode](#edit-mode), what you choose in the [Layout menu](#named-layouts), and where you drag a divider.

Dragging a divider saves where you let it go: that split's `sizes` then holds its panes' sizes in pixels, which are still relative shares.

If the file has changed since aeri read it, aeri does not write over it. It reads the file again, shows the layout that is in it, the window's size and title included, and says that your change was not saved; make it again if you still want it. If the file cannot be used, the window stays as it is and the error gives the line.

### Edit mode

`Edit layout`, in the Layout menu, puts a frame and a menu on each pane and tab stack, and clicks no longer reach the widgets. The menu splits a pane to the left, right, above or below with a widget you choose, replaces the widget, adds or renames a tab, or removes the pane or the stack. The last widget can be replaced but not removed. A widget you add starts with its default settings. `Settings…`, in a pane's menu, opens a form that changes every setting of its widget; `Save` saves them, and a mistake is shown beside its box and nothing is saved. It cannot be picked for a widget that has no settings. A pane can also be dragged by its frame to an edge of another, or onto the tabs of a stack to become a page.

In edit mode the keys reach the frames, not the widgets. Each pane and each tab stack is one Tab stop, and the tabs of a stack, `Undo` and `Done` are stops too. `enter`, `space` and the menu keys open the stop's menu. `Move…`, in a pane's menu, moves it without the mouse: it picks the pane up, and Tab then goes only to where it can go. Those keys on a pane offer `Left`, `Right`, `Above` and `Below`, and on a tab stack `As a tab`. `escape`, or pressing the held pane, puts it back.

Each change is saved at once, and the focus goes to the pane that changed; `Undo` keeps it while there is more to undo. `Undo` steps back through every change made since edit mode opened, switches of layout included, and `Done` leaves edit mode, gives the focus back to what had it and forgets the steps, as does finding the file changed outside aeri.

### Named layouts

`layout.toml` is the layout in use. The others are whole layout files in `layouts/` beside it, one per name, which aeri writes as you leave a layout and removes as you switch to it (a symbolic link stays): `layouts/Jazz.toml` is the layout `Jazz`, whatever `name` it holds. Rename or delete a layout by renaming or deleting its file. Names that differ only in case are the same name.

- **Switching**, by name in the Layout menu, saves the layout in use to its file in `layouts/` and puts the chosen one in `layout.toml`, so each layout keeps its changes. The window takes the chosen layout's size and title. A layout that cannot be used is refused, with its file and line, and the one in use stays.
- **`Save as new…`** gives the layout in use a new name. The layout it was made from stays as it was at that moment.
- **Built-in layouts.** aeri ships `Default`, `Columns` (filters for genre, album artist and album above the playlist) and `Compact` (playlist tabs, playlist and transport). One you have not changed has no file in `layouts/`, so a newer aeri's version of it arrives; a file there with its name is used in its place. `Reset to built-in` asks, then discards your changes to the one in use.

### The window

| Key | Meaning |
| --- | --- |
| `width`, `height` | The size the window opens at, in pixels, whole numbers of at least 1. A `[window]` table needs both; without one the window is 1400 by 900. |
| `title` | A [format](SCRIPTING.md) for the title while a track is loaded, shown followed by `— aeri`. The default is `[{artist} — ]{title}`. While a command's last attempt has failed, the title shows the error instead. |

### The three kinds of node

Every node has a `kind`, and a table that has a key its kind does not use is an error. Nodes may nest 32 deep.

| `kind` | Keys | What it is |
| --- | --- | --- |
| `split` | `axis`, `sizes`, `children` | Panes side by side (`axis = "row"`) or one above another (`"column"`), with draggable dividers. `sizes` is one positive whole number per child, the relative share each starts with. No pane can be dragged smaller than one row (22 px). |
| `tabs` | `titles`, `children` | A stack of pages, one shown at a time. `titles` is one string per child. |
| `widget` | `widget`, `settings` | A panel from the list below. `settings` may be left out when the widget has none, and has the keys the widget names. |

### Widgets

Every format is a [format](SCRIPTING.md), every key a field name or a `{…}` expression, and each is parsed when the file is read, so a mistake is an error at its line and not a blank column.

| `widget` | Settings | What it shows |
| --- | --- | --- |
| `playlist` | `columns`, `group` | The playlist on screen, or the tracks the library browser chose. |
| `queue` | `columns` | What will play, in order. |
| `playlist-tabs` | none | One tab per playlist, and `+`. |
| `library-tree` | `levels` | The library grouped level by level. |
| `filter` | `key` | The values of one key as a list. |
| `health` | none | What is wrong in the library, by kind, and a button that checks the files. |
| `search` | none | A search box. |
| `transport` | none | Previous, play or pause, stop, next, and a menu of playback order and stop after current. |
| `seekbar` | none | Where playback is in the track, and a slider to move it. |
| `volume` | none | A slider from −60 dB to 0 dB. |
| `cover` | none | The cover of the loaded track. |
| `status` | `format` | What the engine is doing, then a format for the loaded track, and the last command's error. |
| `text` | `format` | A format for the current entry, as plain text. |

#### `playlist`

- **`columns`** is a list of tables, each with `title` and `format` and optionally `width` (pixels; without one the column shares what is left), `align` (`left`, `right` or `center`) and `sort`.
- **The column titles** are one Tab stop before the rows. `left` and `right` move between them, `home`, `end`, `pageup` and `pagedown` go to the first or the last, and `enter` does what a click on the title does. A screen reader is told which title the playlist is sorted by and which way, and which cannot sort.
- **A header click sorts the playlist itself** by the column, and a second click reverses it. `sort` names the key to sort by; without it the column's `format` is used when it is a key, such as `{title}`, and a column whose format is more than a key, such as `[{artist} — ]{title}`, does not sort. An autoplaylist, whose order is its query's, and the library selection do not sort.
- **`group`** is a format; a header row stands before each run of tracks for which it renders the same text. Without it there are no headers.
- **Queuing:** every row's menu, here and in the queue, the library tree and the filters, has `Add to queue` and `Play next`, which puts the tracks ahead of everything queued. Rows, tree nodes and filter values can also be dragged onto the queue, before the row they are dropped on, or to the end when dropped below the last or on an empty queue. Nothing is taken out of where they came from.
- **Selection:** click, shift-click to extend, secondary-click (cmd on macOS, ctrl elsewhere) to add or take out. A double-click or Return plays the entry. Dragging the selection, or `move-selected-up` and `move-selected-down`, moves it as one edit, and separate entries end up together; Delete removes it from the playlist. A right-click selects its row, unless the row is already selected, and its menu opens the tag editor on the selection. The library selection is read-only, and playing from it makes a new playlist of all of it.

#### `health`

- **What it lists** is what `aeri health` reports, under a heading for each kind. The problems in tags are worked out again when the library changes. The problems in files are those the last **Check files** found, and the tab says when that was. **Stop** ends a check between two files and lists what it had found.
- **Choosing a finding** chooses its tracks, together with what the tree, the filters and the search box choose, so they can be edited. Choosing it again, or **Clear**, lets them go; they stay chosen after the finding is fixed. A finding about something that is not a track of the library chooses nothing.
- **A `layout.toml` written before this widget existed** does not have it: see [adding a tab to an existing layout](#adding-a-tab-to-an-existing-layout).

#### `queue`

- **What it lists** is what is still to come, the first to play first. A track leaves the list when the engine takes it, up to 0.2 s before it is heard. While nothing is queued, the list says so.
- **`columns`** is as the [playlist](#playlist)'s, without `sort`, because the queue is an order of play. There is no `group`. Without `columns` there are two, Title and Artist.
- **Selection** works as in the playlist view, and the selection stays on its tracks as the queue moves up. Its keys are those of the `playlist` context: the arrows select and seek, `edit-tags`, `move-or-rename` and `scan-replaygain` act on the selected files, `add-to-queue` queues the selected tracks once more, and `play-next` does so at the front. Dragging moves the selected rows to before the row they are dropped on, or to the end when dropped below the last, and dropped on a playlist's tab they are added at its end and stay queued. `move-selected-up` and `move-selected-down` move the selected rows up or down by one, and separate rows end up together. `remove-selected` takes the selected rows out of the queue, leaving the playlists as they are, and `activate` or a double-click plays a row now: those ahead of it stay queued, and playback then goes on from where the order was. A right-click opens a menu of these, apart from selecting, seeking and playing, headed by `Add to playlist` as the playlist view's is: the selected tracks are added at the end of a new playlist or an existing one, autoplaylists apart, and stay queued.
- **A `layout.toml` written before this widget existed** does not have it: see [adding a tab to an existing layout](#adding-a-tab-to-an-existing-layout).

#### Adding a tab to an existing layout

aeri adds no widget to a `layout.toml` that is there, so one newer than the file has to be added by hand. Add a page to a `tabs` node, with a title in `titles` and the widget in `children`, at the same place in each. In the default layout the node is:

```toml
{ kind = "tabs", titles = ["Library", "Genres", "Queue", "Health"], children = [
    { kind = "widget", widget = "library-tree", settings = { levels = ["{albumartist}", "{album}"] } },
    { kind = "widget", widget = "filter", settings = { key = "{genre}" } },
    { kind = "widget", widget = "queue" },
    { kind = "widget", widget = "health" },
] }
```

#### `library-tree`, `filter` and `search`

- **`levels`** is a list of one or more keys, such as `["{albumartist}", "{album}"]`. A level is counted when its parent is opened.
- **`key`** is the key a filter lists, such as `"{genre}"`. A filter's list is counted among the tracks that everything *else* chosen picks.
- **A tree node, a filter value and the search box choose tracks together:** a track is in the selection when every one of them picks it. Choosing nothing in any of them returns the playlist view to the playlist. Double-click plays the selection, and a context menu sends it to a new playlist.
- **The search box** takes the query language of [SCRIPTING.md](SCRIPTING.md). A query that does not parse changes nothing and shows the part it objects to.

## `keys.toml`

```toml
[[binding]]
key     = "secondary-f"
action  = "focus-search"
context = "global"
```

- **`key`** is the modifiers, then the key, joined by `-`: `shift-down`, `secondary-t`, `space`. The modifiers are `ctrl`, `alt`, `shift`, `fn`, `cmd`, `super`, `win` and `secondary`, which is cmd on macOS and ctrl elsewhere. Several strokes in a row are separated by spaces.
- **`context`** says where the binding applies: `global` is anywhere but a text box or a dialog, so a space is typed in the search box, leaves playback alone under a dialog, and pauses everywhere but on a control; `playlist` is while the playlist view or the queue has focus; `text` is while a text box has focus.
- **A focused control keeps Space and Enter.** A `global` binding of `space` or `enter` without modifiers gives way to a focused button, tab or menu button, which the key presses, and to an open menu, where it picks the item. Every other key does what it is bound to. Tab moves the focus.
- **A key may be bound once in each context,** and the same key may do different things in different contexts.

### Actions and their default keys

| `action` | Does | Default |
| --- | --- | --- |
| `toggle-pause` | Play when stopped, else pause or resume | `space`, global |
| `next`, `previous` | Skip to the next or previous entry | `secondary-right`, `secondary-left`, global |
| `volume-up`, `volume-down` | Change the volume by 2 dB | `secondary-up`, `secondary-down`, global |
| `focus-search` | Put the cursor in the search box | `secondary-f`, global |
| `new-playlist` | Make a playlist and name it | `secondary-t`, global |
| `seek-forward`, `seek-back` | Seek 5 seconds | `right`, `left`, playlist |
| `activate` | Play the focused entry | `enter`, playlist |
| `remove-selected` | Take the selected entries out of the playlist | `delete`, `backspace`, playlist |
| `move-selected-up`, `move-selected-down` | Move the selected entries of a playlist or the queue up or down by one | `alt-up`, `alt-down`, playlist |
| `add-to-queue` | Add the selected tracks to the end of the queue | `q`, playlist |
| `play-next` | Add the selected tracks to the front of the queue | none |
| `select-all` | Select every entry | `secondary-a`, playlist |
| `select-next`, `select-previous` | Move the selection down or up | `down`, `up`, playlist |
| `extend-next`, `extend-previous` | Grow the selection down or up | `shift-down`, `shift-up`, playlist |
| `edit-tags` | Open the tag editor on the selected tracks | `secondary-i`, playlist |
| `move-or-rename` | Rename, move or copy the files of the selected tracks | none |
| `open-settings` | Open the settings window | `secondary-,`, global and text |
| `edit-layout` | Turn [edit mode](#edit-mode) on | none |
| `quit` | Quit aeri, unless a write is still running | `secondary-q`, global and text |

### Keys built into lists

The playlist view, the queue and the library tree are each one Tab stop with a current row, which is framed while the list has the focus. These keys work there whether or not `keys.toml` names them:

| Key | Does |
| --- | --- |
| `up`, `down` | Move the selection, as `select-previous` and `select-next` do |
| `home`, `end` | Select the first or the last row |
| `pageup`, `pagedown` | Move the selection by the rows in view |
| `enter` | Play the current row, as `activate` does |
| `shift-space` | Add the current row to the selection, or take it out |
| `secondary-shift-up`, `secondary-shift-down` | Make the row above or below the current one, and leave the selection as it is |
| `shift-f10`, `menu`, and on macOS `ctrl-enter` | Open the menu of the current row |

In the library tree, moving to a node chooses it, as a click does, and `enter` plays its tracks, as a double-click does. `right` opens the current node, and `left` closes it, or goes to its parent when there is nothing to close. The tree has no selection of rows, so `shift-space` and `secondary-shift-up` and `secondary-shift-down` do nothing there.

The playlist tabs are one Tab stop too, side by side: `left` and `right` show a playlist, `home`, `end`, `pageup` and `pagedown` show the first or the last, `enter` renames it and the menu keys open its tab's menu. `escape` ends a rename or a query box, and keeps a playlist that a tab asks about deleting. Tabs that do not fit scroll under the wheel, and `+` stays after them; the tab that is shown, renamed or asked about is scrolled into view.

**Column titles** have keys of their own, described under [`playlist`](#playlist), and the keys of `playlist` do not reach them.

**A filter** is a list too, and its rows are `(all)` and the values. There `up`, `down`, `home`, `end`, `pageup` and `pagedown` choose the value they go to, and going to `(all)` takes the choice back. `enter` plays the current value's tracks, as a double click does.

**Which key wins.** A key bound to `playlist` wins over a built-in one, and a built-in one wins over the same key bound to `global`.

The rows of the write preview are a list too. The arrows, Home, End, Page Up and Page Down move in it, the whole text of the current row is shown below, as it is under the findings of the Health tab, and Enter writes nothing: it accepts the preview only before the focus has moved. In the tag editor, Tab and Shift-Tab leave a text box.

A whole text too long for its place scrolls, under the wheel and with `shift-pageup` and `shift-pagedown` while its rows have the focus. On a keyboard without Page Up and Page Down, macOS reads Fn-Up and Fn-Down as those keys.

`open-settings`, `edit-layout` and `quit` are also in the menu bar, which is the system's on macOS and a row above the layout on Linux, whatever the layout holds. A `keys.toml` written before these actions existed does not bind them: add the bindings, or use the menu.

A `keys.toml` written before `move-selected-up` and `move-selected-down` existed does not move rows by key until you add:

```toml
[[binding]]
key     = "alt-up"
action  = "move-selected-up"
context = "playlist"

[[binding]]
key     = "alt-down"
action  = "move-selected-down"
context = "playlist"
```

## The log

`aeri-gui` writes warnings, errors, panics and GPUI's choice of GPU (graphics processor) to `aeri-gui.log`, in `~/Library/Logs/aeri/` on macOS and in `$XDG_STATE_HOME/aeri/` on Linux (`~/.local/state/aeri/` unless `XDG_STATE_HOME` says otherwise). A file holds 1 MiB; then it is renamed to `aeri-gui.log.1`, and at most three older files are kept.

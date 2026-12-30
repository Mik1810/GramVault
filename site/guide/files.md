# Files and folders

<img class="shot" src="/images/explorer.png" alt="The GramVault window">

The window works like the file explorer of your PC:

- **Folder tree** on the left, with **Transfers**, **Trash** and **Settings** below it. The menu at the top of the tree switches between your archives; **New archive…** asks for a name and creates a new private channel for it.
- **Address bar** at the top: click any folder in the path to go back to it. When the window is narrow, the first folders collapse into a **…** menu.
- **File list** with **Name**, **Type**, **Size**, **Uploaded** and **Status**, the state of the file in the channel. Folders always come first.
- **Details** on the right, opened with the button at the top right: type, size, version and dates of the selected item. A long name takes two lines and shows in full in its tooltip.
- **Status bar** at the bottom: how many items the folder holds and how many are selected.

A folder with something inside shows a sheet in its icon; an empty one does not. **Saved Messages**, where [imported files](./uploading#saved-messages) go, is blue with a bookmark and always comes first.

The size of a folder is the sum of the files in it and in its subfolders; **Details** also shows how many they are. Trash and earlier versions are not counted, so the space used on Telegram can be larger. When you sort by size, folders stay on top in name order.

Drag the right edge of the sidebar or the left edge of **Details** to make them wider or narrower; double-click the edge for the normal width. GramVault keeps the widths on this PC. With the edge focused, the arrow keys move it.

## Moving around

| To | Do this |
| --- | --- |
| Open a folder | Double-click it, press **Enter** on its row, or click it in the tree |
| Go back or forward | The arrows at the top left, **Alt+Left** and **Alt+Right**, or the side buttons of the mouse |
| Go to the parent folder | The up arrow |
| Sort | Click a column header; click again to reverse |
| Move inside the file list | **↑/↓**, or **Home/End** for the first or last loaded row |
| Select several items | **Ctrl+click**, **Shift+click**, **Shift+↑/↓**, or **Ctrl+A** in the list |

Long folders load as you scroll: only the rows you see are drawn, so a folder with 100,000 files stays smooth.
Press **↓** at the last loaded row to continue to the next page. **Ctrl+A** selects the rows loaded so far.

The sidebar loads the folders under each branch as you expand it. If a branch has more folders than fit on one page, use **Show more folders** beneath that branch.

## List or grid

**View** shows files as a list, or as small or large icons, and sets the order. The choice is kept for every folder. Point at an icon to see its type, size, upload date and state.

<img class="shot" src="/images/view-menu.png" alt="The View menu, with list, small grid, large grid and the order" style="max-width: 400px">

In the grid, photos, videos and PDFs uploaded with GramVault 1.9 or later show a preview; a PDF shows its first page. Previews stay on Telegram with the file, not on your PC. Encrypted archives show icons only, and so do videos uploaded from Linux. To change or turn off previews, see [File previews](./settings#file-previews).

<img class="shot" src="/images/grid.png" alt="A folder in the large grid, with previews of photos, videos and a PDF">

## Search

Type in the search box at the top right. GramVault searches the whole archive while you type, even without a connection. The list first shows the files and folders whose name starts with what you typed, then, below a **Containing "…"** line, those that contain it further on. The matching part of each name is highlighted. In the results, **Go to folder** in the details opens the folder that holds the item.

Search uses Unicode case folding. For example, `strasse` can find `Straße`, while `café` matches either Unicode spelling of the accented name. A search for `cafe` and one for `café` use different prefixes. Results show each item's original spelling.

## Creating folders

Click **New folder**, type the name and press **Enter**. Two items in the same folder cannot have the same name.

## Renaming

Select one item and click the pencil icon, or press **F2**. Type the new name and press **Enter**; **Esc** cancels.

## Moving

Drag files and folders onto another folder, in the list or in the tree. Moving works on the whole selection.

Renaming and moving change only the catalog: nothing is uploaded again. GramVault records the change in the channel in the background.

## Earlier versions

When a file is replaced by a newer one, from a synced folder or from [File Explorer](./file-explorer), the archive keeps the earlier contents. Select the file and click the clock icon in **Details**, or right-click it and choose **Versions**: the window lists every version with its date and size. Dates come from the clock of the PC that uploaded each version.

<img class="shot" src="/images/versions.png" alt="The versions of a document, with date and size">

- **Restore** makes an earlier version current again, after asking. Nothing is uploaded again and nothing is lost: the version you replace stays in the list.
- **Download** saves a copy of that version, with its date in the name, for example `Report (version 2026-12-24 18.30).docx`.

A version marked **same as current** has the content the file has now, so there is nothing to restore. One marked **no longer available** has lost its document in the channel.

If the file is in a [synced folder](./sync), the copy on the PC is not touched: see [Restored files](./sync#restored-files).

## The Status column

The **Status** column tells you where each file's bytes stand:

| State | Meaning |
| --- | --- |
| **Pending** | The file is still being uploaded or confirmed. |
| **On the channel** | Telegram confirmed the upload and the document is in the channel. |
| **Verified** | The file was read in full and matches its SHA-256 fingerprint. |
| **To check** | GramVault has not been able to check the document yet. |
| **Inaccessible** | Telegram does not let this account read the document. |
| **Missing** | The document is no longer in the channel, for example because it was deleted from a Telegram app. |

A change that cannot be confirmed, for example because the name was taken meanwhile, appears in [Transfers](./transfers) with the reason, and you can retry or cancel it.

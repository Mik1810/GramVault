# Files and folders

<img class="shot" src="/images/explorer.png" alt="The GramVault window">

The window works like File Explorer:

- **Folder tree** on the left, with **Transfers** *(Trasferimenti)*, **Trash** *(Cestino)* and **Settings** *(Impostazioni)* below it. The menu at the top of the tree switches between your archives; **New archive…** *(Nuovo archivio…)* asks for a name and creates a new private channel for it.
- **Address bar** at the top: click any folder in the path to go back to it. When the window is narrow, the first folders collapse into a **…** menu.
- **File list** with **Name** *(Nome)*, **Type** *(Tipo)*, **Size** *(Dimensione)*, **Uploaded** *(Caricato il)* and **Copy** *(Copia)*, the state of the file in the channel. Folders always come first.
- **Details** *(Dettagli)* on the right, opened with the button at the top right: type, size, version and dates of the selected item.
- **Status bar** at the bottom: how many items the folder holds and how many are selected.

## Moving around

| To | Do this |
| --- | --- |
| Open a folder | Double-click it, or click it in the tree |
| Go back or forward | The arrows at the top left, **Alt+Left** and **Alt+Right**, or the side buttons of the mouse |
| Go to the parent folder | The up arrow |
| Sort | Click a column header; click again to reverse |
| Select several items | **Ctrl+click**, **Shift+click** or **Ctrl+A** |

Long folders load as you scroll: only the rows you see are drawn, so a folder with 100,000 files stays smooth.

## Search

Type in the search box at the top right. GramVault finds files and folders whose name starts with what you typed, across the whole archive, while you type and without a connection. In the results, **Go to folder** *(Vai alla cartella)* in the details opens the folder that holds the item.

## Creating folders

Click **New folder** *(Nuova cartella)*, type the name and press **Enter**. Two items in the same folder cannot have the same name.

## Renaming

Select one item and click the pencil icon, or press **F2**. Type the new name and press **Enter**; **Esc** cancels.

## Moving

Drag files and folders onto another folder, in the list or in the tree. Moving works on the whole selection.

Renaming and moving change only the catalog: nothing is uploaded again. GramVault records the change in the channel in the background.

## The Copy column

The **Copy** *(Copia)* column tells you where each file's bytes stand:

| State | Meaning |
| --- | --- |
| **Waiting** *(In attesa)* | The file is still being uploaded or confirmed. |
| **In the channel** *(Sul canale)* | Telegram confirmed the upload and the document is in the channel. |
| **Verified** *(Verificato)* | The file was read in full and matches its SHA-256 fingerprint. |
| **To be checked** *(Da verificare)* | GramVault has not been able to check the document yet. |
| **Inaccessible** *(Inaccessibile)* | Telegram does not let this account read the document. |
| **Missing** *(Mancante)* | The document is no longer in the channel, for example because it was deleted from a Telegram app. |

A change that cannot be confirmed, for example because the name was taken meanwhile, appears in [Transfers](./transfers) with the reason, and you can retry or cancel it.

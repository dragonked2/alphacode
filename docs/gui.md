# AlphaCode Desktop

Run `alphacode --gui` or `alphacode gui` to open the React desktop workbench. Windows uses Microsoft Edge WebView2 and macOS uses WKWebView. The Windows shortcut starts the same desktop app through the adjacent `alphacode.exe`. Release binaries include the frontend assets.

On Ubuntu and other Linux desktops, both commands open the same workbench in your default browser. No GTK or WebKit development packages are required. Install a browser and `xdg-utils` (`sudo apt install xdg-utils` on Ubuntu), then run `alphacode gui` from your project directory. Keep the launching terminal open; press Ctrl+C there to stop the local server. Closing the browser tab leaves the server running so you can reopen the printed local URL. Linux currently uses a browser window rather than an embedded native webview. Headless machines can use the printed URL from a browser on the same machine; the bridge listens on loopback only.

The desktop opens in the directory you launched it from. If that directory is your home folder, the executable's installation directory, or unavailable, AlphaCode checks your saved workspace. Use **Open Folder** to switch workspaces.

## Chat and models

Type a message in **Chat** and press Enter to send it. Shift+Enter adds a line. The model picker shows the models available to the connected providers. If the list is empty, open **Settings** to connect a provider. When AlphaCode can't load the catalog or complete a response, the chat shows an error.

When a provider streams reasoning, the **Thinking Process** card updates during generation. Use the card header to collapse it while the response continues.

Select a conversation in the sidebar to open its history. Use the star to save it. Search within a conversation with **Search** or Ctrl+F. **Rewind** lets you choose the last message to keep. **New chat** starts a separate conversation. Deleting a saved conversation requires confirmation. Close the conversation in another AlphaCode window before deleting it here.

## Terminal and workspace

The **Terminal** tab runs shell commands in the selected workspace. If a command started by a desktop chat requests input, AlphaCode opens a separate dialog. Password input is masked. Try `git status` or `/help`. Use **Open Chat** to return to the chat composer. **Diffs** shows changes in the active Git workspace. **Files** lets you browse and edit UTF-8 text files up to 512 KiB. If a file changes on disk before a save, AlphaCode keeps your edit in the editor and asks you to reopen the file. Use Ctrl+P (Cmd+P on macOS) to find a file quickly. Unsaved file edits and terminal output stay available when you switch tabs.

## Other launch options

Use `alphacode gui --web` to open the same React interface in your default browser, or `alphacode gui --once` to print the local status as JSON. If the Windows desktop fails during startup, check the Microsoft Edge WebView2 Runtime installation and start AlphaCode again.

The browser server shuts down with Ctrl+C. Interrupted GUI connections retry automatically with increasing delays, up to approximately 36 seconds between attempts, and return to the initial delay after reconnecting.

## Build and verify

From `src/cli/gui/ui`, run `npm ci`, `npm test`, and `npm run build`. Then build the Rust binary. On Windows, `scripts/build-gui.ps1` builds and stages both executables. The Rust build uses the Windows resource compiler for the CLI icon and .NET Framework `csc.exe` for the desktop shortcut launcher.

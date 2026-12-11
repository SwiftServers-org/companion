# SwiftServers Companion

A desktop editor for your [SwiftServers](https://swiftservers.org) server files. Open a file
here while a friend has it open in the panel and you're both editing the same copy: you see
each other's cursors and changes as they happen, and saving goes through the panel like normal.

It's built with [GPUI](https://www.gpui.rs), the UI framework behind the Zed editor, and runs on
macOS, Windows and Linux.

## What it does

- Sign in through your browser. No passwords or API keys to copy around.
- Browse your servers and their files in a tree, the same way the panel's file manager does.
- Edit with highlighting for Skript, YAML, JSON, properties, TOML, Java and plenty more. The
  editor follows VS Code's keyboard shortcuts.
- Live editing with anyone who has the same file open in the panel, with their names on their
  cursors.
- Reload a Skript script with one click (or Cmd/Ctrl+Shift+S). The app saves it, runs
  `sk reload` and lists what Skript found, with each problem underlined in the editor. Click a
  problem to jump to its line.
- Create, rename and delete files and folders from the file tree (right-click a row). Deleted
  files go to the panel's recycle bin for a day. Drag files from your computer onto the tree to
  upload them into the folder it's showing.
- A Console page with the server's state, Start, Restart, Stop and Force stop, live CPU, memory,
  disk and network use, the startup queue, and the console with a filter and command history.
  There's also a smaller console under the editor (Ctrl+`).
- Autocomplete from the words in the file (and Skript's keywords in `.sk` files).
- Optional AI suggestions, which use the same feature as the panel's file editor. They're off until
  you turn them on, because they send the code around your cursor to the AI.

## Download

Grab the latest build from [Releases](https://github.com/SwiftServers-org/companion/releases):

| | |
|---|---|
| macOS (Apple Silicon and Intel) | `SwiftServers-Companion.dmg` |
| Windows | `SwiftServers-Companion.exe` |
| Linux, any distribution | `SwiftServers-Companion-x86_64.AppImage` |
| Debian, Ubuntu, Mint | `swift-companion_<version>_amd64.deb` |
| Fedora, openSUSE | `swift-companion-<version>.x86_64.rpm` |
| Linux, plain binary | `swift-companion-<version>-linux-x86_64.tar.gz` |

On Linux the AppImage is the one that updates itself. Make it executable
(`chmod +x SwiftServers-Companion-x86_64.AppImage`) and run it. Ubuntu 22.04 and later need
`libfuse2` for AppImages (`sudo apt install libfuse2`). The .deb and .rpm install with your package
manager (`sudo apt install ./swift-companion_*.deb`, `sudo dnf install ./swift-companion-*.rpm`) and
the app then tells you when there's a new version to download. Linux builds need glibc 2.35 or
newer (Ubuntu 22.04, Debian 12, Fedora 36 and later).

After that the app keeps itself up to date: it checks for a new version each time it starts,
downloads it in the background, and installs it when you restart or quit. Nothing restarts
without you clicking.

The builds aren't signed with a paid certificate yet, so the first launch needs one extra click:

- **macOS:** right-click the app and choose Open, or allow it in System Settings, Privacy &
  Security.
- **Windows:** on the SmartScreen warning, click More info, then Run anyway.

## Signing in

Click **Sign in with your browser**. The app opens the panel and shows a short code; check the
panel shows the same code and click Allow. The app then gets an API key named
"SwiftServers Companion" on your account. To sign the app out from elsewhere, delete that key in
the panel under Account, API keys.

Settings are stored in `~/Library/Application Support/SwiftServers Companion` on macOS,
`%APPDATA%\SwiftServers Companion` on Windows and `~/.config/swift-companion` on Linux.

If sign-in fails with a connection error, run the app with `--check-connection`. It writes the
exact error to `companion-check.txt` in the current folder. Running it with `RUST_LOG=info` prints
what it's doing, which helps with anything else.

## Keyboard shortcuts

On Windows, use Ctrl where this says Cmd.

| Shortcut | |
|---|---|
| Cmd+S | Save |
| Cmd+F, Cmd+G, Shift+Cmd+G | Find, next, previous |
| Cmd+/ | Toggle comment |
| Option+Up / Option+Down | Move line |
| Shift+Option+Up / Down | Copy line |
| Shift+Cmd+K | Delete line |
| Cmd+L | Select line |
| Tab / Shift+Tab | Indent / outdent |
| Ctrl+Space | Show suggestions |
| Option+\ | Ask the AI for a suggestion |

## AI tools (MCP)

The app can run as an [MCP](https://modelcontextprotocol.io) server, so an AI app that speaks MCP
can work with your servers, files and console. There are two ways in.

**From the app.** Click the gear at the bottom left of the sidebar. The Settings page opens, with
one category on the left: **Experimental**. Turn on **MCP server** there. The app then listens on
`http://127.0.0.1:8790/mcp`, the page shows that address, and **Copy** puts it on your clipboard.
Add it to the AI app as an HTTP MCP server, for example:

```sh
claude mcp add --transport http swift-companion http://127.0.0.1:8790/mcp
```

Only this computer can reach that address. The switch is off until you turn it on, and the app
remembers it.

**From the AI app.** If the AI app starts the program itself, run it with `--mcp` and point the
app at it:

```json
{
  "mcpServers": {
    "swift-companion": {
      "command": "/Applications/SwiftServers Companion.app/Contents/MacOS/swift-companion",
      "args": ["--mcp"]
    }
  }
}
```

Both read the settings and API key the app already saved, so sign in to the app first. The tools
list your servers, list, read, write, rename and delete files and folders, read the console, send
console commands, check a server's state and start, restart, stop or force stop it. They all go
through the panel, so permissions, file history and the activity log work as they do for the
window. Deleted files go to the recycle bin.

## Building

You need a recent stable Rust.

On a Mac, a Windows PC or Linux, `cargo run --release` is all it takes. Linux needs the X11,
Wayland, xkbcommon, Vulkan and fontconfig development packages (see `docker/linux.Dockerfile`). On Windows the build compiles
GPUI's shaders with `fxc.exe` from the Windows SDK, which comes with the Visual Studio build tools.

### Cross-compiling from Linux

We build the releases on Linux, in Docker, with the scripts in `scripts/`:

```sh
# macOS: needs a MacOSX.sdk folder copied from Xcode
export MACOS_SDK=/path/to/MacOSX.sdk
scripts/build-macos.sh aarch64-apple-darwin
scripts/build-macos.sh x86_64-apple-darwin
scripts/package-macos.sh          # universal .app, .dmg and .zip in dist/

# Windows
scripts/build-windows.sh          # dist/SwiftServers-Companion.exe

# Linux: AppImage, .deb, .rpm and .tar.gz in dist/, then a start-up check under Xvfb
scripts/build-linux.sh
```

The first run of each script builds its Docker image (in `docker/`), which takes a few minutes.
The Linux one is built on Ubuntu 22.04 so the binary runs on older distributions too.
After that a build takes about a minute.

A few things made cross-compiling work:

- **macOS:** GPUI normally compiles its Metal shaders with Xcode at build time. We enable its
  `runtime_shaders` feature instead, and carry a small patch to `gpui_platform_apple`'s build
  script so it looks at the target OS, not the host. Details in `vendor/README.md`.
- **Windows:** GPUI's DirectX shaders are compiled with `fxc.exe`, which only runs on Windows.
  The compiled shaders are checked in under `package/windows-shaders/` and passed in through
  `GPUI_SHADERS_DIR`. If a GPUI update changes them, `tools/d3dcompile` rebuilds them: build it
  for Windows, put it next to `D3DCompiler_43.dll` (from Microsoft's `Microsoft.DXSDK.D3DX`
  NuGet package) and GPUI's `shaders.hlsl`, and run it under Wine:
  `wine d3dcompile.exe shaders.hlsl <output folder>`.
- The `.dmg` is a real HFS+ disk image, made with `mkfs.hfsplus` and
  [libdmg-hfsplus](https://github.com/mozilla/libdmg-hfsplus). The app inside is signed ad hoc
  with [rcodesign](https://github.com/indygreg/apple-platform-rs).

### Releasing

`scripts/release.sh` builds everything and publishes a GitHub release for the version in
`Cargo.toml`, with notes from `CHANGELOG.md`. The steps are in [AGENTS.md](AGENTS.md#releasing).

### Working on the UI

`cargo run --features demo` with `SWIFT_DEMO=main` fills the window with sample servers, files and
a couple of fake collaborators, so you can work on the interface without a panel. Other screens:
`servers`, `empty`, `suggest`, `ghost`, `find`, `ask`, `dirty`, `report` (a Skript reload with
problems), `console` (the console under the editor), `page` (the Console page), `queued`, `stopping`, `menu`
(the file tree's menu and a rename), `settings` (the gear's menu) and `delete`.

## Code

| | |
|---|---|
| `src/companion/` | The window: sign-in, sidebar, file tree, tab bar, status bar (`mod.rs`), with the Console page, the console pane, Skript reloads and file actions in their own files |
| `src/editor.rs` | The editor: drawing, input, selections, find, autocomplete, AI suggestions |
| `src/live.rs` | The live editing connection and the shared document (yrs) |
| `src/console.rs` | The server console: Wings' websocket and its colour codes |
| `src/reload.rs` | Reads Skript's answer to `sk reload` from the console |
| `src/field.rs` | The one-line text field for file names and commands |
| `src/api.rs` | Requests to the panel |
| `src/highlight.rs` | Syntax highlighting (syntect, plus `skript.rs` for Skript) |
| `src/suggest.rs` | Autocomplete matching |
| `src/ui.rs` | Colours, icons and buttons |

## Credits

- [GPUI](https://github.com/zed-industries/gpui) (Apache-2.0), with a patched copy of
  `gpui_platform_apple` in `vendor/`
- [yrs](https://github.com/y-crdt/y-crdt) for the shared documents
- [syntect](https://github.com/trishume/syntect) and [two-face](https://github.com/CosmicHorrorDev/two-face)
  for highlighting
- [Geist and Geist Mono](https://vercel.com/font) by Vercel (SIL Open Font License, `assets/fonts/LICENSE.txt`)
- [Lucide](https://lucide.dev) icons (ISC, `assets/icons/LICENSE`)

## License

MIT, see [LICENSE](LICENSE). The bundled third-party parts keep their own licences, listed under
Credits.

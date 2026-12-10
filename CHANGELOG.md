# Changelog

`scripts/release.sh` uses the section for the version being released as the release notes.

## 0.3.1

- Windows: the window has a proper title bar again. You can drag it, snap it, resize it from any
  edge, double-click to maximize, and use the minimize, maximize and close buttons in the top
  right.

## 0.3.0

- Linux builds: an AppImage that updates itself like the macOS and Windows apps, plus a .deb, an
  .rpm and a plain .tar.gz. Package installs tell you when a new version is out.
- Set `RUST_LOG=info` to see what the app is doing when something goes wrong.

## 0.2.0

- Automatic updates. The app checks for a new version when it starts and every few hours,
  downloads it in the background and installs it when you click Restart or quit the app. To
  check right away, use Check for Updates in the menu or click the version under your name.
- The version number is shown under your name in the sidebar.

This is the last version you need to download by hand; later ones arrive on their own.

## 0.1.0

First release.

- Sign in through the browser, browse your servers and files, and edit live with people who
  have the same file open in the panel.
- Highlighting for Skript and most config and code formats, VS Code shortcuts, autocomplete
  and optional AI suggestions.
- macOS (Apple Silicon and Intel) and Windows builds.

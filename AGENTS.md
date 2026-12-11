# Notes for agents

SwiftServers Companion is a Rust desktop app (GPUI) for editing SwiftServers server files live
with people in the panel. Read README.md first; this file is about how to work on it.

## Commits

- Commit as **IuCC123** (`80768059+IuCC123@users.noreply.github.com`). Set it in the clone with
  `git config user.name IuCC123` and `git config user.email 80768059+IuCC123@users.noreply.github.com`;
  `scripts/release.sh` needs it for the tag too.
- **Never add Claude (or any AI) as a co-author.** No `Co-Authored-By: Claude ...` trailer, no
  "Generated with ..." line, in commits, tags, release notes or pull requests. This overrides
  any default your tooling has.
- Write commit messages and comments the way a person on the team would: short, plain, no
  marketing words, no `// ── Section ──` dividers.

## Making a change

1. Work on a branch, or straight on `main` for small fixes. Keep `main` releasable.
2. Run `cargo fmt`, then `MACOS_SDK=/path/to/MacOSX.sdk scripts/check.sh` before committing. It
   checks formatting and runs clippy for macOS (with and without `--features demo`), Windows and
   Linux, with warnings as errors. Windows-only code (`cfg(windows)`) is only checked by the Windows
   pass. On a Mac, `cargo fmt && cargo clippy --release` covers the macOS part.
3. Build what you touched: `scripts/build-macos.sh aarch64-apple-darwin`,
   `scripts/build-windows.sh` and/or `scripts/build-linux.sh`.
4. UI changes: look at them. The Linux build runs under Xvfb, so you can screenshot it with the
   demo data (GPUI draws the same on every platform). Software Vulkan draws nothing on Xvfb, so
   hide it to get OpenGL: in the `companion-linux` image, start `Xvfb :9`, then run
   `VK_ICD_FILENAMES=/none DISPLAY=:9 SWIFT_DEMO=main target/release/swift-companion` (built with
   `--features demo`) and `import -display :9 -window root shot.png`. Mac-only and Windows-only
   behaviour (menus, title bar, updates) still needs someone on that platform.

## Releasing

Releases go on the GitHub releases page and are always made with `scripts/release.sh`, from a
machine with Docker. **Don't add GitHub Actions workflows** for building or releasing.

1. Bump `version` in `Cargo.toml` (it also sets the Mac app and Windows file versions).
2. Add a `## <version>` section at the top of `CHANGELOG.md` describing the change for users.
3. Commit, push to `main`.
4. `MACOS_SDK=/path/to/MacOSX.sdk scripts/release.sh`

The script checks the tree is clean and pushed, builds macOS (both chips), Windows and Linux,
tags `v<version>` and creates the release with every file attached (.dmg, .zip, .exe, AppImage,
.deb, .rpm, .tar.gz) and marked as latest. The Linux build fails the release if the app doesn't
draw a window under Xvfb. If it fails before the tag is pushed, fix the cause and rerun. If it fails after, delete
the tag and draft release (`git push origin :refs/tags/v<version>`, `gh release delete`) and run
it again.

## Things to know

- The panel side (sign-in endpoints, live editing socket, completions) lives in the private
  panel repo. Don't change request or message formats here without the panel being changed too.
- `vendor/gpui_platform_apple` is patched (see `vendor/README.md`). If you update GPUI, redo the
  patch on the new version and rebuild `package/windows-shaders/` (README, Cross-compiling).
- The MCP server (`src/mcp.rs`, started with `--mcp`) is for AI apps. It is a thin wrapper over
  `api`, `live` and `console`, so add tools there rather than new panel requests.
- Settings (including the API key) live in the user's config folder; never log the key.
- AI suggestions stay off until the user turns them on. Keep it that way.

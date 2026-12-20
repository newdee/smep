# Release log — 0.1.22 (2026-12-20)

What is new since 0.1.21 (`phase25.md`):

- The window redesigned: a 46 px title bar with the seal, File / Edit / View, the document's folder and name with an unsaved dot, the outline button, Read / Write, a theme swatch, and on Windows its own window controls.
- Every menu is smep's own (`src/menu.rs`): icons and keys, switches that stay open, View's mode / layout / text width as segments, Theme and Effects as submenus with their value, the themes as tiles in a picker that stays open; the arrow keys move as laid out and along the bar.
- Tabs as cards with + and ×, the active one edged in the accent; many tabs scroll, the one shown kept in view.
- The outline's head and rows redrawn.
- A long folder or name shortens, the folder first; the window is at least 680 × 420.

Released after acceptance (rounds 10–12 of `phase25.md`), on the user's "继续发版".

- Commits `0cf4c3e` (the redesign), `68c3ece Release 0.1.22`, `19dc9f5` (round 12 logged). CI run 50587214654 for `0cf4c3e`: ubuntu 7 min, macos 22 min, windows 11 min. CI run 50589154901 for `19dc9f5`: ubuntu 6 min, macos 7 min, windows 11 min. All green.
- `cargo publish --dry-run --locked`: 37 files (one more: `src/menu.rs`), no warning. `cargo publish --locked`: 37 files, 1.8 MiB (626.3 KiB compressed), `Published smep v0.1.22`.
- Tag `v0.1.22` (annotated, `smep 0.1.22`, as `v0.1.21`) at `19dc9f5`. A lightweight tag was refused first ("no tag message?"): this repository's git configuration annotates tags. Release workflow run 50590318692, all four jobs green: linux 13.3 min, windows 13.1 min, macos 22.7 min, release 0.2 min. Published, not a draft. One watch of it ended on a network `EOF` from the GitHub API while the run went on; watched again to the end.
- The workflow's body was only the changelog link; the notes (New, Changed: 17 lines plus the link) were applied with `gh release edit v0.1.22 --notes-file` and read back identical.

| Artifact | Size | Against 0.1.21 |
|---|---|---|
| `smep-v0.1.22-macos-universal.zip` (the `.app`) | 50,651,848 bytes | −186,939 |
| `smep-v0.1.22-macos-universal.tar.gz` | 50,490,372 bytes | −186,986 |
| `smep-v0.1.22-x86_64-linux.tar.gz` | 33,199,449 bytes | −98,225 |
| `smep-v0.1.22-x86_64-windows.zip` | 28,188,585 bytes | −115,675 |

Slightly smaller on every platform although 27 icons were added. Inferred, not measured: gpui-kit's `PopupMenu`, `TabBar` and `Button` no longer linked in.

## Homebrew tap

Run 50592513240 (`workflow_dispatch`, 82 s) bumped the formula and the cask, tested both and pushed `f9a00a0 smep 0.1.22`.

```sh
brew upgrade --cask smep
brew upgrade smep
cargo install smep
```

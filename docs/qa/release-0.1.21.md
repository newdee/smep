# Release log — 0.1.21 (2026-12-20)

What is new since 0.1.20 (`phase24.md`):

- Six themes that dress the whole window (title bar, outline, editor, page): Aurora, Neon Dusk, Phosphor (monospace), Mist Glass, Ink, Blueprint. View, Theme (was Preview Theme) or the right-click menu.
- Effects, each on or off under View, Effects and saved in `[effects]`: fade between themes, glowing cursor, sliding line highlight, ink drops while typing, flash after a jump, outline marker following the section with a progress bar, pages rising into place, § beside headings, gradient accents and glow, translucent window (off by default). The system's reduced motion stops them.
- A PDF keeps its theme's type (Phosphor prints in monospace); every other theme's PDF is unchanged.
- gpui-kit 1.0 on Zed's gpui 0.3 from crates.io.
- Five crates the lockfile pinned at yanked versions moved to their next patch releases (async-executor 1.14.1, pin-project-lite 0.2.19, serde / serde_core / serde_derive 1.0.230); `cargo publish --dry-run` then warned of none.

Released after acceptance (rounds 8–10 of `phase24.md`), on the user's "继续发版".

- Commit `Release 0.1.21` (`7674a03`), then `b68d5f3` (the yanked crates). The release commit's CI run 50534398788 was cancelled by the newer push. CI run 50535066498 for `b68d5f3`, all three jobs green: ubuntu 14 m 34 s, macos 21 m 32 s, windows 25 m 24 s (cold caches after the lockfile change).
- `cargo publish --locked`: 36 files, 1.7 MiB (607.1 KiB compressed), `Published smep v0.1.21`.
- Tag `v0.1.21` at `b68d5f3` pushed; release workflow run 50537830855, all four jobs green: linux 13 m 17 s, windows 20 m 49 s, macos 30 m 16 s, release 17 s. Published, not a draft.
- The workflow's body was only the changelog link; the notes (New, Changed, Settings: 28 lines) were applied with `gh release edit v0.1.21 --notes-file` and read back identical.

| Artifact | Size |
|---|---|
| `smep-v0.1.21-macos-universal.zip` (the `.app`) | 50,838,787 bytes |
| `smep-v0.1.21-macos-universal.tar.gz` | 50,677,358 bytes |
| `smep-v0.1.21-x86_64-linux.tar.gz` | 33,297,674 bytes |
| `smep-v0.1.21-x86_64-windows.zip` | 28,304,260 bytes |

Larger than 0.1.20: macOS +3.3 MB, Linux +1.9 MB, Windows +1.5 MB (gpui 0.3 and the effects).

## Homebrew tap

Run 50541030538 (89 s) bumped the formula and the cask, tested both and pushed `9a9cff6 smep 0.1.21`.

```sh
brew upgrade --cask smep
brew upgrade smep
cargo install smep
```

# Flense

A fast, native SWF decompiler and ActionScript editor, written in Rust. Open a Flash file, see everything inside it, change what you want, and save it back or export it, including to FLA.

It does the job people use JPEXS for, in a native window with no Java to install.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/stage-dark.png">
  <img alt="A harbor scene open in Flense, with the library on the left, the stage in the middle, file properties on the right and the timeline below" src="docs/stage-light.png">
</picture>

## Features

**Look inside**
- The stage, frame by frame, with clickable layers and a timeline you can play
- Every shape, sprite, button, image, font, text, sound, video and data block
- The raw tags, with a hex view
- SWC libraries, encrypted AIR files and Flash save files (`.sol`), which open in their own editor

**Read the code**
- ActionScript 1, 2 and 3, as source or P-code
- Search one script or all of them, and Ctrl+click a name to jump to it
- Follows code that a protector has hidden outside the script, and untangles scrambled scripts

**Change it**
- Edit ActionScript or P-code and apply it without leaving the window
- Move, scale and rotate things on the stage
- Add or replace pictures, sounds, fonts, sprites, text fields, frames and classes
- Rename classes, rename unreadable names, remove what is not used
- Undo any of it

**Get it out**
- FLA and XFL projects, ActionScript, SVG, PNG, GIF, sprite sheets, TTF, MP3, WAV, FLV and XML
- Export a folder, edit the files in your own tools and bring the changed ones back in
- Play the current version in Ruffle, with unsaved changes, and read its trace output
- Find SWFs hidden inside other files or in the memory of a running program

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/code-dark.png">
  <img alt="An ActionScript 3 class open in the Flense editor" src="docs/code-light.png">
</picture>

## Install

Download the [latest build](https://github.com/x7/flense/releases/latest). Each one has the app and `flense-cli` in it.

- **Windows:** unpack the `windows` zip and run `flense.exe`.
- **macOS:** unpack the `macos` zip and move `Flense.app` to Applications. It runs on Apple silicon and Intel. The app isn't notarized, so macOS will ask you to allow it in Privacy & Security the first time.
- **Linux (x86-64):** install the `.deb`, or unpack the `.tar.gz` and run `flense`, or `install.sh` to add it to your app menu.

### From source

You need Rust 1.95 or newer.

```sh
git clone https://github.com/x7/flense
cd flense
cargo build --release
./target/release/flense file.swf
```

To build packages into `dist/`:

```sh
packaging/linux/build.sh     # .deb and .tar.gz
packaging/windows/build.sh   # .zip, needs mingw-w64 and the x86_64-pc-windows-gnu target
packaging/macos/bundle.sh    # .app, has to run on a Mac
```

Flense is developed and tested on Linux. The Windows build has only been run under Wine, and nobody has tried it on a Mac yet, so reports from either are welcome.

On Linux, sound playback uses `pw-play`, `paplay` or `aplay`.

## Shortcuts

| Key | Action |
| --- | --- |
| Ctrl+O | Open files |
| Ctrl+P | Go to a symbol, script or id |
| Ctrl+F | Find in this script |
| Ctrl+Shift+F | Find in all scripts |
| Ctrl+click | Jump to a definition |
| Ctrl+Enter | Apply the edited script |
| Alt+Left / Alt+Right | Back and forward |
| F5 | Run in Ruffle |
| Ctrl+S / Ctrl+Shift+S | Save / Save as |
| Ctrl+E | Export |
| Ctrl+Z / Ctrl+Shift+Z | Undo / Redo |

On a Mac, use Cmd instead of Ctrl. The light theme is in the View menu.

## Command line

`flense-cli` does the same work without a window:

```sh
flense-cli info file.swf
flense-cli scripts file.swf out/
flense-cli export file.swf out/ fla,images,sounds:wav
flense-cli unscramble file.swf clean.swf
flense-cli rename-class file.swf new.swf game.Player game.Hero
```

## Limits

- A few ActionScript 3 methods with unusual loops can only be edited as P-code.
- Screen Video 2 and H.264 video are not drawn.
- FLA export has not been checked in Adobe Animate.
- Text in fonts that are not embedded is drawn with the closest font on your computer.
- Reading another program's memory can be blocked by the system, for example by `ptrace_scope` on Linux.
- Encrypted files are saved without encryption.

## How it's built

- `core/` reads, decompiles, compiles, edits, draws and exports. It has no UI code and also provides `flense-cli`.
- `app/` is the egui interface on top of it.

SWF parsing comes from Ruffle's [`swf`](https://crates.io/crates/swf) crate.

```sh
cargo test --release
```

## License

[MIT](LICENSE). The bundled fonts, Public Sans and JetBrains Mono, are under the SIL Open Font License (see `app/assets/fonts`).

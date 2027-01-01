<p align="center">
  <img src="assets/icons/rodeo-256.png" width="128" alt="Rodeo icon">
</p>

<h1 align="center">Rodeo</h1>

A fork of [Rustudio](https://github.com/rustudio-org/rustudio), a native editor for Roblox places, with a crew of
agents built in. Say what you want, approve the plan, and a builder, a scripter and a tester work on it in their own
copy of your place. Nothing in your place changes until you say so, and one Ctrl+Z takes it back.

Independent open-source project, not made by Roblox or by the Rustudio team. Same license as Rustudio:
[GPL-3.0](LICENSE).

## Download (Windows)

1. Get `Rodeo-windows-x64.zip` from [Releases](https://github.com/04r/Rodeo/releases/latest) and extract it.
2. Open `Rodeo.exe`. Windows may warn about an unknown publisher, because the file isn't signed.
3. For the crew, install [Claude Code](https://claude.com/claude-code) and sign in to your own Claude account. The editor
   works without it.

If Windows says `MSVCP140.dll` or `VCRUNTIME140.dll` is missing, install Microsoft's
[Visual C++ runtime](https://aka.ms/vs/17/release/vc_redist.x64.exe). This is an early version: work on a copy of your
place. There are no Mac, Linux or phone downloads of Rodeo yet.

## The crew

Open it with **AI > Crew** or **Window > Crew**. It runs on your own [Claude Code](https://claude.com/claude-code):
install that and sign in first.

1. Write what you want and press **Make a plan**. The planner looks at a copy of your place and can't change anything.
2. Pick **Approve, ask before changes**, **Approve and accept edits**, or say what should be different and **Keep planning**.
3. The builder and the scripter work, then the tester plays the game. What the tester finds goes back to be fixed, twice at most.
4. You get a list of every change. **Add to my place** merges it as one undo step. Where you changed the same thing
   meanwhile, your version stays unless you choose the crew's.

The agents get tools for their copy of the place and nothing else: no shell, no files, no Roblox account. Three tasks can work at
the same time. Tasks end when you close the editor, and work you haven't added by then is gone. Live Team Create
sessions aren't supported yet.

**Your own MCP servers.** The **Tools** menu beside the text box lists the servers set up in Claude Code and the Claude
desktop app on your computer, Blender for example. All are off until you turn one on. The builder and the scripter can then
use it, and bring the models, pictures and sounds it makes into the place. Such a server works in your real program, not in
a copy, and can do whatever it allows, so turn on only what you trust. For Blender, open Blender with its MCP add-on first.
Imported models are saved with a local place file. Before you publish to Roblox, upload them under **Asset Manager > Local Assets**.

How it is built: `src/crew` and `crates/rustudio-core/src/merge.rs`.

## What this fork changes

- New: the crew board, the AI ribbon tab, the three-way place merge.
- Off: Rustudio's update check and its debug report server. Both are for Rustudio's own releases.
- Windows starts with Vulkan instead of DirectX 12, which compiles every shader again at each start. DirectX 12 is the
  fallback; **Settings > Graphics Mode > Direct3D11** starts with it.
- Name, window title and icon.

Everything below is Rustudio's own README.

---

<p align="center">
  <img src="assets/icons/rustudio-256.png" width="128" alt="rustudio icon">
</p>

<h1 align="center">rustudio</h1>

<p align="center">
  <a href="https://web.rustudio.org"><img src="https://img.shields.io/badge/Web-web.rustudio.org-26bdfd?logo=webassembly&logoColor=white" alt="Open Rustudio Web"></a>
  <a href="https://web.rustudio.org/mobile"><img src="https://img.shields.io/badge/Mobile-Android%20%26%20iOS-3DDC84?logo=android&logoColor=white" alt="Download Rustudio for Android and iOS"></a>
  <a href="https://discord.gg/pdVZpADpWr"><img src="https://img.shields.io/badge/Discord-join%20the%20server-5865F2?logo=discord&logoColor=white" alt="Join the rustudio Discord"></a>
  <a href="https://ko-fi.com/beebit"><img src="https://img.shields.io/badge/Ko--fi-support%20rustudio-FF5E5B?logo=ko-fi&logoColor=white" alt="Support rustudio on Ko-fi"></a>
</p>

**A native Linux, Windows, macOS, Android, iOS & Web Roblox Studio, written in Rust.** Open, edit and save
Roblox places, press Play and run them with real Luau, physics, characters
and GUIs, without Wine.

> **Official repository:** [github.com/rustudio-org/rustudio](https://github.com/rustudio-org/rustudio) is the only official source and release page for rustudio. Official mobile builds (Android & iOS) are also linked from [web.rustudio.org/mobile](https://web.rustudio.org/mobile), and the browser build runs at [web.rustudio.org](https://web.rustudio.org). Forks and redistributed builds must comply with the [GPL-3.0 license](LICENSE), preserve copyright attribution, and state any modifications.

![Editing a place in rustudio](docs/images/editor.png)

![Playing a test place in rustudio](docs/images/play-mode.png)

![The rustudio home screen](docs/images/home.png)

> This project is still early, so please please help!! Contributions are super welcome. Come hang out, ask for help or report bugs on the [Discord](https://discord.gg/pdVZpADpWr), or support development on [Ko-fi](https://ko-fi.com/beebit).

## Features

- **Editor:** Explorer, Properties, Output, Asset Manager, move/scale/rotate
  tools, native 2D `ScreenGui` editing gizmos, Animation Editor (with Split
  View), terrain brushes, pop-out panels, Command Palette, Auto-Recovery,
  undo/redo, cross-platform Roblox Studio clipboard interop, and Studio's menus
  and shortcuts.
- **Script Editor:** syntax highlighting, Roblox Studio Code Assist
  autocomplete (`Alt+\`), optional Vim mode, and a live Luau Bytecode &
  Native CodeGen inspector.
- **Mobile & Touch:** official native Android and iOS apps plus a touch-ready
  Web UI, with a dedicated Mobile UI, Virtual Cursor (Box & Full-Screen
  Trackpad modes), floating Virtual Keyboard, two-gizmo & pinch-to-scale touch
  editing, and USB/Bluetooth keyboard and mouse support.
- On Android and iOS, tap **Tab** next to **AI** to open Google. Tap the
  address bar to enter another HTTPS site or **Home** to return to Google.
  Switch to **Scripts** and back to **Tab** to continue on the same page.
  Website sign-in is separate from your Rustudio account.
- **Files & File Sync:** `.rbxl` / `.rbxlx` places, `.rbxm` / `.rbxmx` models,
  FBX/OBJ import, Rojo/Argon-style project folders (`File > Save as Project Folder…`),
  and live Rojo/Argon File Sync (including in Team Create sessions).
- **Export** — Select one or more objects and choose **File > Export Model and Assets (.zip)**.
  The ZIP contains `model.rbxm`, available media grouped by type, and a
  `manifest.json` mapping properties to files or download errors. The model keeps
  its original asset references. For individual files, right-click an instance
  in Explorer and open **Save / Export**. Media stays in its original format.
- **Play, Multi-Client & Server Authority:** Play / Run with separate server
  and client, **Server & Clients** local multi-client playtesting (`0–8`
  simulated players), **Server Authority** (60 Hz fixed simulation, client
  prediction, rollback, and instance stitching), Device Simulator, remotes,
  physics following Studio's solver, R15/R6 characters, sounds, tweens, 2D and
  3D GUIs, and teleports between places of the same experience.
- **Luau:** the real Luau VM with most of the engine API real games use
  ([what's missing](docs/ENGINE-GAPS.md)).
- **Rendering:** wgpu (Vulkan, Metal, DX12, OpenGL/GLES, WebGPU/WebGL2), with
  lighting, cached local-light shadows, sky, atmosphere, Fire/Smoke/particles,
  materials, meshes, and terrain tuned against Studio. ReShade FX effects run
  over the 3D view in Edit and Play (Window > 3D > ReShade Effects; bring your
  own `.fx` files; desktop with Vulkan, Metal or DX12).
- **Plugins, Addons & Toolbox:** Studio plugins run in the editor (local or
  from the Creator Store, with two-way Roblox cloud plugin sync and Web
  support), a built-in [Addons & Themes](docs/EDITOR-THEMES.md) system (Studio Dark/Light, Catppuccin
  Mocha, One Dark, Rosé Pine, Monokai, High Contrast, Retro 2013, Modern &
  Classic Studio Icon packs, Modern Color Picker, and custom Luau/declarative
  addons), and Toolbox search for the Creator Store and your inventory.
- **Roblox account & Team Create:** open, save and publish places (including
  sub-places), load assets and avatars, use DataStores, and join live Team
  Create with two-way 3D comments (`AnnotationsService`, `C`).
- **AI Assistant & MCP server:** built-in AI Assistant (Roblox Studio Assistant
  and BYOK providers) that loads your own skills from
  `rustudio/skills/<name>/SKILL.md` in your local data folder (on Linux
  `~/.local/share`) the way Studio's Assistant does (turn each on or off, or
  open the folder, from the Assistant's ⋯ menu), plus an MCP server so
  external AI agents can read and edit an open place, run Luau, inspect
  bytecode, capture profiles, upload assets, press Play and send input
  (`rustudio mcp`).
- **Profiler:** MicroProfiler window (`Ctrl+F6`), Pixel Path Inspector (GPU
  passes, 3D ray stack, and 2D GUI inspection), and command-line captures
  ([docs/PROFILING.md](docs/PROFILING.md)).

## Install

Download the latest build from the
[releases page](https://github.com/rustudio-org/rustudio/releases) (or
[web.rustudio.org/mobile](https://web.rustudio.org/mobile) for Android & iOS):

- **Linux (x86_64 & ARM64):** extract the archive for your architecture and run `./install.sh`. It installs
  into `~/.local` and adds rustudio to your app launcher. Run it again from a
  newer archive to upgrade; `./install.sh --uninstall` removes it.
- **Windows (x64):** extract the ZIP and double-click `install.cmd` (no admin
  rights needed), or run `rustudio.exe` directly as a portable copy.
  `uninstall.cmd` in the install folder removes it.
- **macOS 11+ (Apple Silicon and Intel):** unzip, move `rustudio.app` to
  Applications, and the first time right-click it > **Open** (ad-hoc signed,
  not notarized).
- **Android (9+):** download the APK from
  [web.rustudio.org/mobile](https://web.rustudio.org/mobile) or GitHub Releases
  — `rustudio-*-arm64-v8a.apk` for most 64-bit phones and tablets
  (`armeabi-v7a` for 32-bit ARM devices, `x86_64` for emulators/Chromebooks).
  Future updates install in-app.
- **iOS / iPadOS (16+):** download `rustudio-*-ios.ipa` (ad-hoc signed, no JIT
  required) from [web.rustudio.org/mobile](https://web.rustudio.org/mobile) or
  GitHub Releases and sideload it with SideStore, AltStore, Sideloadly, KSign,
  or Feather.
- **Web (desktop & mobile browsers):** try it at
  [web.rustudio.org](https://web.rustudio.org), or download `rustudio-web.tar.gz`
  and run `./start.sh` to self-host ([docs/WEB.md](docs/WEB.md)).

Uninstalling keeps your projects, settings, sign-in and downloaded content.
Downloaded desktop and Android builds check for updates on start (verified
against SHA-256 checksums); set `RUSTUDIO_NO_UPDATE_CHECK=1` to turn that off.

### Build from source

You need Rust 1.95 or newer and a GPU with Vulkan or OpenGL (Metal on macOS).
On Debian/Ubuntu, install `pkg-config`, `libasound2-dev`, and `libudev-dev`.

```sh
git clone https://github.com/rustudio-org/rustudio
cd rustudio
cargo build --release
./target/release/rustudio --demo # sample scene
./target/release/rustudio my_place.rbxl # open a place
```

- **Linux:** `./install.sh` builds and installs for your user (`--no-build`
  installs an existing `target/release/rustudio`; `--help` for more).
- **macOS:** `tools/macos/bundle.sh` builds `rustudio.app` (`--universal` for
  Apple Silicon + Intel).
- **Android:** `tools/android/build-apk.sh` builds a signed APK using Android
  SDK 35, NDK 27, and JDK 17 (no Gradle required; supports `--arm64`,
  `--arm32`, `--x86_64`, `--universal`).
- **iOS:** `tools/ios/bundle.sh` builds `rustudio-*-ios.ipa` on macOS with
  Xcode and XcodeGen (`--sim` for the iOS Simulator).
- **Web:** see [docs/WEB.md](docs/WEB.md) (`wasi-sdk` + `trunk`).
- **Standalone player:** not included in release downloads; build it with
  `cargo build -p rustudio-player`.

### Studio content

On first launch rustudio downloads Roblox Studio's built-in content (default
characters, player scripts, fonts, textures, sounds; about 60 MB) from
Roblox's CDN. Run `rustudio --install-studio-content` to fetch or update it
ahead of time. If you already have Studio installed (e.g. through
[Vinegar](https://vinegarhq.org), or `RobloxStudio.app` on a Mac), rustudio
can use that instead:

```sh
export RUSTUDIO_STUDIO_DIR=~/.var/app/org.vinegarhq.Vinegar/data/vinegar/versions/version-XXXX
```

## Platforms

| Platform | Status |
|---|---|
| Linux x86_64 (Wayland or X11) | Supported |
| Linux ARM64 (Wayland or X11) | Supported (CI-built & packaged) |
| Windows x86_64 (MSVC) | Supported (tested on Windows 11) |
| macOS 11+ (Apple Silicon and Intel) | Supported (universal `.app`, tested on Apple Silicon) |
| Android 9+ (ARM64, ARM32, x86_64) | Supported (native APK via [Releases](https://github.com/rustudio-org/rustudio/releases) & [web.rustudio.org/mobile](https://web.rustudio.org/mobile), in-app updates) |
| iOS / iPadOS 16+ | Supported (sideloadable `.ipa`, CI-built, no JIT required) |
| Web (WASM — WebGPU / WebGL2) | Supported ([web.rustudio.org](https://web.rustudio.org) & self-hosted; desktop + mobile browsers) |

CI builds and tests on Linux (x86_64 and ARM64), Windows, macOS (Apple Silicon and Intel), iOS, Android, and Web (`wasm32`).

- **Windows:** data and caches live in `%LOCALAPPDATA%\rustudio`, settings
  in `%APPDATA%\rustudio`. Video playback is off. Requires the Microsoft
  Visual C++ 2015–2022 Redistributable (x64) if not already installed.
- **macOS:** data and settings live in `~/Library/Application Support/rustudio`,
  caches in `~/Library/Caches/rustudio`. Shortcuts follow Studio for Mac.
  Video playback needs `brew install libvpx opus`.
- **Android:** supports Vulkan and OpenGL ES 3, in-app APK updates, SAF file
  saving, and hardware USB/Bluetooth keyboards and mice. To keep the pointer
  inside the editor, enable **Studio Settings → rustudio → Interface → Keep
  mouse in app**. Touch the screen to release the pointer and move the mouse
  to capture it again. **Ctrl+R** rotates a selection or turns a part during
  a free drag. **Ctrl+T** tilts it.
- **iOS / iPadOS:** sideloadable universal `.ipa` with Files/Share Sheet
  import, hardware keyboard support, and background Team Create keepalive.

## Signing in

Everything above works signed out. To open your own places or private
assets, use the account button at the top right and choose **Sign in with
your browser**, or paste your `.ROBLOSECURITY` cookie. On desktop, rustudio
keeps the session in your system keyring (the Keychain on macOS); on hosted
[web.rustudio.org](https://web.rustudio.org), sign in with `.ROBLOSECURITY`
(stored locally in browser storage). See [docs/AUTH.md](docs/AUTH.md) and
[docs/WEB.md](docs/WEB.md).

## Docs

- [WEB.md](docs/WEB.md): browser build (WASM), self-hosting, and `web.rustudio.org` architecture
- [DEVELOPING.md](docs/DEVELOPING.md): workspace layout, command-line options and tests
- [AUTH.md](docs/AUTH.md): Roblox sign-in, session storage, and publishing
- [ENGINE-GAPS.md](docs/ENGINE-GAPS.md): engine API that's still missing
- [TEAMCREATE.md](docs/TEAMCREATE.md): Team Create
- [PROFILING.md](docs/PROFILING.md): profiler captures and the CLI that reads them
- [MATERIALS.md](docs/MATERIALS.md): where material textures come from
- [STUDIO-PANELS.md](docs/STUDIO-PANELS.md): panels and pop-out windows
- [UI-PARITY.md](docs/UI-PARITY.md): how the UI was matched to Studio

## Not affiliated with Roblox

rustudio is an independent project. It is not made, endorsed or supported
by Roblox Corporation. "Roblox" and "Roblox Studio" are trademarks of Roblox
Corporation.

This repository doesn't redistribute Roblox Studio or its content. Studio's
built-in content is downloaded from Roblox's own CDN onto your machine on
first launch.

## License

Licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
Forks and derivative works must remain under GPL-3.0, preserve copyright and
license notices, and clearly state any changes made. Vendored crates in
`vendor/` keep their own licences.

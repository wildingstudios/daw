# Build, test and release

[Building](#building) · [Running](#running) · [Demo preview](#refresh-the-demo-preview) · [Measuring](#measuring) · [Tests](#tests) · [The built-in effects as plugins](#the-built-in-effects-as-plugins) · [Releases](#releases)

## Building

Start with Git, Rust and the platform dependencies below. Check the minimum Rust version in `Cargo.toml`. Clone just the latest commit for a quick build. If you need the full history later, run `git fetch --unshallow`.

```sh
git clone --depth 1 https://github.com/wildingstudios/daw.git
cd daw
cargo install cargo-vcpkg   # once per machine (the Nix flake includes it)
cargo ffmpeg                # once per checkout, and again after cargo clean
cargo build --locked -p daw
```

The first FFmpeg build compiles the codecs in `target/vcpkg`. Subsequent builds can reuse vcpkg's binary cache. If Cargo reports `FFmpeg not found`, run `cargo ffmpeg` again. The vcpkg revision is pinned in `crates/daw/Cargo.toml` and the FFmpeg features are listed in `crates/daw-media/Cargo.toml`.

### Windows

For Windows x64 builds, install the Visual Studio x86 and x64 C++ tools and run `rustup target add i686-pc-windows-msvc` once. Cargo embeds the 32-bit plugin host in `daw.exe`. When a 32-bit plugin needs it, DAW extracts the matching worker under `%LOCALAPPDATA%\daw\workers`. No separate installer is needed.

Install LLVM for libclang. On Windows x64, `cargo ffmpeg` includes the ASIO SDK headers. Cargo sets `CPAL_ASIO_DIR` in `.cargo/config.toml`.

If vcpkg bootstrap fails because Windows cannot find `bootstrap-vcpkg.bat`, check whether `NoDefaultCurrentDirectoryInExePath` is set. In a trusted checkout, run the following in Git Bash to unset it for one command.

```
env -u NoDefaultCurrentDirectoryInExePath cargo ffmpeg
```

### macOS and Linux

On Linux and Apple Silicon Macs, follow the [NixOS and Nix guide](NIXOS.md) to enter the pinned development shell, build FFmpeg and run daw. The shell includes Rust and `cargo-vcpkg`.

Without Nix you install them yourself. You need Git, a C and C++ compiler, `make`, CMake, Ninja, autotools, `nasm`, `pkg-config` and libclang:

- macOS: the Xcode command line tools, then `brew install nasm pkgconf cmake ninja autoconf autoconf-archive automake libtool llvm`
- Debian and Ubuntu: `sudo apt install build-essential git curl zip unzip tar nasm pkg-config cmake ninja-build autoconf autoconf-archive automake libtool libclang-dev libasound2-dev libjack-jackd2-dev libwayland-dev libxkbcommon-dev`

Linux builds need the JACK headers but load libjack only when it's there, so JACK (or PipeWire's JACK layer) isn't needed to run. macOS uses CoreAudio.

### Universal macOS build

On an Intel Mac or Apple silicon Mac with the macOS tools above, install both Rust targets and build the static codecs for each architecture. Repeat the `cargo ffmpeg` commands after `cargo clean`.

```sh
rustup target add x86_64-apple-darwin aarch64-apple-darwin
export MACOSX_DEPLOYMENT_TARGET=12.0
cargo ffmpeg --target x86_64-apple-darwin
cargo ffmpeg --target aarch64-apple-darwin
bash packaging/macos/build-universal.sh
```

The [build script](../packaging/macos/build-universal.sh) uses `lipo` to combine and verify both architectures in `target/macos-universal/release/daw` and `target/macos-universal/release/libdaw_plugins.dylib`. These are the inputs to packaging. An Intel Mac can build both slices and run the Intel slice. Test the arm64 slice on Apple silicon.

## Running

```
cargo run                                 # open the app (daw is the default member)
cargo run -p daw                          # same, explicitly
cargo run -p daw -- song.daw              # open a project
cargo run -p daw -- song.rpp              # open an RPP project
cargo run -p daw -- render song.daw out.wav --rate 48000 --format 24
cargo run -p daw -- render song.daw out.mp4
```

The `render` command runs without a window or audio device. Choose `.mp4`, `.mov`, `.mkv`, `.avi` or `.webm` for video with audio, or `.gif` for silent animation. Video uses the dimensions and frame rate from imported RPP render settings or defaults to 1920 × 1080 at 30 fps.

## Refresh the demo preview

From the repository root, follow the [build setup](#building). Install the FFmpeg command-line tool with libmp3lame support. Use a lossless intermediate and encode once at the highest VBR quality.

```sh
cargo run --locked -p daw -- render demo/daw.daw target/demo.wav --rate 48000 --format 24
ffmpeg -y -i target/demo.wav -af volume=-1dB -map_metadata -1 -c:a libmp3lame -q:a 0 -compression_level 0 -metadata title=daw demo/daw.mp3
ffmpeg -hide_banner -i demo/daw.mp3 -af ebur128=peak=true -f null -
```

The 1 dB trim leaves room for peaks introduced by MP3 encoding. Check the decoded peak and adjust the trim if necessary. Listen through the last delay tail before committing the preview.

## Measuring

See [AGENTS.md](../AGENTS.md) for the benchmark matrix and comparison procedure. Compare audio hashes, missed deadlines, processing and edit times, offline speed and memory together. Render speed is audio duration divided by render time, excluding launch and file output.

```
cargo run -p daw --profile release-fast -- bench                   # a synthetic session
cargo run -p daw --profile release-fast -- bench song.daw --json out.json
cargo build -p daw --profile release-fast --features profile
```

The `bench` command compares audio processing time with the budget for each buffer. It also reports graph construction time, effect costs, offline render speed and a sample hash. Use `--dry` to measure simple summing or set `DAW_THREADS=1` for a single-thread comparison. To measure UI performance, build with the `profile` feature and pass `--frames 60` with a snapshot. Set `RUNE_FRAME_LOG` to a JSONL file for per-phase timings.

The recording stability test simulates playback, recording, edits and saves. The optional Windows test requires an idle ASIO interface. Replace the device name and buffer size with values supported by the driver.

```powershell
cargo test --profile release-fast --locked -p daw-engine --lib sustained_recording_and_edits -- --ignored
# Optional on Windows with an idle ASIO interface. Use its registered name.
$env:DAW_ASIO_DEVICE = "<registered ASIO driver name>"
$env:DAW_ASIO_FRAMES = "64"
cargo test --profile release-fast --locked -p daw-engine --lib asio_silent_edit_stress -- --ignored --nocapture
```

The ASIO test plays silence with input disabled at the current sample rate. It fails if the hardware supplies a different callback size. Some devices require choosing a buffer size in the driver's own control panel.

## Tests

```
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

## The built-in effects as plugins

The `daw-plugins` crate exports the built-in audio effects, including Tuner, through a single CLAP library and a single VST3 bundle. Both formats use the same Rust catalog and audio processors as DAW. Visual Sampler and Video FX use a separate video catalogue in the DAW. Integration tests load the plugins in DAW and compare their output with the corresponding built-ins.

Enable **External sidechain** on effects that need a separate key signal. Amp and Cab load your own models and impulse responses. The app provides additional features such as EQ matching, presets and modulation. Plugin exports support CLAP and VST3 only.

## Releases

The [Release workflow](../.github/workflows/release.yml) builds the app and plugins for every pull request and for branch pushes that change source, packaging or build inputs. Pull requests also run Clippy and tests. Only builds from `main` publish a [GitHub release](https://github.com/wildingstudios/daw/releases), after every platform succeeds. Other builds are available as workflow artefacts. Review the [distribution notes](LICENSING.md) before merging to `main`.

The version takes its major and minor numbers from `[workspace.package]` in the root `Cargo.toml`. The patch number is the Release workflow run number. For example, run 42 with workspace version `0.1.0` builds version `0.1.42` and publishes tag `v0.1.42` on `main`. Run numbers can skip between releases. Rerunning a job keeps the same version.

To publish manually, run `gh workflow run release.yml --ref main -f package=release`. In a private repository, choose `private-alpha` in Actions to build only a portable Windows ZIP and SHA-256 checksum without publishing.

| Platform | File | Made by |
| --- | --- | --- |
| Windows x64 and arm64 | `daw.exe` itself, with its icon built in; run it from anywhere | Windows signing step |
| macOS 12 or later, Intel and Apple silicon | Open `daw-v<version>-macos-universal.dmg` and drag `daw.app` onto the **Applications** shortcut. | macOS bundle step |
| Linux x64 and arm64 | `.AppImage` carrying the libraries a distribution may lack, with its menu entry and icon on the file | Linux packaging step using linuxdeploy |
| Every platform | `daw-plugins-…zip` holding `daw.vst3` and `daw.clap`, each with the built-in audio effects, and where to put them | Plugin archive step |

The release workflow builds [universal binaries](#universal-macos-build) on an Intel Mac. It mounts the disk image and extracts `daw-plugins-v<version>-macos-universal.zip` to check both architectures and the signatures of the app and both plugins. The macOS pull request tests run on Apple silicon.

The `.daw` file type, menu entry and icon are registered by the app itself (Preferences > General > Open .daw files with this app), so none of them need an installer; from an AppImage it registers the `.AppImage` file, not its temporary mount.

Release builds from `main` use these repository secrets when configured. Other builds and builds without certificates use ad hoc signing on macOS and remain unsigned on Windows.

| Secret | What |
| --- | --- |
| `WINDOWS_CERTIFICATE`, `WINDOWS_CERTIFICATE_PASSWORD` | A code signing `.pfx`, base64, and its password; signs `daw.exe` and the plugins |
| `MACOS_CERTIFICATE`, `MACOS_CERTIFICATE_PASSWORD`, `MACOS_SIGNING_IDENTITY` | A Developer ID Application `.p12`, base64, its password, and the identity name to sign with, under the hardened runtime |
| `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` | An Apple ID, team and app specific password; with these the `.dmg` and the plugins are notarized and stapled |

The app bundle's identifier is `io.github.daw`, in `packaging/macos/Info.plist`.

[All guides](README.md)

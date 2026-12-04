# Starfield Session Snapshot

A lightweight, cross-platform, mod-organizer-agnostic desktop utility that automatically captures compact, deduplicated Starfield troubleshooting snapshots every time you exit the game—including clean exits, `Alt+F4`, console `qqq`, and crashes to desktop (CTDs).

## Features

- **Cross-Platform & Zero Runtime Dependencies:** Single native Rust executable for Windows, Linux/SteamOS (Steam Deck / Proton), and macOS (CrossOver / Whisky).
- **Mod Organizer Agnostic:** Works with **Mod Organizer 2** (reconstructs your virtual `Data` layer from `ModOrganizer.ini`, `modlist.txt`, profile INIs/plugins, and `overwrite/` even after USVFS unmounts), **Vortex**, and **Direct / Creations / Xbox Game Pass** installs.
- **Persistent System Tray & Lightweight GUI:** Runs silently in the background with one-click **Bundle Latest Session (.zip)**, **Collect Snapshot Now**, and a 4-tab settings & session manager.
- **Deduplicated Runtime Telemetry:**
  - Freshness-guarded Papyrus digest (`[Papyrus] bEnableLogging=1` check, stack-frame script attribution, VM freeze/thaw counts, stack-dump tallies).
  - Hash-fingerprinted environment snapshots (`env_snapshots/`) and UTC-normalized `env_diff.json` tracking plugin, SFSE DLL version, config, and loose file changes.
  - `StarfieldEngineFixes.ini` crash log discovery with automatic filtering of benign `CrashHandler installed`-only `_crash.log` files.
- **Tool-Agnostic Media Helper:** Automatically associates screenshots and clips captured during your session from Steam, Xbox Game Bar, NVIDIA ShadowPlay, AMD ReLive, OBS, ShareX, or any custom folder—no extra software required (optional FFmpeg slicing if already installed).
- **Built-In Storage Management:** Automatic archiving (`archive/*.zip`), age/count/disk-cap cleanup, session pinning, and orphan environment-snapshot garbage collection.
- **Privacy & Share-Safe Bundling:** Always redacts API keys/tokens; local snapshots retain full paths by default (with an optional scrub toggle), while one-click shareable `.zip` bundles scrub OS username paths (`<USER>`) by default for safe Discord/Nexus sharing.

## Quick Start

1. Download the release archive for your OS from **GitHub Releases** (or Nexus Mods) and extract `sf-snapshot`.
2. Launch `sf-snapshot`. It auto-detects your Starfield install, Mod Organizer, and capture folders.
3. Review or adjust paths in **Setup & Paths**, optionally enable **Start automatically on OS login**, and close the window to keep it running quietly in the system tray.
4. Play Starfield normally. When you exit, a compact snapshot appears in your Snapshots folder—click the tray icon and choose **Bundle Latest Session (.zip)** whenever you want to share a session for troubleshooting.

## Headless CLI & Steam Deck Launch Wrapper

```bash
# Auto-detect paths and create config.toml
sf-snapshot --init

# Collect a snapshot immediately
sf-snapshot --collect --force

# Export a privacy-scrubbed .zip of your latest session
sf-snapshot --zip-latest

# Steam Launch Options (zero background daemon — runs right after Starfield exits)
/path/to/sf-snapshot --wrap -- %command%
```

## Security & Antivirus Transparency

Unsigned newly built executables are sometimes flagged by heuristic antivirus scanners on Nexus Mods. To keep every release verifiable:
- Release binaries are compiled strictly in public **GitHub Actions** workflows (never packed with UPX or obfuscated).
- Every release ships with `SHA256SUMS.txt` and GitHub build provenance attestations.
- The app never spawns hidden PowerShell or `cmd.exe` shells; Windows login autostart uses the standard per-user `HKCU\...\Run` registry key.

## Building from Source

```bash
# Linux (Debian/Ubuntu) GUI/tray build dependencies:
sudo apt-get install -y pkg-config libgtk-3-dev libayatana-appindicator3-dev libxdo-dev

cargo test --workspace
cargo build --release
```

## License

MIT — see [LICENSE](LICENSE).

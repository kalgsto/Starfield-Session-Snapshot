# Changelog

All notable changes to Starfield Session Snapshot are documented in this file.

## [v0.1.1] - 2026-12-05

### Added
- **Browse...** file picker button next to **Optional Companion Processes** in **Setup & Paths** so users can select an `.exe` directly without typing paths or process names manually.

### Fixed
- Companion process detection now normalizes full file paths (e.g., `C:\...\Helper.exe`) to executable names automatically so both browsed/pasted paths and bare process names match running processes reliably.

## [v0.1.0] - 2026-12-04

### Added
- Cross-platform Rust core (`sf-snapshot-core`) supporting Windows, Linux/SteamOS (Proton), and macOS (Wine/CrossOver).
- Auto-discovery for Steam (`libraryfolders.vdf`), Xbox Game Pass, Proton prefixes (`1716740`), Mod Organizer 2 (including USVFS virtual layer reconstruction after game exit), Vortex, and direct installs.
- Pure-Rust PE `FileVersion` / `ProductVersion` reader for `Starfield.exe` and SFSE DLLs across all operating systems.
- Freshness-guarded Papyrus log deduplicator (`[HH:MM:SS]` and `[MM/DD/YYYY - HH:MM:SSAM/PM]`, stack-frame attribution, VM freeze/thaw counts, stack-dump tallies).
- Hash-fingerprinted environment snapshots (`env_snapshots/`) and UTC-normalized `env_diff.json`.
- `StarfieldEngineFixes.ini` crash log discovery with benign `CrashHandler installed`-only `_crash.log` filtering.
- Tool-agnostic media helper matching screenshots and clips by session timestamp window, with optional FFmpeg clip slicing and manual GUI attachment.
- Persistent system-tray icon and lightweight `egui` GUI (Sessions, Setup & Paths, Media Helper, Storage & Privacy).
- Three-tier retention manager (active count/age, auto-archive to `archive/*.zip`, auto-delete by count/age/disk cap, Pin protection, orphan snapshot GC).
- Always-on secret/token redaction, opt-in local snapshot username scrubbing, and default-on username scrubbing for shareable `.zip` bundles.
- Headless CLI (`--collect`, `--zip-latest`, `--init`, `--watch`, `--wrap -- %command%`) and native OS autostart registration.

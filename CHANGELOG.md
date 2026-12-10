# Changelog

All notable changes to Starfield Session Snapshot are documented in this file.

## [v0.2.0] - 2026-12-10

### Added
- **Widened SFSE & Mod Log Capture (`sf-snapshot-core`):** Added SFSE loader error extraction, recursive `Data\SFSE\Plugins` log collection, game-root and generic mod logs, Papyrus user logs, console history, `256 KB` log tail capping, `jsonl`/`csv` bundle inclusion, and `sfse_loader.log` mtime session anchoring with 7 new unit tests.
- **Sessions Quick-Filter & Shortcuts:** Added 1-click filter chips (`All`, `Pinned`, `Crashes`, `ZIP`), live mono summary strip, `Ctrl+F` filter focus shortcut, and offline `egui-wgpu` headless screenshot audit harness (`ui_audit.rs`).

### Fixed
- **Desktop UI/UX Polish (`sf-snapshot`):** Replaced missing-glyph status dots with vector-painted `draw_status_dot` indicators, fixed `720x540` top-bar and session-card badge/MB overlaps with fixed `76px` tabular columns and height-bounded RTL rows, expanded crushed `Setup & Paths` inputs to full card width, locked opaque modal surfaces with `alpha=178` scrims and safe `Cancel` focus in `DeleteConfirmState`, and cleared 18 pre-existing clippy warnings.
## [v0.1.2] - 2026-12-05

### Added
- Contextual tooltips across all tabs, toolbar buttons, settings, disabled controls, and modals (with keyboard shortcut hints and full-path hover previews).
- Custom Starfield-inspired space-navy dark theme (`egui::Visuals`) with clear surface elevation, cyan primary actions, amber warnings, and subtle danger styling.
- Destructive **Delete Session Permanently?** confirmation modal with dimmed backdrop and `Escape` dismissal across all modals.
- In-app **Pause / Resume** watcher toggle, colored status indicator dot, **Open Folder** button, and live session filter box on the **Sessions** tab.
- **Extra Custom Redaction Terms** list display with per-term removal and `Enter`-to-submit support (also added to **Optional Companion Processes**).
- Per-path **Reset to Auto (`×`)** buttons in **Setup & Paths** and keyboard shortcuts (`Ctrl+1..4`, `Ctrl+Shift+C`, `Ctrl+E`, `Ctrl+O`, `Ctrl+P`, `Ctrl+R`/`F5`, `Esc`).

### Fixed
- Removed the obsolete **Include media in ZIP** checkbox on the **Sessions** tab (replaced by the safe unchecked-by-default export media picker) and persisted the **Scrub OS username paths in ZIP** toggle to `config.toml`.
- Aligned all settings forms in **Setup & Paths**, **Media Helper**, and **Storage & Privacy** using `egui::Grid` and wrapped every tab in `ScrollArea::vertical()` so nothing clips at smaller window heights.
- Unified top-bar **Collect Now** with the tray collection popup and disabled it while a collection is running to prevent overlapping runs.
- Upgraded the **Sessions** empty state into a centered callout card and disabled **Bundle Latest (.zip)** when no active sessions exist.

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

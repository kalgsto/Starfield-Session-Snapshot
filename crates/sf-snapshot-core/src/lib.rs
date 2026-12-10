pub mod bundle;
pub mod collector;
pub mod config;
pub mod discovery;
pub mod env_snapshot;
pub mod ini;
pub mod media;
pub mod mod_organizer;
pub mod papyrus;
pub mod pe_version;
pub mod redact;
pub mod retention;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use config::{AppConfig, ModManagerKind, PrivacyConfig};
    use std::collections::BTreeSet;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_secret_and_username_redaction() {
        let raw = "api_key = sk-1234567890abcdefghij1234\nPath: C:\\Users\\Alice\\Documents\\My Games\\Starfield";
        let default_priv = PrivacyConfig::default();
        assert!(!default_priv.scrub_usernames); // local snapshots retain paths by default
        assert!(config::ExportConfig::default().zip_scrub_usernames_default); // ZIP bundles scrub by default
        let res = redact::redact_text(raw, &default_priv);
        assert!(res.redacted);
        assert!(res.text.contains("<REDACTED>"));
        assert!(res.text.contains("Alice"));

        let scrub_priv = PrivacyConfig {
            scrub_usernames: true,
            extra_redact_terms: vec![],
        };
        let res2 = redact::redact_text(raw, &scrub_priv);
        assert!(res2.text.contains("<REDACTED>"));
        assert!(res2.text.contains("C:\\Users\\<USER>\\Documents"));
        assert!(!res2.text.contains("Alice"));
    }

    #[test]
    fn test_papyrus_digest_dual_timestamps_and_stack_dumps() {
        let log = "\
[12/01/2026 - 08:15:01PM] VM is freezing...
[12/01/2026 - 08:15:02PM] VM is thawing...
[08:15:03] error: Cannot call Foo() on a None object, aborting function call
stack:
    [ (00012345)].MyMod:CoolScript.DoStuff() - \"MyMod:CoolScript.psc\" Line 42
[08:15:04] error: Cannot call Foo() on a None object, aborting function call
stack:
    [ (00099999)].MyMod:CoolScript.DoStuff() - \"MyMod:CoolScript.psc\" Line 42
[08:15:05] Dumping stack 123:
    Frame 0: [ (00012345)].GlowTracker.OnKill()
";
        let d = papyrus::build_papyrus_digest_from_str(log, log.len() as u64, &PrivacyConfig::default());
        assert_eq!(d.vm_freeze_count, 1);
        assert_eq!(d.vm_thaw_count, 1);
        assert_eq!(d.error_count, 2);
        assert_eq!(d.unique_signatures, 1);
        assert_eq!(d.top_signatures[0].count, 2);
        assert_eq!(d.top_signatures[0].top_frame, "MyMod:CoolScript.DoStuff()");
        assert_eq!(d.stack_dump_count, 1);
        assert_eq!(d.stack_dump_top_scripts[0].frame, "GlowTracker.OnKill");
    }

    #[test]
    fn test_mo2_virtual_layer_and_end_to_end_collect_and_zip() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let mo2_root = tmp.path().join("MO2");
        let out_root = tmp.path().join("Out");
        let media_dir = tmp.path().join("Captures");

        fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
        fs::create_dir_all(docs_root.join("Logs/Script")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();
        fs::create_dir_all(mo2_root.join("mods/ModA/SFSE/Plugins")).unwrap();
        fs::create_dir_all(mo2_root.join("profiles/Default")).unwrap();
        fs::create_dir_all(mo2_root.join("overwrite")).unwrap();
        fs::create_dir_all(&media_dir).unwrap();

        fs::write(
            mo2_root.join("ModOrganizer.ini"),
            "[General]\nselected_profile=@ByteArray(Default)\n",
        )
        .unwrap();
        fs::write(mo2_root.join("profiles/Default/modlist.txt"), "+ModA\n-DisabledMod\n").unwrap();
        fs::write(mo2_root.join("profiles/Default/plugins.txt"), "*ModA.esm\n").unwrap();
        fs::write(mo2_root.join("mods/ModA/ModA.esm"), b"TES4").unwrap();
        fs::write(
            mo2_root.join("profiles/Default/starfieldcustom.ini"),
            "[Papyrus]\nbEnableLogging=1\n",
        )
        .unwrap();
        fs::write(
            docs_root.join("Logs/Script/Papyrus.0.log"),
            "[10:00:01] warning: Test warning in MyScript.psc\n",
        )
        .unwrap();
        // Benign _crash.log should be ignored, real crash log should be captured
        fs::write(
            game_root.join("Data/SFSE/Plugins/_crash.log"),
            "CrashHandler installed\n",
        )
        .unwrap();
        fs::write(
            game_root.join("Data/SFSE/Plugins/crash-2026-12-04.log"),
            "Unhandled exception at 0x14000000\n",
        )
        .unwrap();
        fs::write(media_dir.join("Starfield_shot.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        let mut cfg = AppConfig::default();
        cfg.paths.game_root = Some(game_root);
        cfg.paths.docs_root = Some(docs_root);
        cfg.paths.output_root = Some(out_root.clone());
        cfg.mod_manager.kind = ModManagerKind::Mo2;
        cfg.mod_manager.mo2_instance_dir = Some(mo2_root);
        cfg.watcher.settle_seconds = 0;
        cfg.watcher.max_wait_seconds = 0;
        cfg.media.auto_detect_dirs = false;
        cfg.media.watch_dirs = vec![media_dir];
        cfg.export.auto_zip_on_exit = true;

        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        assert!(!outcome.skipped);
        assert_eq!(outcome.crash_count, 1); // benign _crash.log filtered!
        assert_eq!(outcome.media_count, 1);
        assert!(outcome.auto_zip_path.as_ref().is_some_and(|p| p.exists()));

        let sessions = retention::list_sessions(&out_root, &BTreeSet::new());
        assert_eq!(sessions.len(), 1);
    }

    #[test]
    fn test_retention_archives_and_respects_pins() {
        let tmp = tempdir().unwrap();
        let out_root = tmp.path();
        for sid in [
            "session_2026-01-01_100000",
            "session_2026-01-02_100000",
            "session_2026-01-03_100000",
        ] {
            let sdir = out_root.join("sessions").join(sid);
            fs::create_dir_all(&sdir).unwrap();
            fs::write(sdir.join("SESSION_SUMMARY.md"), "# test\n").unwrap();
            fs::write(sdir.join("MANIFEST.json"), "{}").unwrap();
        }
        let mut pinned = BTreeSet::new();
        pinned.insert("session_2026-01-01_100000".to_string());

        let mut rcfg = config::RetentionConfig::default();
        rcfg.max_active_sessions = 1;
        rcfg.archive_after_days = 0;
        rcfg.auto_archive_overflow = true;
        rcfg.delete_after_days = 0;
        rcfg.max_total_sessions = 3;

        let rep = retention::apply_retention(out_root, &rcfg, &pinned);
        assert_eq!(rep.archived_count, 1); // 2026-01-02 archived; 2026-01-01 pinned & untouched; 2026-01-03 kept active
        assert!(out_root.join("sessions/session_2026-01-01_100000").exists());
        assert!(out_root.join("archive/session_2026-01-02_100000.zip").exists());
        assert!(out_root.join("sessions/session_2026-01-03_100000").exists());
    }

    #[test]
    fn test_media_recursive_monthly_subfolders_and_dedup() {
        let tmp = tempdir().unwrap();
        let sharex_root = tmp.path().join("ShareX/Screenshots");
        let monthly = sharex_root.join("2026-12");
        let session_dir = tmp.path().join("session_test");
        fs::create_dir_all(&monthly).unwrap();
        fs::create_dir_all(&session_dir).unwrap();
        fs::write(monthly.join("Starfield_capture.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        let cfg = config::MediaConfig::default();
        assert!(cfg.scan_subfolders);
        let now = Utc::now();
        // Pass BOTH parent and monthly subfolder to verify deduplication
        let found = media::collect_session_media(
            &session_dir,
            &[sharex_root, monthly],
            now - chrono::Duration::minutes(5),
            now,
            &cfg,
            false,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file_name, "Starfield_capture.png");
        assert_eq!(found[0].mode, "copied");
    }

    #[test]
    fn test_config_zero_retention_persists_across_reload() {
        let tmp = tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        let mut cfg = AppConfig::default();
        cfg.retention.max_active_sessions = 150;
        cfg.retention.archive_after_days = 0;
        cfg.retention.max_total_sessions = 0;
        cfg.retention.delete_after_days = 0;
        cfg.retention.max_disk_mb = 0;
        cfg.privacy.scrub_usernames = false;
        cfg.save(&cfg_path).unwrap();

        let reloaded = AppConfig::load_or_default(&cfg_path).unwrap();
        assert_eq!(reloaded.retention.max_active_sessions, 150);
        assert_eq!(reloaded.retention.archive_after_days, 0);
        assert_eq!(reloaded.retention.max_total_sessions, 0);
        assert_eq!(reloaded.retention.delete_after_days, 0);
        assert_eq!(reloaded.retention.max_disk_mb, 0);
        assert!(!reloaded.privacy.scrub_usernames);
    }

    #[test]
    fn test_shared_folder_filters_non_starfield_and_selective_zip() {
        let tmp = tempdir().unwrap();
        let sharex = tmp.path().join("ShareX/Screenshots/2026-12");
        let out_root = tmp.path().join("Out");
        let sid = "session_2026-12-04_120000";
        let sdir = out_root.join("sessions").join(sid);
        fs::create_dir_all(&sharex).unwrap();
        fs::create_dir_all(&sdir).unwrap();
        fs::write(sdir.join("SESSION_SUMMARY.md"), "# test
").unwrap();
        fs::write(sdir.join("MANIFEST.json"), "{}").unwrap();

        // Unrelated desktop screenshot must be skipped; Starfield screenshot must be captured
        fs::write(sharex.join("sf-snapshot_private.png"), b"PNG1").unwrap();
        fs::write(sharex.join("Starfield_2026-12-04.png"), b"PNG2").unwrap();

        let cfg = config::MediaConfig::default();
        let now = Utc::now();
        let found = media::collect_session_media(
            &sdir,
            &[tmp.path().join("ShareX/Screenshots")],
            now - chrono::Duration::minutes(5),
            now,
            &cfg,
            false,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file_name, "Starfield_2026-12-04.png");

        // Selective ZIP with empty media set excludes media/; with selected set includes only chosen item
        let zip_none = out_root.join("none.zip");
        let empty: BTreeSet<String> = BTreeSet::new();
        bundle::create_shareable_zip_selected(&out_root, sid, &zip_none, Some(&empty), false, true).unwrap();
        let zf = zip::ZipArchive::new(fs::File::open(&zip_none).unwrap()).unwrap();
        assert!((0..zf.len()).all(|i| !zf.name_for_index(i).unwrap().contains("/media/")));

        let zip_one = out_root.join("one.zip");
        let mut chosen = BTreeSet::new();
        chosen.insert("media/Starfield_2026-12-04.png".to_string());
        bundle::create_shareable_zip_selected(&out_root, sid, &zip_one, Some(&chosen), false, true).unwrap();
        let zf2 = zip::ZipArchive::new(fs::File::open(&zip_one).unwrap()).unwrap();
        assert!((0..zf2.len()).any(|i| zf2.name_for_index(i).unwrap().ends_with("media/Starfield_2026-12-04.png")));
    }

    fn base_test_cfg(game_root: &std::path::Path, docs_root: &std::path::Path, out_root: &std::path::Path) -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.paths.game_root = Some(game_root.to_path_buf());
        cfg.paths.docs_root = Some(docs_root.to_path_buf());
        cfg.paths.output_root = Some(out_root.to_path_buf());
        cfg.mod_manager.kind = ModManagerKind::Direct;
        cfg.watcher.settle_seconds = 0;
        cfg.watcher.max_wait_seconds = 0;
        cfg.media.auto_detect_dirs = false;
        cfg.export.auto_zip_on_exit = false;
        cfg
    }

    #[test]
    fn test_sfse_txt_and_loader_capture_and_summary_error_parsing() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

        fs::write(
            docs_root.join("SFSE/Logs/sfse.txt"),
            "SFSE runtime: initialize\n\
             plugin BadPlugin.dll (00000001) reported as incompatible during query\n\
             couldn't load plugin OldPlugin.dll (Error code 1114)\n",
        )
        .unwrap();
        fs::write(
            docs_root.join("SFSE/Logs/sfse_loader.txt"),
            "sfse loader 0.2.15\nlaunching Starfield.exe\n",
        )
        .unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: None, // exercise sfse_mtime fallback anchor!
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        assert!(!outcome.skipped);
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("sfse_logs/sfse.txt").is_file());
        assert!(!sdir.join("sfse_logs/sfse.log").exists());
        assert!(sdir.join("sfse_logs/sfse_loader.txt").is_file());

        let summary = fs::read_to_string(sdir.join("SESSION_SUMMARY.md")).unwrap();
        assert!(summary.contains("- SFSE loader (sfse.txt): 2 plugin load errors"));
        assert!(summary.contains("reported as incompatible during query"));
        assert!(summary.contains("couldn't load plugin OldPlugin.dll"));

        // Ensure sfse.txt is not duplicated in MANIFEST.json
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(sdir.join("MANIFEST.json")).unwrap()).unwrap();
        let files = manifest["files"].as_array().unwrap();
        let sfse_entries = files
            .iter()
            .filter(|f| f["relative_path"].as_str() == Some("sfse_logs/sfse.txt"))
            .count();
        assert_eq!(sfse_entries, 1);
    }

    #[test]
    fn test_sfse_logs_widened_extensions_top_level_and_unsupported_manifest() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs/nested")).unwrap();

        // Main sfse.txt with 0 errors
        fs::write(docs_root.join("SFSE/Logs/sfse.txt"), "SFSE runtime: ok\n").unwrap();
        // Widened diagnostic extensions in SFSE/Logs (and nested)
        fs::write(docs_root.join("SFSE/Logs/diag.txt"), "text diag\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/state.json"), "{\"ok\":true}\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/events.jsonl"), "{\"ev\":1}\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/report.md"), "# Report\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/metrics.csv"), "a,b\n1,2\n").unwrap();
        fs::write(docs_root.join("SFSE/Logs/nested/sub.log"), "nested log\n").unwrap();
        // Same name in SFSE/Logs and top-level SFSE/: SFSE/Logs must win (no clobber)
        fs::write(docs_root.join("SFSE/Logs/shared.log"), "from_logs_dir\n").unwrap();
        fs::write(docs_root.join("SFSE/shared.log"), "from_parent_dir\n").unwrap();
        // Top-level SFSE/*.log unique file
        fs::write(docs_root.join("SFSE/HelperTool.log"), "helper output\n").unwrap();
        // Fresh non-text file in SFSE/Logs should be logged as unsupported_extension_fresh
        fs::write(docs_root.join("SFSE/Logs/trace.bin"), b"\x00\x01\x02\x03").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("sfse_logs/diag.txt").is_file());
        assert!(sdir.join("sfse_logs/state.json").is_file());
        assert!(sdir.join("sfse_logs/events.jsonl").is_file());
        assert!(sdir.join("sfse_logs/report.md").is_file());
        assert!(sdir.join("sfse_logs/metrics.csv").is_file());
        assert!(sdir.join("sfse_logs/nested/sub.log").is_file());
        assert!(sdir.join("sfse_logs/HelperTool.log").is_file());
        assert!(!sdir.join("sfse_logs/trace.bin").exists());

        // SFSE/Logs/shared.log must not be clobbered by SFSE/shared.log
        assert_eq!(
            fs::read_to_string(sdir.join("sfse_logs/shared.log")).unwrap(),
            "from_logs_dir\n"
        );

        let summary = fs::read_to_string(sdir.join("SESSION_SUMMARY.md")).unwrap();
        assert!(summary.contains("- SFSE loader (sfse.txt): 0 plugin load errors"));

        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(sdir.join("MANIFEST.json")).unwrap()).unwrap();
        let skipped = manifest["skipped_stale_files"].as_array().unwrap();
        assert!(skipped.iter().any(|e| {
            e["reason"].as_str() == Some("unsupported_extension_fresh")
                && e["path"].as_str().is_some_and(|p| p.ends_with("trace.bin"))
        }));
    }

    #[test]
    fn test_data_sfse_plugins_recursive_logs_without_colliding_with_sfse_logs() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data/SFSE/Plugins/NestedMod/logs")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

        // Identical filename in My Games/SFSE/Logs and Data/SFSE/Plugins
        fs::write(docs_root.join("SFSE/Logs/PluginA.log"), "my_games_stub\n").unwrap();
        fs::write(game_root.join("Data/SFSE/Plugins/PluginA.log"), "data_plugins_full\n").unwrap();
        fs::write(game_root.join("Data/SFSE/Plugins/NestedMod/runtime.jsonl"), "{\"ok\":1}\n").unwrap();
        // Static .ini / .json directly in Data/SFSE/Plugins must be skipped
        fs::write(game_root.join("Data/SFSE/Plugins/PluginA.ini"), "[General]\nfoo=1\n").unwrap();
        fs::write(game_root.join("Data/SFSE/Plugins/PluginA.json"), "{\"cfg\":1}\n").unwrap();
        // .json inside a logs/ subfolder of Data/SFSE/Plugins is allowed
        fs::write(game_root.join("Data/SFSE/Plugins/NestedMod/logs/diag.json"), "{\"diag\":1}\n").unwrap();
        // Crash log in Data/SFSE/Plugins stays in crash_logs/, not sfse_data_logs/
        fs::write(game_root.join("Data/SFSE/Plugins/crash-test.log"), "EXCEPTION\n").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert_eq!(fs::read_to_string(sdir.join("sfse_logs/PluginA.log")).unwrap(), "my_games_stub\n");
        assert_eq!(
            fs::read_to_string(sdir.join("sfse_data_logs/PluginA.log")).unwrap(),
            "data_plugins_full\n"
        );
        assert!(sdir.join("sfse_data_logs/NestedMod/runtime.jsonl").is_file());
        assert!(sdir.join("sfse_data_logs/NestedMod/logs/diag.json").is_file());
        assert!(!sdir.join("sfse_data_logs/PluginA.ini").exists());
        assert!(!sdir.join("sfse_data_logs/PluginA.json").exists());
        assert!(!sdir.join("sfse_data_logs/crash-test.log").exists());
        assert!(sdir.join("crash_logs/crash-test.log").is_file());
    }

    #[test]
    fn test_game_root_logs_and_generic_data_mod_logs() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data/ExampleBackend/Logs")).unwrap();
        fs::create_dir_all(game_root.join("SubDir")).unwrap();
        fs::create_dir_all(&docs_root).unwrap();

        // Top-level game-root .log (and a non-.log + nested .log that must not be swept)
        fs::write(game_root.join("ReShade.log"), "reshade init\n").unwrap();
        fs::write(game_root.join("readme.txt"), "not a log\n").unwrap();
        fs::write(game_root.join("SubDir/nested.log"), "not top-level\n").unwrap();

        // Generic Data/<ModDir>/Logs/*
        fs::write(game_root.join("Data/ExampleBackend/Logs/service.log"), "started\n").unwrap();
        fs::write(game_root.join("Data/ExampleBackend/Logs/trace.jsonl"), "{\"t\":1}\n").unwrap();
        fs::write(game_root.join("Data/ExampleBackend/Logs/ignored.bin"), b"\x00\x01").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("game_root_logs/ReShade.log").is_file());
        assert!(!sdir.join("game_root_logs/readme.txt").exists());
        assert!(!sdir.join("game_root_logs/nested.log").exists());

        assert!(sdir.join("mod_logs/ExampleBackend/service.log").is_file());
        assert!(sdir.join("mod_logs/ExampleBackend/trace.jsonl").is_file());
        assert!(!sdir.join("mod_logs/ExampleBackend/ignored.bin").exists());
    }

    #[test]
    fn test_papyrus_user_logs_and_console_history() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data")).unwrap();
        fs::create_dir_all(docs_root.join("Logs/Script/User")).unwrap();

        fs::write(docs_root.join("Logs/Script/User/CustomMod.0.log"), "current session\n").unwrap();
        fs::write(docs_root.join("Logs/Script/User/CustomMod.1.log"), "rotated session\n").unwrap();
        fs::write(docs_root.join("Logs/Script/User/CustomMod.2.log"), "older session\n").unwrap();
        fs::write(docs_root.join("StarfieldConsoleHistory.log"), "help test 4\n").unwrap();

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: Some(Utc::now() - chrono::Duration::minutes(1)),
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("papyrus_user_logs/CustomMod.0.log").is_file());
        assert!(!sdir.join("papyrus_user_logs/CustomMod.1.log").exists());
        assert!(!sdir.join("papyrus_user_logs/CustomMod.2.log").exists());
        assert_eq!(
            fs::read_to_string(sdir.join("misc_logs/StarfieldConsoleHistory.log")).unwrap(),
            "help test 4\n"
        );
    }

    fn write_with_mtime(path: &std::path::Path, contents: &str, mtime: chrono::DateTime<Utc>) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(std::time::SystemTime::from(mtime)).unwrap();
    }

    #[test]
    fn test_manual_run_two_hour_session_uses_sfse_loader_anchor() {
        let tmp = tempdir().unwrap();
        let game_root = tmp.path().join("Game");
        let docs_root = tmp.path().join("Docs");
        let out_root = tmp.path().join("Out");

        fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
        fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

        let now = Utc::now();
        let launch_time = now - chrono::Duration::hours(2);

        write_with_mtime(
            &docs_root.join("SFSE/Logs/sfse.txt"),
            "SFSE runtime: initialize\n",
            now,
        );
        write_with_mtime(
            &docs_root.join("SFSE/Logs/sfse_loader.txt"),
            "sfse loader 0.2.15\nlaunching Starfield.exe\n",
            launch_time,
        );
        write_with_mtime(
            &game_root.join("sfae.log"),
            "sfae initialized at launch\n",
            launch_time,
        );
        write_with_mtime(
            &game_root.join("Data/SFSE/Plugins/LaunchPlugin.log"),
            "plugin init at launch\n",
            launch_time,
        );
        write_with_mtime(
            &game_root.join("Data/SFSE/Plugins/StalePlugin.log"),
            "old session plugin log\n",
            now - chrono::Duration::hours(48),
        );

        let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
        let req = collector::CollectRequest {
            trigger_source: "unit_test".to_string(),
            session_start_utc: None,
            watched_process_states: Default::default(),
            force: true,
        };

        let outcome = collector::run_collection(&cfg, &req).unwrap();
        assert!(!outcome.skipped);
        let sdir = outcome.session_dir.unwrap();

        assert!(sdir.join("game_root_logs/sfae.log").is_file());
        assert!(sdir.join("sfse_logs/sfse_loader.txt").is_file());
        assert!(sdir.join("sfse_data_logs/LaunchPlugin.log").is_file());
        assert!(!sdir.join("sfse_data_logs/StalePlugin.log").exists());
    }

    #[test]
    fn test_manual_run_missing_or_stale_sfse_loader_falls_back_to_10m() {
        let now = Utc::now();

        // Case 1: missing sfse_loader -> falls back to sfse_mtime - 10m
        {
            let tmp = tempdir().unwrap();
            let game_root = tmp.path().join("Game");
            let docs_root = tmp.path().join("Docs");
            let out_root = tmp.path().join("Out");

            fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
            fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

            write_with_mtime(
                &docs_root.join("SFSE/Logs/sfse.txt"),
                "SFSE runtime: initialize\n",
                now,
            );
            write_with_mtime(
                &game_root.join("Data/SFSE/Plugins/RecentPlugin.log"),
                "recent log\n",
                now - chrono::Duration::minutes(5),
            );
            write_with_mtime(
                &game_root.join("Data/SFSE/Plugins/OlderPlugin.log"),
                "older than 10m\n",
                now - chrono::Duration::minutes(30),
            );

            let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
            let req = collector::CollectRequest {
                trigger_source: "unit_test".to_string(),
                session_start_utc: None,
                watched_process_states: Default::default(),
                force: true,
            };

            let sdir = collector::run_collection(&cfg, &req).unwrap().session_dir.unwrap();
            assert!(sdir.join("sfse_data_logs/RecentPlugin.log").is_file());
            assert!(!sdir.join("sfse_data_logs/OlderPlugin.log").exists());
        }

        // Case 2: >24h-old sfse_loader -> falls back to sfse_mtime - 10m
        {
            let tmp = tempdir().unwrap();
            let game_root = tmp.path().join("Game");
            let docs_root = tmp.path().join("Docs");
            let out_root = tmp.path().join("Out");

            fs::create_dir_all(game_root.join("Data/SFSE/Plugins")).unwrap();
            fs::create_dir_all(docs_root.join("SFSE/Logs")).unwrap();

            write_with_mtime(
                &docs_root.join("SFSE/Logs/sfse.txt"),
                "SFSE runtime: initialize\n",
                now,
            );
            write_with_mtime(
                &docs_root.join("SFSE/Logs/sfse_loader.txt"),
                "sfse loader 0.2.15\n",
                now - chrono::Duration::hours(25),
            );
            write_with_mtime(
                &game_root.join("sfae.log"),
                "sfae 30m ago\n",
                now - chrono::Duration::minutes(30),
            );
            write_with_mtime(
                &game_root.join("Data/SFSE/Plugins/RecentPlugin.log"),
                "recent log\n",
                now - chrono::Duration::minutes(5),
            );

            let cfg = base_test_cfg(&game_root, &docs_root, &out_root);
            let req = collector::CollectRequest {
                trigger_source: "unit_test".to_string(),
                session_start_utc: None,
                watched_process_states: Default::default(),
                force: true,
            };

            let sdir = collector::run_collection(&cfg, &req).unwrap().session_dir.unwrap();
            assert!(!sdir.join("sfse_logs/sfse_loader.txt").exists());
            assert!(!sdir.join("game_root_logs/sfae.log").exists());
            assert!(sdir.join("sfse_data_logs/RecentPlugin.log").is_file());
        }
    }
}

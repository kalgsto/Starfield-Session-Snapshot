use super::*;
use chrono::{TimeZone, Utc};
use sf_snapshot_core::bundle::SessionMediaItem;
use sf_snapshot_core::config::{AppConfig, ModManagerKind};
use sf_snapshot_core::discovery::DiscoveredEnvironment;
use sf_snapshot_core::retention::SessionRecord;
use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut pinned = pin!(fut);
    loop {
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => std::thread::park(),
        }
    }
}

struct HeadlessRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl HeadlessRenderer {
    fn new() -> Self {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .or_else(|| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
            }))
        })
        .expect("No wgpu adapter available (neither hardware nor fallback)");

        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
            .expect("Failed to create wgpu device");

        Self { device, queue }
    }

    fn render_app(&self, width: u32, height: u32, app: &mut SnapshotApp) -> image::RgbaImage {
        let ctx = egui::Context::default();
        apply_starfield_theme(&ctx);

        let mut renderer =
            egui_wgpu::Renderer::new(&self.device, wgpu::TextureFormat::Rgba8Unorm, None, 1, false);

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui_audit_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let screen_rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32));

        let mut final_image: Option<image::RgbaImage> = None;

        for frame_idx in 0..4_u32 {
            let mut input = egui::RawInput {
                screen_rect: Some(screen_rect),
                time: Some(f64::from(frame_idx) * 0.1),
                focused: true,
                ..Default::default()
            };
            let vp = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            vp.native_pixels_per_point = Some(1.0);
            vp.inner_rect = Some(screen_rect);

            let full_output = ctx.run(input, |ctx| {
                app.render_ui(ctx);
            });

            for (id, delta) in &full_output.textures_delta.set {
                renderer.update_texture(&self.device, &self.queue, *id, delta);
            }

            if frame_idx == 3 {
                let paint_jobs = ctx.tessellate(full_output.shapes, 1.0);
                let screen_descriptor = egui_wgpu::ScreenDescriptor {
                    size_in_pixels: [width, height],
                    pixels_per_point: 1.0,
                };

                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("ui_audit_encoder"),
                        });
                let user_cmds = renderer.update_buffers(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &paint_jobs,
                    &screen_descriptor,
                );

                {
                    let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("ui_audit_pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 13.0 / 255.0,
                                    g: 19.0 / 255.0,
                                    b: 31.0 / 255.0,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    let mut rpass = rpass.forget_lifetime();
                    renderer.render(&mut rpass, &paint_jobs, &screen_descriptor);
                }

                let unpadded_bpr = width * 4;
                let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
                let padded_bpr = unpadded_bpr.div_ceil(align) * align;

                let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("ui_audit_staging"),
                    size: u64::from(padded_bpr) * u64::from(height),
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });

                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &staging,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded_bpr),
                            rows_per_image: Some(height),
                        },
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );

                self.queue
                    .submit(user_cmds.into_iter().chain(std::iter::once(encoder.finish())));

                let slice = staging.slice(..);
                let (tx, rx) = mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |res| {
                    let _ = tx.send(res);
                });
                self.device.poll(wgpu::Maintain::Wait);
                rx.recv()
                    .expect("Staging map callback dropped")
                    .expect("Failed to map staging buffer");

                let mapped = slice.get_mapped_range();
                let mut pixels = Vec::with_capacity((unpadded_bpr * height) as usize);
                for row in 0..height as usize {
                    let start = row * padded_bpr as usize;
                    let end = start + unpadded_bpr as usize;
                    pixels.extend_from_slice(&mapped[start..end]);
                }
                drop(mapped);
                staging.unmap();

                final_image = Some(
                    image::RgbaImage::from_raw(width, height, pixels)
                        .expect("RGBA buffer size mismatch"),
                );
            }

            for id in &full_output.textures_delta.free {
                renderer.free_texture(id);
            }
        }

        final_image.expect("Final frame was not rendered")
    }
}

fn fixture_output_root() -> PathBuf {
    PathBuf::from(r"C:\Users\StarbornCommander\Documents\Starfield Session Snapshots")
}

fn fixture_discovered() -> DiscoveredEnvironment {
    DiscoveredEnvironment {
        os_name: "Windows 11".to_string(),
        platform_tag: "windows-x86_64".to_string(),
        game_root: Some(PathBuf::from(
            r"C:\Program Files (x86)\Steam\steamapps\common\Starfield",
        )),
        docs_root: Some(PathBuf::from(
            r"C:\Users\StarbornCommander\Documents\My Games\Starfield",
        )),
        plugins_txt: Some(PathBuf::from(
            r"C:\Users\StarbornCommander\AppData\Local\Starfield\Plugins.txt",
        )),
        wine_prefix: None,
        detected_mod_manager: ModManagerKind::Mo2,
        mo2_instance_dir: Some(PathBuf::from(
            r"C:\Modding\MO2\Instances\Starfield_DarkStar_Overhaul_v4",
        )),
        vortex_deployment_json: None,
        media_dirs: vec![
            PathBuf::from(r"C:\Users\StarbornCommander\Pictures\Starfield"),
            PathBuf::from(r"C:\Users\StarbornCommander\Videos\NVIDIA\Starfield"),
        ],
    }
}

fn fixture_config() -> AppConfig {
    let mut cfg = AppConfig {
        first_run_completed: true,
        ..Default::default()
    };
    cfg.paths.output_root = Some(fixture_output_root());
    cfg.mod_manager.kind = ModManagerKind::Mo2;
    cfg.watcher.watched_processes = vec!["RTSS.exe".to_string(), "SpecialK64.exe".to_string()];
    cfg.watcher.show_collect_popup = true;
    cfg.watcher.start_on_login = true;
    cfg.media.enabled = true;
    cfg.media.ffmpeg_slice_enabled = true;
    cfg.media.ffmpeg_target_mb = 8;
    cfg.media.watch_dirs = vec![
        PathBuf::from(
            r"D:\Captures\OBS\Starfield_DarkStar_Playtest_Recordings\2026-12",
        ),
        PathBuf::from(
            r"C:\Users\StarbornCommander\Documents\ShareX\Screenshots\Starfield_Builds",
        ),
    ];
    cfg.privacy.scrub_usernames = false;
    cfg.privacy.extra_redact_terms = vec![
        "StarbornCommander".to_string(),
        "DESKTOP-7K9Q2M1".to_string(),
    ];
    cfg
}

fn make_session(
    session_id: &str,
    archived: bool,
    pinned: bool,
    bytes: u64,
    ts: (i32, u32, u32, u32, u32, u32),
    crash_count: usize,
    papyrus_errors: usize,
) -> SessionRecord {
    let out = fixture_output_root();
    let path = if archived {
        out.join("archive").join(format!("{}.zip", session_id))
    } else {
        out.join("sessions").join(session_id)
    };
    let (year, month, day, hour, min, sec) = ts;
    SessionRecord {
        session_id: session_id.to_string(),
        path,
        archived,
        pinned,
        bytes,
        timestamp_utc: Utc
            .with_ymd_and_hms(year, month, day, hour, min, sec)
            .unwrap(),
        crash_count,
        papyrus_errors,
        env_fingerprint: Some("a8c3f19b".to_string()),
    }
}

fn fixture_sessions() -> Vec<SessionRecord> {
    vec![
        make_session(
            "session_2026-12-09_224108_darkstar_overhaul_ctd",
            false,
            true,
            155_872_460,
            (2026, 12, 9, 22, 41, 8),
            2,
            142,
        ),
        make_session(
            "session_2026-12-09_191522_new_atlantis_shipbuilder",
            false,
            false,
            13_463_715,
            (2026, 12, 9, 19, 15, 22),
            0,
            17,
        ),
        make_session(
            "session_2026-12-08_231045_akila_city_sfse_plugins_audit",
            false,
            true,
            4_320_133,
            (2026, 12, 8, 23, 10, 45),
            1,
            1084,
        ),
        make_session(
            "session_2026-12-08_174402_neon_core_vendor_loop_test",
            false,
            false,
            1_101_004,
            (2026, 12, 8, 17, 44, 2),
            0,
            3,
        ),
        make_session(
            "session_2026-12-07_213319_shattered_space_dazra_benchmark",
            false,
            false,
            28_730_982,
            (2026, 12, 7, 21, 33, 19),
            0,
            0,
        ),
        make_session(
            "session_2026-12-07_141205_cydonia_outpost_cargo_links",
            false,
            false,
            398_458,
            (2026, 12, 7, 14, 12, 5),
            4,
            56,
        ),
        make_session(
            "session_2026-12-06_205541_vectera_prologue_clean_profile",
            false,
            false,
            845_414,
            (2026, 12, 6, 20, 55, 41),
            0,
            0,
        ),
        make_session(
            "session_2026-12-05_234011_jemison_orbit_space_combat_hud",
            false,
            false,
            9_122_611,
            (2026, 12, 5, 23, 40, 11),
            1,
            29,
        ),
        make_session(
            "session_2026-12-05_110234_creation_kit_esm_hot_reload",
            false,
            false,
            2_516_582,
            (2026, 12, 5, 11, 2, 34),
            0,
            8,
        ),
        make_session(
            "session_2026-12-04_182950_paradiso_lighting_lut_pass",
            false,
            false,
            6_417_285,
            (2026, 12, 4, 18, 29, 50),
            0,
            0,
        ),
        make_session(
            "session_2026-12-03_220817_serpentis_system_boarding_loop",
            true,
            true,
            3_145_728,
            (2026, 12, 3, 22, 8, 17),
            0,
            0,
        ),
        make_session(
            "session_2026-12-02_194503_starborn_temple_papyrus_trace",
            true,
            false,
            1_782_579,
            (2026, 12, 2, 19, 45, 3),
            0,
            0,
        ),
        make_session(
            "session_2026-11-30_161244_vortex_deployment_baseline_check",
            true,
            false,
            512_000,
            (2026, 11, 30, 16, 12, 44),
            0,
            0,
        ),
        make_session(
            "session_2026-11-28_211900_first_launch_vanilla_reference",
            true,
            false,
            409_600,
            (2026, 11, 28, 21, 19, 0),
            0,
            0,
        ),
    ]
}

fn build_fixture_app(tab: Tab, sessions: Vec<SessionRecord>, cfg: AppConfig) -> SnapshotApp {
    let mut shared_state = SharedWatcherState::new(
        cfg.clone(),
        PathBuf::from(r"C:\Users\StarbornCommander\AppData\Roaming\StarfieldSessionSnapshot\config.toml"),
    );
    shared_state.sessions_dirty = false;
    shared_state.last_message = if sessions.is_empty() {
        "Ready — watching for Starfield.exe (poll 5s)".to_string()
    } else {
        "Captured session_2026-12-09_224108_darkstar_overhaul_ctd (crashes: 2, papyrus errors: 142)".to_string()
    };

    SnapshotApp {
        shared: Arc::new(Mutex::new(shared_state)),
        paused: Arc::new(AtomicBool::new(false)),
        tray: None,
        tab,
        discovered: fixture_discovered(),
        sessions,
        session_filter: String::new(),
        zip_scrub_usernames: cfg.export.zip_scrub_usernames_default,
        new_watched_proc: String::new(),
        new_redact_term: String::new(),
        status_toast: String::new(),
        bundle_picker: None,
        delete_confirm: None,
    }
}

fn fixture_bundle_picker() -> BundlePickerState {
    let base = fixture_output_root()
        .join("sessions")
        .join("session_2026-12-09_224108_darkstar_overhaul_ctd");
    let item = |rel: &str, bytes: u64| SessionMediaItem {
        relative_path: rel.to_string(),
        full_path: base.join(rel.replace('/', "\\")),
        bytes,
    };
    BundlePickerState {
        session_id: "session_2026-12-09_224108_darkstar_overhaul_ctd".to_string(),
        media_items: vec![
            (item("media/Starfield_2026-12-09_22-14-03_new_atlantis_ctd.png", 4_312_884), true),
            (item("media/Starfield_2026-12-09_22-38-51_load_order_menu.png", 3_108_412), true),
            (item("media/Starfield_2026-12-09_22-40-59_freeze_frame.jpg", 1_450_220), false),
            (item("media/Starfield_Replay_2026-12-09_22-41-05_720p_slice.mp4", 7_864_320), false),
            (item("media/Starfield_Desktop_HUD_Overlay_Debug_Capture_01.png", 2_691_072), false),
            (item("media/Starfield_2026-12-09_22-41-07_crash_dialog.png", 984_512), false),
        ],
        scrub_usernames: true,
    }
}

fn fixture_delete_confirm() -> DeleteConfirmState {
    let sid = "session_2026-12-09_224108_darkstar_overhaul_ctd";
    DeleteConfirmState {
        session_id: sid.to_string(),
        path: fixture_output_root().join("sessions").join(sid),
        archived: false,
    }
}

fn verify_and_maybe_save(
    renderer: &HeadlessRenderer,
    name: &str,
    width: u32,
    height: u32,
    app: &mut SnapshotApp,
    out_dir: Option<&std::path::Path>,
) {
    let img = renderer.render_app(width, height, app);
    assert_eq!(img.width(), width, "{name}: width mismatch");
    assert_eq!(img.height(), height, "{name}: height mismatch");

    let mut distinct = HashSet::new();
    for px in img.pixels() {
        distinct.insert(px.0);
        if distinct.len() >= 16 {
            break;
        }
    }
    assert!(
        distinct.len() >= 16,
        "{name}: expected rich rendered UI (>=16 distinct colors), found {}",
        distinct.len()
    );

    if let Some(dir) = out_dir {
        std::fs::create_dir_all(dir).expect("Failed to create UI audit output directory");
        let path = dir.join(format!("{name}.png"));
        img.save(&path)
            .unwrap_or_else(|e| panic!("Failed to save {}: {e}", path.display()));
    }
}

#[test]
fn ui_audit_capture_all_views() {
    let renderer = HeadlessRenderer::new();
    let out_dir = std::env::var_os("SF_UI_AUDIT_DIR").map(|raw| {
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            p
        } else {
            let ws_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(|p| p.parent())
                .unwrap_or_else(|| std::path::Path::new("."));
            ws_root.join(p)
        }
    });
    let out_ref = out_dir.as_deref();

    let cfg = fixture_config();
    let dense = fixture_sessions();

    let mut app_dense = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
    verify_and_maybe_save(&renderer, "sessions_dense_standard", 960, 680, &mut app_dense, out_ref);

    let mut app_empty = build_fixture_app(Tab::Sessions, Vec::new(), cfg.clone());
    verify_and_maybe_save(&renderer, "sessions_empty_standard", 960, 680, &mut app_empty, out_ref);

    let mut app_compact = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
    verify_and_maybe_save(&renderer, "sessions_compact", 720, 540, &mut app_compact, out_ref);

    let mut app_setup_std = build_fixture_app(Tab::Setup, dense.clone(), cfg.clone());
    verify_and_maybe_save(&renderer, "setup_standard", 960, 680, &mut app_setup_std, out_ref);

    let mut app_setup_cmp = build_fixture_app(Tab::Setup, dense.clone(), cfg.clone());
    verify_and_maybe_save(&renderer, "setup_compact", 720, 540, &mut app_setup_cmp, out_ref);

    let mut app_media = build_fixture_app(Tab::Media, dense.clone(), cfg.clone());
    verify_and_maybe_save(&renderer, "media_standard", 960, 680, &mut app_media, out_ref);

    let mut app_retention = build_fixture_app(Tab::Retention, dense.clone(), cfg.clone());
    verify_and_maybe_save(&renderer, "retention_standard", 960, 680, &mut app_retention, out_ref);

    let mut app_bundle = build_fixture_app(Tab::Sessions, dense.clone(), cfg.clone());
    app_bundle.bundle_picker = Some(fixture_bundle_picker());
    verify_and_maybe_save(&renderer, "modal_bundle_picker", 960, 680, &mut app_bundle, out_ref);

    let mut app_delete = build_fixture_app(Tab::Sessions, dense, cfg);
    app_delete.delete_confirm = Some(fixture_delete_confirm());
    verify_and_maybe_save(&renderer, "modal_delete_confirm", 960, 680, &mut app_delete, out_ref);
}

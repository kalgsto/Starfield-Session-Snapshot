use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone)]
pub struct TrayMenuIds {
    pub id_bundle_latest: MenuId,
    pub id_collect_now: MenuId,
    pub id_open_gui: MenuId,
    pub id_open_folder: MenuId,
    pub id_toggle_pause: MenuId,
    pub id_quit: MenuId,
}

impl TrayMenuIds {
    pub fn map_menu_event(&self, id: &MenuId) -> Option<TrayAction> {
        if *id == self.id_bundle_latest {
            Some(TrayAction::BundleLatest)
        } else if *id == self.id_collect_now {
            Some(TrayAction::CollectNow)
        } else if *id == self.id_open_gui {
            Some(TrayAction::OpenGui)
        } else if *id == self.id_open_folder {
            Some(TrayAction::OpenFolder)
        } else if *id == self.id_toggle_pause {
            Some(TrayAction::TogglePause)
        } else if *id == self.id_quit {
            Some(TrayAction::Quit)
        } else {
            None
        }
    }
}

pub struct TrayController {
    _tray: TrayIcon,
    status_item: MenuItem,
    pause_item: MenuItem,
    pub ids: TrayMenuIds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    BundleLatest,
    CollectNow,
    OpenGui,
    OpenFolder,
    TogglePause,
    Quit,
}

/// Supersampled vector-style compass-star icon renderer (crisp at any resolution: 32px, 64px, 256px).
pub fn render_vector_icon_rgba(size: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let inv = 2.0f32 / (size as f32);
    const SS: u32 = 4; // 4x4 supersampling for smooth anti-aliased vector edges

    let sample_color = |nx: f32, ny: f32| -> [f32; 4] {
        let ax = nx.abs();
        let ay = ny.abs();
        let dist = (ax * ax + ay * ay).sqrt();

        // Outer circular badge
        if dist > 0.94 {
            return [0.0, 0.0, 0.0, 0.0];
        }
        // Subtle steel-blue rim
        if dist > 0.89 {
            return [54.0, 90.0, 140.0, 255.0];
        }
        // Bright warm star center dot
        if dist <= 0.11 {
            return [255.0, 244.0, 204.0, 255.0];
        }
        // Inner golden diamond
        if ax + ay <= 0.42 {
            return [245.0, 194.0, 66.0, 255.0];
        }
        // 4-point cyan compass star rays (tapered vector blades)
        let in_v_ray = ay <= 0.82 && ax <= 0.125 * (1.0 - (ay / 0.84)).max(0.0);
        let in_h_ray = ax <= 0.82 && ay <= 0.125 * (1.0 - (ax / 0.84)).max(0.0);
        if in_v_ray || in_h_ray {
            return [92.0, 200.0, 255.0, 255.0];
        }
        // Deep space navy background
        [19.0, 30.0, 54.0, 255.0]
    };

    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let fx = (x as f32 + (sx as f32 + 0.5) / SS as f32) * inv - 1.0;
                    let fy = (y as f32 + (sy as f32 + 0.5) / SS as f32) * inv - 1.0;
                    let c = sample_color(fx, fy);
                    acc[0] += c[0] * (c[3] / 255.0);
                    acc[1] += c[1] * (c[3] / 255.0);
                    acc[2] += c[2] * (c[3] / 255.0);
                    acc[3] += c[3];
                }
            }
            let samples = (SS * SS) as f32;
            let a = (acc[3] / samples).clamp(0.0, 255.0);
            let idx = ((y * size + x) * 4) as usize;
            if a > 0.5 {
                let norm = acc[3] / 255.0;
                rgba[idx] = (acc[0] / norm).clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (acc[1] / norm).clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (acc[2] / norm).clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = a as u8;
            }
        }
    }
    rgba
}

fn build_procedural_icon() -> Icon {
    let size = 64u32;
    let rgba = render_vector_icon_rgba(size);
    Icon::from_rgba(rgba, size, size).expect("valid procedural tray icon")
}

impl TrayController {
    pub fn try_new() -> Result<Self, String> {
        let menu = Menu::new();
        let status_item = MenuItem::new("Status: Idle", false, None);
        let bundle_item = MenuItem::new("Bundle Latest Session (.zip)", true, None);
        let collect_item = MenuItem::new("Collect Snapshot Now", true, None);
        let open_gui_label = if cfg!(windows) { "Open Sessions && Settings" } else { "Open Sessions & Settings" };
        let open_gui_item = MenuItem::new(open_gui_label, true, None);
        let open_folder_item = MenuItem::new("Open Snapshots Folder", true, None);
        let pause_item = MenuItem::new("Pause Watcher", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let ids = TrayMenuIds {
            id_bundle_latest: bundle_item.id().clone(),
            id_collect_now: collect_item.id().clone(),
            id_open_gui: open_gui_item.id().clone(),
            id_open_folder: open_folder_item.id().clone(),
            id_toggle_pause: pause_item.id().clone(),
            id_quit: quit_item.id().clone(),
        };

        let _ = menu.append(&status_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&bundle_item);
        let _ = menu.append(&collect_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&open_gui_item);
        let _ = menu.append(&open_folder_item);
        let _ = menu.append(&pause_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit_item);

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Starfield Session Snapshot")
            .with_icon(build_procedural_icon())
            .build()
            .map_err(|e| format!("Failed to initialize system tray: {}", e))?;

        Ok(Self {
            _tray: tray,
            status_item,
            pause_item,
            ids,
        })
    }

    pub fn update_status(&self, status_text: &str, is_paused: bool) {
        self.status_item.set_text(format!("Status: {}", status_text));
        self.pause_item
            .set_text(if is_paused { "Resume Watcher" } else { "Pause Watcher" });
    }

    pub fn menu_receiver() -> &'static tray_icon::menu::MenuEventReceiver {
        MenuEvent::receiver()
    }

    pub fn icon_receiver() -> &'static tray_icon::TrayIconEventReceiver {
        TrayIconEvent::receiver()
    }
}

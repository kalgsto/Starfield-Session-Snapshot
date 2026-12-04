use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub struct TrayController {
    _tray: TrayIcon,
    pub status_item: MenuItem,
    pub pause_item: MenuItem,
    pub id_bundle_latest: MenuId,
    pub id_collect_now: MenuId,
    pub id_open_gui: MenuId,
    pub id_open_folder: MenuId,
    pub id_toggle_pause: MenuId,
    pub id_quit: MenuId,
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

fn build_procedural_icon() -> Icon {
    // 32x32 RGBA compass-star icon (deep space navy + gold/cyan diamond)
    let w = 32u32;
    let h = 32u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let cx = 15.5f32;
    let cy = 15.5f32;
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let dx = (x as f32 - cx).abs();
            let dy = (y as f32 - cy).abs();
            let dist = (dx * dx + dy * dy).sqrt();
            let manhattan = dx + dy;

            let color = if manhattan <= 6.0 {
                [245, 194, 66, 255] // warm star gold core
            } else if (dx <= 1.6 && dy <= 12.0) || (dy <= 1.6 && dx <= 12.0) {
                [92, 200, 255, 255] // crisp cyan crosshairs
            } else if dist <= 14.5 {
                [19, 30, 54, 255] // deep space navy badge
            } else {
                [0, 0, 0, 0] // transparent corners
            };
            rgba[idx..idx + 4].copy_from_slice(&color);
        }
    }
    Icon::from_rgba(rgba, w, h).expect("valid procedural tray icon")
}

impl TrayController {
    pub fn try_new() -> Result<Self, String> {
        let menu = Menu::new();
        let status_item = MenuItem::new("Status: Idle", false, None);
        let bundle_item = MenuItem::new("Bundle Latest Session (.zip)", true, None);
        let collect_item = MenuItem::new("Collect Snapshot Now", true, None);
        let open_gui_item = MenuItem::new("Open Sessions & Settings", true, None);
        let open_folder_item = MenuItem::new("Open Snapshots Folder", true, None);
        let pause_item = MenuItem::new("Pause Watcher", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let id_bundle_latest = bundle_item.id().clone();
        let id_collect_now = collect_item.id().clone();
        let id_open_gui = open_gui_item.id().clone();
        let id_open_folder = open_folder_item.id().clone();
        let id_toggle_pause = pause_item.id().clone();
        let id_quit = quit_item.id().clone();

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
            id_bundle_latest,
            id_collect_now,
            id_open_gui,
            id_open_folder,
            id_toggle_pause,
            id_quit,
        })
    }

    pub fn update_status(&self, status_text: &str, is_paused: bool) {
        self.status_item.set_text(format!("Status: {}", status_text));
        self.pause_item
            .set_text(if is_paused { "Resume Watcher" } else { "Pause Watcher" });
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        if let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.id_bundle_latest {
                return Some(TrayAction::BundleLatest);
            }
            if ev.id == self.id_collect_now {
                return Some(TrayAction::CollectNow);
            }
            if ev.id == self.id_open_gui {
                return Some(TrayAction::OpenGui);
            }
            if ev.id == self.id_open_folder {
                return Some(TrayAction::OpenFolder);
            }
            if ev.id == self.id_toggle_pause {
                return Some(TrayAction::TogglePause);
            }
            if ev.id == self.id_quit {
                return Some(TrayAction::Quit);
            }
        }
        // Double-click or left-click on tray icon opens the window
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(ev, TrayIconEvent::DoubleClick { .. }) {
                return Some(TrayAction::OpenGui);
            }
        }
        None
    }
}

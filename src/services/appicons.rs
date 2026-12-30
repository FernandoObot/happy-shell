use std::sync::Arc;
use std::thread;
use std::time::Duration;

use calloop::channel::Sender;
use tiny_skia::Pixmap;

use crate::icons;
use crate::launcher;
use crate::state::Update;

/// Size (px) the launcher icons are pre-scaled to.
pub const APP_ICON_SIZE: u32 = 48;

/// Preload application icons in the background right after startup so the
/// launcher opens with icons ready (SVG ones go through rsvg-convert).
pub fn spawn(tx: Sender<Update>) {
    let _ = thread::Builder::new()
        .name("appicons".into())
        .spawn(move || {
            // Let the shell start and map its bar first.
            thread::sleep(Duration::from_millis(800));
            let apps = launcher::load_apps();
            let mut names: Vec<String> = Vec::new();
            for app in &apps {
                if let Some(icon) = &app.icon {
                    if !names.iter().any(|n| n == icon) {
                        names.push(icon.clone());
                    }
                }
            }
            let mut batch: Vec<(String, Option<Arc<Pixmap>>)> = Vec::new();
            for name in names {
                let icon = icons::load_icon(&name, APP_ICON_SIZE).map(Arc::new);
                batch.push((name, icon));
                if batch.len() >= 4 {
                    if tx
                        .send(Update::AppIcons(std::mem::take(&mut batch)))
                        .is_err()
                    {
                        return;
                    }
                }
            }
            if !batch.is_empty() {
                let _ = tx.send(Update::AppIcons(batch));
            }
        });
}

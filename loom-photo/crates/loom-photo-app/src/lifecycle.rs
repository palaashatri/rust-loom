//! Document lifecycle callbacks (raster import and dirty-baseline reset) for Loom Photo.

use std::rc::Rc;

use slint::ComponentHandle;

use loom_photo_core::PhotoSession;

use crate::{
    export_current_image, import_image_request, load_raster_canvas, menus::sync_menu_state,
    refresh_photo_with_state, set_status, ExportKind, GuiState, PhotoApp,
};

/// Whether a clean main-window close should also quit the event loop.
///
/// Photo is a single-window app: on Linux/Windows a WM close must exit the
/// process, not hide the window and linger headless (where a queued redraw
/// can present on the closing GL surface during teardown). On macOS the
/// window hides and the app stays in the Dock, per platform convention.
pub(crate) fn clean_close_quits_event_loop(is_macos: bool) -> bool {
    !is_macos
}

pub(crate) fn wire_import_callback(app: &PhotoApp, state: &Rc<GuiState>) {
    let (state, app_ref) = (state.clone(), app.as_weak());
    app.on_import_image(move || {
        let Some(app) = app_ref.upgrade() else { return };
        match state.dialogs.open_file(&import_image_request(&state)) {
            Ok(Some(path)) => match load_raster_canvas(&path) {
                Ok((canvas, notice)) => {
                    let mut session = PhotoSession::new(canvas);
                    session.bump_revision();
                    *state.session.borrow_mut() = session;
                    *state.save_path.borrow_mut() = None;
                    state.saved_rev.set(u64::MAX);
                    state.interaction.borrow_mut().wand_mask = None;
                    let _ = refresh_photo_with_state(&app, &state);
                    let imported = format!("Imported {}", path.display());
                    set_status(&app, notice.unwrap_or(imported));
                }
                Err(error) => set_status(&app, format!("Import failed: {error}")),
            },
            Ok(None) => set_status(&app, "Import cancelled"),
            Err(error) => set_status(&app, format!("Import dialog failed: {error}")),
        }
    });
}

pub(crate) fn wire_export_callbacks(app: &PhotoApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_export_png(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = export_current_image(&app, &state, ExportKind::Png) {
                    set_status(&app, format!("PNG export failed: {error}"));
                }
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_export_jpeg(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = export_current_image(&app, &state, ExportKind::Jpeg) {
                    set_status(&app, format!("JPEG export failed: {error}"));
                }
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::clean_close_quits_event_loop;

    #[test]
    fn clean_close_quits_on_linux_and_windows_but_hides_only_on_macos() {
        assert!(clean_close_quits_event_loop(false));
        assert!(!clean_close_quits_event_loop(true));
    }
}

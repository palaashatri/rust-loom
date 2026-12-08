//! Document lifecycle callbacks (raster import and dirty-baseline reset) for Loom Photo.

use std::rc::Rc;

use slint::ComponentHandle;

use loom_photo_core::PhotoSession;

use crate::{
    export_current_image, import_image_request, load_raster_canvas, menus::sync_menu_state,
    refresh_photo_with_state, set_status, ExportKind, GuiState, PhotoApp,
};

pub(crate) fn wire_import_callback(app: &PhotoApp, state: &Rc<GuiState>) {
    let (state, app_ref) = (state.clone(), app.as_weak());
    app.on_import_image(move || {
        let Some(app) = app_ref.upgrade() else { return };
        match state.dialogs.open_file(&import_image_request(&state)) {
            Ok(Some(path)) => match load_raster_canvas(&path) {
                Ok(canvas) => {
                    let mut session = PhotoSession::new(canvas);
                    session.bump_revision();
                    *state.session.borrow_mut() = session;
                    *state.save_path.borrow_mut() = None;
                    state.saved_rev.set(u64::MAX);
                    state.interaction.borrow_mut().wand_mask = None;
                    let _ = refresh_photo_with_state(&app, &state);
                    set_status(&app, format!("Imported {}", path.display()));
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

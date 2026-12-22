//! Windows draws Loom's title bar so that title and menu share one row.

use crate::PhotoApp;

loom_desktop::window_chrome_bindings!(PhotoApp, set_status_left);

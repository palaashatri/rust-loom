//! Windows draws Loom's title bar so that title and menu share one row.

use crate::StudioApp;

loom_desktop::window_chrome_bindings!(StudioApp, set_status_left);

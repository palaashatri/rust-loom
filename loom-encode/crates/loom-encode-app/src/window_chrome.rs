//! Windows draws Loom's title bar so that title and menu share one row.

use crate::EncodeApp;

loom_desktop::window_chrome_bindings!(EncodeApp, set_status_left);

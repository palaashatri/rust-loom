//! Windows draws Loom's title bar so that title and menu share one row.

use crate::VideoApp;

loom_desktop::window_chrome_bindings!(VideoApp, set_status_left);

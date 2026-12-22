//! Windows draws Loom's title bar so that title and menu share one row.

use crate::MotionApp;

loom_desktop::window_chrome_bindings!(MotionApp, set_status_left);

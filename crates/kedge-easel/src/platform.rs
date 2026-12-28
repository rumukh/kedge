//! GPUI's platform for this computer, except that its windows are only in memory.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use anyhow::Result;
use futures_channel::oneshot;
use gpui_kit::*;

use crate::{
    Canvases,
    window::{Canvas, InMemory},
};

pub struct OnEasel {
    /// Fonts, threads and timers are the real ones.
    inner: Rc<dyn Platform>,
    canvases: Canvases,
    scale: f32,
}

impl OnEasel {
    pub fn new(inner: Rc<dyn Platform>, canvases: Canvases, scale: f32) -> Self {
        Self {
            inner,
            canvases,
            scale,
        }
    }
}

impl Platform for OnEasel {
    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        let canvas = Rc::new(Canvas::new(options.bounds.size, self.scale));
        let id = handle.window_id();
        self.canvases.borrow_mut().insert(id, canvas.clone());
        Ok(Box::new(InMemory::new(canvas, id, self.canvases.clone())))
    }

    fn platform_info(&self) -> PlatformInfo {
        self.inner.platform_info()
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.inner.background_executor()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.inner.foreground_executor()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.inner.text_system()
    }

    fn run(&self, on_finish_launching: Box<dyn FnOnce()>) {
        self.inner.run(on_finish_launching);
    }

    fn quit(&self) {
        self.inner.quit();
    }

    fn set_initial_windowing(&self, request: WindowingRequest) {
        self.inner.set_initial_windowing(request);
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.inner.on_quit(callback);
    }

    fn window_appearance(&self) -> WindowAppearance {
        self.inner.window_appearance()
    }

    fn text_scale_factor(&self) -> f32 {
        self.inner.text_scale_factor()
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        self.inner.keyboard_layout()
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        self.inner.keyboard_mapper()
    }

    fn app_path(&self) -> Result<PathBuf> {
        self.inner.app_path()
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf> {
        self.inner.path_for_auxiliary_executable(name)
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn thermal_state(&self) -> ThermalState {
        self.inner.thermal_state()
    }

    // Nobody sees this app and nobody uses it, so nothing in the world changes because of it.

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        Vec::new()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        None
    }

    fn is_cursor_visible(&self) -> bool {
        false
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        None
    }

    fn prompt_for_paths(
        &self,
        _: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        oneshot::channel().1
    }

    fn prompt_for_new_path(
        &self,
        _: &Path,
        _: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        oneshot::channel().1
    }

    fn register_url_scheme(&self, _: &str) -> Task<Result<()>> {
        nobody()
    }

    fn prevent_idle_sleep(&self, _: &str) -> Task<Result<ActivityGuard>> {
        nobody()
    }

    fn write_credentials(&self, _: &str, _: &str, _: &[u8]) -> Task<Result<()>> {
        nobody()
    }

    fn read_credentials(&self, _: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        nobody()
    }

    fn delete_credentials(&self, _: &str) -> Task<Result<()>> {
        nobody()
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn write_to_primary(&self, _: ClipboardItem) {}

    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, _: ClipboardItem) {}

    fn write_to_clipboard(&self, _: ClipboardItem) {}
    fn restart(&self, _: Option<PathBuf>, _: Vec<OsString>) {}
    fn activate(&self, _: bool) {}
    fn hide(&self) {}
    fn hide_other_apps(&self) {}
    fn unhide_other_apps(&self) {}
    fn open_url(&self, _: &str) {}
    fn reveal_path(&self, _: &Path) {}
    fn open_with_system(&self, _: &Path) {}
    fn set_menus(&self, _: Vec<Menu>, _: &Keymap) {}
    fn set_dock_menu(&self, _: Vec<MenuItem>, _: &Keymap) {}
    fn set_cursor_style(&self, _: CursorStyle) {}
    fn hide_cursor_until_mouse_moves(&self) {}
    fn on_displays_changed(&self, _: Box<dyn FnMut()>) {}
    fn on_open_urls(&self, _: Box<dyn FnMut(Vec<String>)>) {}
    fn on_reopen(&self, _: Box<dyn FnMut()>) {}
    fn on_system_sleep(&self, _: Box<dyn FnMut()>) {}
    fn on_system_wake(&self, _: Box<dyn FnMut()>) {}
    fn on_app_menu_action(&self, _: Box<dyn FnMut(&dyn Action)>) {}
    fn on_will_open_app_menu(&self, _: Box<dyn FnMut()>) {}
    fn on_validate_app_menu_command(&self, _: Box<dyn FnMut(&dyn Action) -> bool>) {}
    fn on_thermal_state_change(&self, _: Box<dyn FnMut()>) {}
    fn on_keyboard_layout_change(&self, _: Box<dyn FnMut()>) {}
}

fn nobody<T: 'static>() -> Task<Result<T>> {
    Task::ready(Err(anyhow::anyhow!("nobody uses this app")))
}

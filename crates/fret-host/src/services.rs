//! Host-owned, nonblocking platform services. Providers should wake the host when
//! callbacks enqueue results. A default bundle supports headless operation.

pub mod eyedropper;
pub mod file_dialog;
#[cfg(target_os = "macos")]
mod macos_menu;
pub mod menu;
#[cfg(target_os = "macos")]
pub use macos_menu::MacOsMenuProvider;
#[cfg(target_os = "macos")]
pub(crate) use macos_menu::MacOsMenus;
#[cfg(not(target_arch = "wasm32"))]
mod native_file_dialog;
#[cfg(not(target_arch = "wasm32"))]
pub use native_file_dialog::NativeFileDialogProvider;
mod remote_selection;

pub use eyedropper::*;
pub use file_dialog::*;
pub use menu::*;
pub use remote_selection::{RemoteSelectionGate, RemoteSelectionTicket};

#[derive(Debug, Default)]
pub struct PlatformServices {
    menu: NativeMenuBridge,
    file_dialog: FileDialogService,
    eyedropper: EyedropperService,
}

impl PlatformServices {
    /// Replaces the headless provider and cancels outstanding requests.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn install_native_file_dialogs(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.file_dialog
            .set_provider(NativeFileDialogProvider::with_wakeup(wake));
    }

    pub fn menu(&mut self) -> &mut NativeMenuBridge {
        &mut self.menu
    }

    pub fn file_dialog(&mut self) -> &mut FileDialogService {
        &mut self.file_dialog
    }

    pub fn eyedropper(&mut self) -> &mut EyedropperService {
        &mut self.eyedropper
    }

    /// Retire work tied to a document, window, or other departing owner.
    pub fn cancel_pending(&mut self) {
        self.menu.dismiss_context_menu();
        self.file_dialog.cancel_all();
        self.eyedropper.cancel();
    }
}

//! Host-owned, nonblocking platform services. Providers should wake the host when
//! callbacks enqueue results. A default bundle supports headless operation.

pub mod eyedropper;
pub mod file_dialog;
pub mod menu;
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

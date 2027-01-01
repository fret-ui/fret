use fret_core::{ImePurpose, InputResponse, UiCue, Utf16Range};
use winit::{
    event::{ElementState, Ime},
    keyboard::{Key, NamedKey},
};

use super::*;
use crate::session::{
    ClipboardService, HostApp, NativeKey,
    input::{ime_input, surface_input},
};

#[path = "password_modal.rs"]
mod password_modal;
use password_modal::{WIDTHS, modal_fixture, settle};

#[derive(Default)]
struct App {
    cues: Vec<UiCue>,
}

impl HostApp for App {
    fn on_cues(&mut self, _: SurfaceId, cues: &[UiCue]) {
        self.cues.extend_from_slice(cues);
    }

    fn accept_dismiss_attempt(
        &mut self,
        _: SurfaceId,
        _: &HostedSurface,
        _: fret_core::behaviors::DismissAttempt,
    ) -> bool {
        panic!("editing requested modal dismissal");
    }
}

impl App {
    fn dispatch(
        &mut self,
        ui: &mut HostedSurface,
        text: &mut TextLayoutCache,
        event: &InputEvent,
    ) -> InputResponse {
        let mut response = surface_input(ui, event, |_| panic!("unexpected clipboard request"));
        let commands = ui.settle_input_with_app(
            self,
            &mut ClipboardService::default(),
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(event),
            &mut response,
            text,
        );
        assert!(commands.is_empty());
        assert!(!response.suppressed);
        response
    }
}

fn native_key<'a>(
    key: &'a Key,
    state: ElementState,
    repeat: bool,
    text: Option<&'a str>,
) -> NativeKey<'a> {
    NativeKey {
        key,
        key_without_modifiers: None,
        physical_key: None,
        state,
        repeat,
        text,
        modifiers: Default::default(),
        right_alt: false,
        is_synthetic: false,
    }
}

#[test]
fn supported_editor_retires_identical_preedit_and_owns_escape_sequence() {
    let (mut ui, mut text, [panel, _, _, _, public, _]) = modal_fixture(WIDTHS[0]);
    let mut app = App::default();
    let original = "identical";
    let end = original.encode_utf16().count();
    let selection = [(0, Default::default()), (end, Default::default())];
    assert!(ui.tree.set_focus_in(ui.root, public));
    ui.tree.set_text_authoritative(public, original).unwrap();
    assert!(ui.tree.set_text_selection_utf16(public, [0, end]));
    settle(&mut ui, &mut text);
    assert_eq!(
        ui.tree.ime_query(ui.root, &mut text).unwrap().purpose(),
        ImePurpose::Normal
    );
    let mut send_ime = |ui: &mut HostedSurface, text: &mut TextLayoutCache, ime| {
        app.dispatch(ui, text, &ime_input(ime).unwrap())
    };
    assert!(
        send_ime(
            &mut ui,
            &mut text,
            Ime::Preedit(original.into(), Some((0, original.len())))
        )
        .consumed
    );
    assert_eq!(
        ui.tree.marked_range_utf16(public),
        Some(Utf16Range::new(0, end))
    );
    let epoch = ui.tree.text_ime_epoch(public).unwrap();
    let edit = ui.tree.text_edit(public).unwrap();
    let (bytes, revision) = (edit.content_revision(), edit.doc_revision());
    ui.tree.set_text_authoritative(public, original).unwrap();
    let edit = ui.tree.text_edit(public).unwrap();
    assert_eq!(edit.content_revision(), bytes);
    assert!(edit.doc_revision() > revision);
    let current = edit.doc_revision();
    let [start, end] = selection;
    assert!(
        !ui.tree
            .validate_and_apply_text_selection(public, revision, start, end)
    );
    assert!(
        ui.tree
            .validate_and_apply_text_selection(public, current, start, end)
    );
    assert_ne!(ui.tree.text_ime_epoch(public), Some(epoch));
    assert!(ui.tree.marked_range_utf16(public).is_none());
    assert!(send_ime(&mut ui, &mut text, Ime::Commit("stale".into())).consumed);
    assert_eq!(ui.tree.text_edit(public).unwrap().draft(), original);

    let preedit = "é";
    assert!(
        send_ime(
            &mut ui,
            &mut text,
            Ime::Preedit(preedit.into(), Some((0, preedit.len())))
        )
        .consumed
    );
    assert_eq!(ui.tree.text_edit(public).unwrap().draft(), preedit);
    assert_eq!(
        ui.tree.marked_range_utf16(public),
        Some(Utf16Range::new(0, 1))
    );
    for (state, repeat) in [
        (ElementState::Pressed, false),
        (ElementState::Pressed, true),
        (ElementState::Released, false),
    ] {
        let mut response = None;
        native_key(&Key::Named(NamedKey::Escape), state, repeat, None).dispatch(|event| {
            let observed = app.dispatch(&mut ui, &mut text, &event);
            response = Some(observed);
            observed
        });
        let response = response.unwrap();
        assert!(response.consumed && response.ime_owned);
        assert_eq!(ui.tree.layer_surface(panel), Some(ui.root));
        assert_eq!(ui.tree.text_edit(public).unwrap().draft(), original);
        assert!(ui.tree.marked_range_utf16(public).is_none());
        assert!(app.cues.is_empty());
    }
}

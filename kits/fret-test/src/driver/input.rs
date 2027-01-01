use fret_core::{
    InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, PointerId, SeatId,
    input::PointerPhase, text::Utf16Range,
};

use super::CaptureId;
use crate::{ClickOptions, FretTester, TestError};

/// Coordinate and keyboard operations sharing one single-use capture lease.
#[derive(Debug)]
pub struct CapturedInput<'a> {
    tester: &'a mut FretTester,
    id: CaptureId,
}

impl FretTester {
    /// Binds the next input operation to a single-use capture lease.
    pub fn input(&mut self, id: CaptureId) -> CapturedInput<'_> {
        CapturedInput { tester: self, id }
    }

    /// Claims a valid capture before dispatching the supplied event.
    pub fn dispatch_captured(
        &mut self,
        id: CaptureId,
        event: InputEvent,
    ) -> Result<InputResponse, TestError> {
        self.claim_capture(id)?;
        Ok(self.dispatch(event))
    }
}

impl CapturedInput<'_> {
    /// Clicks a logical surface point with current modifiers.
    pub fn click(self, point: [f32; 2]) -> Result<(), TestError> {
        let root = self.tester.root();
        let options = ClickOptions::default().with_modifiers(
            self.tester
                .tree
                .input_modifiers_for_seat(root, SeatId::PRIMARY),
        );
        self.click_with_options(point, options)
    }

    /// Claims the capture and clicks an in-bounds point with explicit settings.
    pub fn click_with_options(
        self,
        point: [f32; 2],
        options: ClickOptions,
    ) -> Result<(), TestError> {
        self.tester.claim_capture(self.id)?;
        self.check_point(point)?;
        self.tester.click_at(point, options);
        Ok(())
    }

    /// Applies logical deltas within one gesture. A captured pointer can leave the surface.
    pub fn drag(self, point: [f32; 2], steps: &[[f32; 2]]) -> Result<(), TestError> {
        self.tester.claim_capture(self.id)?;
        self.check_point(point)?;
        let mut destination = point;
        for &[dx, dy] in steps {
            destination = [destination[0] + dx, destination[1] + dy];
            if !destination.into_iter().all(f32::is_finite) {
                return Err(TestError::InvalidInput);
            }
        }
        self.tester.drag_at(point, steps);
        Ok(())
    }

    /// Commits text to the current input target.
    pub fn type_text(self, text: &str) -> Result<InputResponse, TestError> {
        self.tester
            .dispatch_captured(self.id, InputEvent::TextCommit(text.into()))
    }

    /// Presses and releases an unmodified logical key.
    pub fn press_key(self, key: KeyCode) -> Result<InputResponse, TestError> {
        self.hotkey(key, Modifiers::default())
    }

    /// Sends a key chord and returns the key-down response.
    pub fn hotkey(self, key: KeyCode, modifiers: Modifiers) -> Result<InputResponse, TestError> {
        self.tester.claim_capture(self.id)?;
        let stroke = KeyStroke {
            physical_key: None,
            key,
            modifiers,
        };
        let response = self.tester.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        self.tester.dispatch(InputEvent::KeyUp { stroke });
        if modifiers != Modifiers::default() {
            self.tester.dispatch(InputEvent::KeyUp {
                stroke: KeyStroke {
                    physical_key: None,
                    key: KeyCode::Modifier,
                    modifiers: Modifiers::default(),
                },
            });
        }
        Ok(response)
    }

    /// Dispatches a wheel delta at a logical point on the captured surface.
    pub fn scroll(self, point: [f32; 2], delta: [f32; 2]) -> Result<InputResponse, TestError> {
        self.tester.claim_capture(self.id)?;
        self.check_point(point)?;
        if !delta.into_iter().all(f32::is_finite) {
            return Err(TestError::InvalidInput);
        }
        Ok(self
            .tester
            .dispatch(PointerPhase::Wheel(delta, Modifiers::default()).at(PointerId::Mouse, point)))
    }

    /// Leaves preedit active when `commit` is `None`.
    pub fn ime_compose(
        self,
        preedit: &str,
        selection_utf16: Option<Utf16Range>,
        commit: Option<&str>,
    ) -> Result<(), TestError> {
        self.tester.claim_capture(self.id)?;
        self.tester.dispatch(InputEvent::ImePreedit {
            text: preedit.into(),
            selection_utf16,
        });
        if let Some(text) = commit {
            self.tester.dispatch(InputEvent::TextCommit(text.into()));
        }
        Ok(())
    }

    fn check_point(&self, point: [f32; 2]) -> Result<(), TestError> {
        point
            .into_iter()
            .zip(self.tester.viewport().size())
            .all(|(coordinate, limit)| (0.0..limit).contains(&coordinate))
            .then_some(())
            .ok_or(TestError::InvalidInput)
    }
}

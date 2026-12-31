use arbitrary::{Arbitrary, Result, Unstructured};

const MAX_OPS: usize = 64;
const OP_COUNT: u8 = 44;

/// Operations use small integer domains so arbitrary byte streams stay fast to replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiOp {
    /// Advance through a frame without additional input.
    Frame,
    /// Write a bounded host value to the numeric control.
    WriteNumber(u8),
    /// Edit the numeric draft through text input.
    TypeNumber(u8),
    /// Submit the active numeric draft.
    SubmitNumber,
    /// Submit and acknowledge the numeric edit in one operation.
    SubmitAndAck(u8),
    /// Accept a numeric submission with a bounded host value.
    AckNumber(u8),
    /// Reject the pending numeric submission.
    RejectNumber {
        /// Whether the rejected draft should remain editable.
        keep_draft: bool,
    },
    /// Echo a value through the numeric host binding.
    EchoNumber,
    /// Deliver a receipt from an earlier edit.
    StaleReceipt,
    /// Reload with a different panel width and check keyed identity.
    Reload(u8),
    /// Attempt a panel patch with a selected outcome.
    Patch {
        /// Seed for the replacement width.
        width: u8,
        /// Whether to exercise the rejection path.
        reject: bool,
    },
    /// Vary the panel width and gap together.
    LayoutStyle(u8),
    /// Change the viewport dimensions using a bounded seed.
    ResizeViewport(u8),
    /// Insert a virtual list row and check anchoring.
    ListInsert {
        /// Seed selecting the insertion position.
        at: u8,
        /// Seed determining the new row extent.
        height: u8,
    },
    /// Remove a virtual list row selected by the operand.
    ListRemove(u8),
    /// Change the extent of an existing virtual row.
    ListResize {
        /// Seed selecting the affected row.
        at: u8,
        /// Seed determining the replacement extent.
        height: u8,
    },
    /// Move the virtual list to a generated offset.
    ListScroll(u8),
    /// Pin a selected row across virtualization changes.
    ListPin(u8),
    /// Scroll the outline while tracking editor ownership.
    TreeScroll(u8),
    /// Mutate the outline’s row set.
    TreeChange {
        /// Seed selecting the mutation position.
        at: u8,
        /// Insert a row when true, otherwise remove one.
        insert: bool,
    },
    /// Request focus on a selected outline row.
    TreeFocus {
        /// Seed selecting the target row.
        at: u8,
        /// Whether to cancel the pending request.
        cancel: bool,
    },
    /// Begin editing an outline row label.
    RenameRow(u8),
    /// Start or update composition in the row editor.
    ImePreedit,
    /// Commit the row editor’s IME text.
    ImeCommit,
    /// Cancel the row editor’s composition.
    ImeCancel,
    /// Dispatch a generated pointer interaction.
    Pointer(u8),
    /// Exercise tab, directional or activation key handling.
    Key(u8),
    /// Dispatch gamepad navigation using a signed input sample.
    Gamepad(i8),
    /// Present an anchored overlay with selected focus and visibility policies.
    OpenLayer {
        /// Hide the overlay if its anchor detaches.
        hide_when_detached: bool,
        /// Request focus when opening the layer.
        autofocus: bool,
    },
    /// Move the active anchor into a clipped condition.
    ClipAnchor,
    /// Detach the active overlay anchor.
    DetachAnchor,
    /// Remove the anchor and check overlay retirement.
    DeleteAnchor,
    /// Exercise repeated removal and retained state cleanup.
    RemovalStorm(u8),
    /// Update the fixture’s bound caption.
    WriteCaption(u8),
    /// Cancel the current numeric draft.
    CancelNumber,
    /// Open an overlay that tracks its anchor’s width.
    OpenMatchedLayer,
    /// Vary the size of the overlay anchor.
    ResizeAnchor(u8),
    /// Exercise competing gesture recognizers.
    GestureStorm(u8),
    /// Exercise competing input seats and disconnection.
    SeatStorm(u8),
    /// Interrupt a drag with reload and Escape.
    DragReloadEscape(u8),
    /// Filter and restore a virtualized list.
    VirtualFilterCycle(u8),
    /// Change environment preferences according to the supplied mask.
    TogglePreferences(u8),
    /// Replace the numeric host value during composition.
    ImeExternalReplace(u8),
    /// Exercise accessibility editing of the numeric field.
    AccessKitAction(u8),
    /// Replay menu hover, navigation or reopening scenarios.
    MenuChaos(u8),
    /// Exercise hover timing and toast lifecycle interactions.
    HoverToastChaos(u8),
    /// Arbitrate a gesture across nested scrolling, drawer and carousel controls.
    GestureNestChaos(u8),
    /// Exercise form receipts and range edit transactions.
    FormRangeChaos(u8),
    /// Replay seat routing and game control interactions.
    GameSeatChaos(u8),
    /// Drive PIN entry and submission.
    PinInput(u8),
    /// Exercise tab selection with generated input.
    Tabs(u8),
    /// Drive a hold gesture through completion or cancellation.
    HoldButton(u8),
    /// Reveal virtualized content through accessibility actions.
    VirtualAccessKit(u8),
    /// Advance the command palette through a generated step.
    Palette(u8),
    /// Exercise tree drag handling across row and seat changes.
    TreeRowDrag(u8),
}

impl<'a> Arbitrary<'a> for UiOp {
    fn arbitrary(input: &mut Unstructured<'a>) -> Result<Self> {
        use UiOp::*;
        let byte = |input: &mut Unstructured<'_>| Ok(input.bytes(1)?[0]);
        let flag = |input: &mut Unstructured<'_>| Ok(byte(input)? & 1 != 0);
        let opcode = byte(input)?;
        // These reserved opcodes leave the existing modulo-44 corpus encoding intact.
        match opcode {
            0xf3 => return Ok(MenuChaos(byte(input)?)),
            0xf4 => return Ok(HoverToastChaos(byte(input)?)),
            0xf5 => return Ok(GestureNestChaos(byte(input)?)),
            0xf6 => return Ok(FormRangeChaos(byte(input)?)),
            0xf7 => return Ok(GameSeatChaos(byte(input)?)),
            0xf8 => return Ok(PinInput(byte(input)?)),
            0xf9 => return Ok(Tabs(byte(input)?)),
            0xfa => return Ok(HoldButton(byte(input)?)),
            0xfb => return Ok(VirtualAccessKit(byte(input)?)),
            0xfc => return Ok(Palette(byte(input)?)),
            0xfd => return Ok(TreeRowDrag(byte(input)?)),
            _ => {}
        }
        Ok(match opcode % OP_COUNT {
            0 => Frame,
            1 => WriteNumber(byte(input)?),
            2 => TypeNumber(byte(input)?),
            3 => SubmitNumber,
            4 => SubmitAndAck(byte(input)?),
            5 => AckNumber(byte(input)?),
            6 => RejectNumber {
                keep_draft: flag(input)?,
            },
            7 => EchoNumber,
            8 => StaleReceipt,
            9 => Reload(byte(input)?),
            10 => Patch {
                width: byte(input)?,
                reject: flag(input)?,
            },
            11 => LayoutStyle(byte(input)?),
            12 => ResizeViewport(byte(input)?),
            13 => ListInsert {
                at: byte(input)?,
                height: byte(input)?,
            },
            14 => ListRemove(byte(input)?),
            15 => ListResize {
                at: byte(input)?,
                height: byte(input)?,
            },
            16 => ListScroll(byte(input)?),
            17 => ListPin(byte(input)?),
            18 => TreeScroll(byte(input)?),
            19 => TreeChange {
                at: byte(input)?,
                insert: flag(input)?,
            },
            20 => TreeFocus {
                at: byte(input)?,
                cancel: flag(input)?,
            },
            21 => RenameRow(byte(input)?),
            22 => ImePreedit,
            23 => ImeCommit,
            24 => ImeCancel,
            25 => Pointer(byte(input)?),
            26 => Key(byte(input)?),
            27 => Gamepad(byte(input)? as i8),
            28 => OpenLayer {
                hide_when_detached: flag(input)?,
                autofocus: flag(input)?,
            },
            29 => ClipAnchor,
            30 => DetachAnchor,
            31 => DeleteAnchor,
            32 => RemovalStorm(byte(input)?),
            33 => WriteCaption(byte(input)?),
            34 => CancelNumber,
            35 => OpenMatchedLayer,
            36 => ResizeAnchor(byte(input)?),
            37 => GestureStorm(byte(input)?),
            38 => SeatStorm(byte(input)?),
            39 => DragReloadEscape(byte(input)?),
            40 => VirtualFilterCycle(byte(input)?),
            41 => TogglePreferences(byte(input)?),
            42 => ImeExternalReplace(byte(input)?),
            _ => AccessKitAction(byte(input)?),
        })
    }
}

/// Decodes the same operation stream used by corpus replay. Trailing incomplete operations
/// are ignored. Each operation consumes at least one byte.
pub fn decode_ops(bytes: &[u8]) -> Vec<UiOp> {
    decoded_ops(bytes).map(|(op, _)| op).collect()
}

pub(super) type DecodedOp<'a> = (UiOp, &'a [u8]);

pub(super) fn decoded_ops(bytes: &[u8]) -> impl Iterator<Item = DecodedOp<'_>> {
    let mut input = Unstructured::new(bytes);
    std::iter::from_fn(move || {
        let start = bytes.len() - input.len();
        let op = UiOp::arbitrary(&mut input).ok()?;
        Some((op, &bytes[start..bytes.len() - input.len()]))
    })
    .take(MAX_OPS)
}

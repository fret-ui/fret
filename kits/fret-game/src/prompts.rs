//! Unified per-seat active-device binding projection for `Hotbar` and `PromptLegend`.
//!
//! Resolves keyboard/mouse, gamepad (Xbox, PlayStation, Nintendo, Steam Deck, Generic),
//! and touch glyphs from one shared per-seat `ActiveInputDevice` source so switching
//! devices updates both Hotbar key hints and `PromptLegend` chips atomically in one tick
//! without disturbing other split-screen seats.

use std::{collections::BTreeMap, sync::Arc};

use fret_base::RowKey;
use fret_core::{
    ActiveInputDevice, SeatId, SeatStamp, UiTree, UiValue, behaviors::ControllerGlyphFamily,
    value::PathId,
};
use fret_data::DataStore;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::stack::PromptDevice;

/// Controller glyph family used when a seat's active input device is `ActiveInputDevice::Gamepad`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GamepadGlyphStyle {
    /// Use Xbox button names for face and shoulder controls.
    #[default]
    Xbox,
    /// Use PlayStation face symbols and shoulder labels.
    PlayStation,
    /// Use Nintendo button placement and names.
    Nintendo,
    /// Use the Steam Deck controller glyph family.
    SteamDeck,
    /// Use controller hints without a platform-specific family.
    Generic,
}

impl GamepadGlyphStyle {
    /// Converts Core's `ControllerGlyphFamily` into a gamepad glyph style.
    pub const fn from_controller_glyph_family(family: ControllerGlyphFamily) -> Option<Self> {
        match family {
            ControllerGlyphFamily::Xbox => Some(Self::Xbox),
            ControllerGlyphFamily::PlayStation => Some(Self::PlayStation),
            ControllerGlyphFamily::Nintendo => Some(Self::Nintendo),
            ControllerGlyphFamily::SteamDeck => Some(Self::SteamDeck),
            ControllerGlyphFamily::Kbm | ControllerGlyphFamily::Touch => None,
        }
    }

    /// Converts to Core's `ControllerGlyphFamily` when a direct family variant exists.
    pub const fn to_controller_glyph_family(self) -> Option<ControllerGlyphFamily> {
        match self {
            Self::Xbox => Some(ControllerGlyphFamily::Xbox),
            Self::PlayStation => Some(ControllerGlyphFamily::PlayStation),
            Self::Nintendo => Some(ControllerGlyphFamily::Nintendo),
            Self::SteamDeck => Some(ControllerGlyphFamily::SteamDeck),
            Self::Generic => None,
        }
    }
}

/// Active prompt device resolved for a single seat, matching `@fret_ui/game::PromptDevice`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SeatPromptDevice {
    /// Show the keyboard or mouse binding.
    #[default]
    KeyboardMouse,
    /// Resolve controller hints using the specified glyph family.
    Gamepad(GamepadGlyphStyle),
    /// Prefer the touch-specific prompt when available.
    Touch,
}

impl SeatPromptDevice {
    /// Resolves the seat's prompt device directly from `UiTree`.
    pub fn for_seat(tree: &UiTree, seat: SeatId) -> Self {
        Self::for_seat_with_gamepad_style(tree, seat, None)
    }

    /// Resolves the seat's prompt device from `UiTree`, honoring an optional `GamepadGlyphStyle`
    /// (such as [`GamepadGlyphStyle::Generic`]) when the seat is actively using a gamepad.
    pub fn for_seat_with_gamepad_style(
        tree: &UiTree,
        seat: SeatId,
        gamepad_style: Option<GamepadGlyphStyle>,
    ) -> Self {
        match tree.active_input_device_for_seat(seat) {
            ActiveInputDevice::Gamepad => {
                let style = gamepad_style
                    .or_else(|| {
                        GamepadGlyphStyle::from_controller_glyph_family(
                            tree.controller_glyph_family_for_seat(seat),
                        )
                    })
                    .unwrap_or_default();
                Self::Gamepad(style)
            }
            ActiveInputDevice::Touch => Self::Touch,
            ActiveInputDevice::Mouse
            | ActiveInputDevice::Keyboard
            | ActiveInputDevice::Stylus
            | ActiveInputDevice::Ray3D => Self::KeyboardMouse,
        }
    }

    /// Returns the underlying `ActiveInputDevice` modality.
    pub const fn active_input_device(self) -> ActiveInputDevice {
        match self {
            Self::KeyboardMouse => ActiveInputDevice::Keyboard,
            Self::Gamepad(_) => ActiveInputDevice::Gamepad,
            Self::Touch => ActiveInputDevice::Touch,
        }
    }

    /// Converts to `stack::PromptDevice` for compatibility with `ActivatableStack` / `InputActionBar`.
    pub const fn stack_device(self) -> PromptDevice {
        match self {
            Self::KeyboardMouse => PromptDevice::KeyboardMouse,
            Self::Gamepad(GamepadGlyphStyle::Xbox | GamepadGlyphStyle::Generic) => {
                PromptDevice::GamepadXbox
            }
            Self::Gamepad(GamepadGlyphStyle::PlayStation) => PromptDevice::GamepadPlayStation,
            Self::Gamepad(GamepadGlyphStyle::Nintendo) => PromptDevice::GamepadSwitch,
            Self::Gamepad(GamepadGlyphStyle::SteamDeck) => PromptDevice::GamepadSteamDeck,
            Self::Touch => PromptDevice::Touch,
        }
    }

    /// Returns the `@fret_ui/game::PromptDevice` enum discriminant for `PromptLegend(device: ...)`.
    pub const fn prompt_legend_discriminant(self) -> u64 {
        match self {
            Self::KeyboardMouse => 0,
            Self::Gamepad(GamepadGlyphStyle::Xbox) => 2,
            Self::Gamepad(GamepadGlyphStyle::PlayStation) => 3,
            Self::Gamepad(GamepadGlyphStyle::Nintendo) => 4,
            Self::Gamepad(GamepadGlyphStyle::SteamDeck) => 5,
            Self::Gamepad(GamepadGlyphStyle::Generic) => 6,
            Self::Touch => 7,
        }
    }

    /// Encodes this device as a `UiValue` for `PromptLegend(device: ...)`.
    pub fn prompt_legend_value(self) -> UiValue {
        UiValue::U64(self.prompt_legend_discriminant())
    }

    /// Maps canonical Xbox button notation into this device's displayed glyph, matching
    /// `@fret_ui/game::prompt_glyph`.
    pub fn resolve_glyph<'a>(
        self,
        keyboard: &'a str,
        gamepad: &'a str,
        touch: Option<&'a str>,
    ) -> &'a str {
        match self {
            Self::KeyboardMouse => keyboard,
            Self::Touch => touch.unwrap_or("Tap"),
            Self::Gamepad(GamepadGlyphStyle::Xbox) => gamepad,
            Self::Gamepad(GamepadGlyphStyle::PlayStation) => match gamepad {
                "Y" => "△",
                "A" => "×",
                "B" => "○",
                "X" => "□",
                "LT" => "L2",
                "RT" => "R2",
                "LB" => "L1",
                "RB" => "R1",
                _ => gamepad,
            },
            Self::Gamepad(GamepadGlyphStyle::Nintendo) => match gamepad {
                "Y" => "X",
                "A" => "B",
                "B" => "A",
                "X" => "Y",
                "LT" => "ZL",
                "RT" => "ZR",
                "LB" => "L",
                "RB" => "R",
                _ => gamepad,
            },
            Self::Gamepad(GamepadGlyphStyle::SteamDeck) => match gamepad {
                "LT" => "L2",
                "RT" => "R2",
                "LB" => "L1",
                "RB" => "R1",
                _ => gamepad,
            },
            Self::Gamepad(GamepadGlyphStyle::Generic) => match gamepad {
                "LT" => "Left",
                "RT" => "Right",
                "Y" => "North",
                "A" => "South",
                "B" => "East",
                "X" => "West",
                _ => gamepad,
            },
        }
    }
}

/// A canonical action binding shared between Hotbar slots and `PromptLegend` chips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedBinding {
    id: RowKey,
    action_label: SmolStr,
    keyboard: SmolStr,
    gamepad: SmolStr,
    touch: Option<SmolStr>,
    gamepad_overrides: SmallVec<[(GamepadGlyphStyle, SmolStr); 2]>,
    custom_touch: bool,
    custom_generic: bool,
    in_hotbar: bool,
    in_legend: bool,
}

impl UnifiedBinding {
    /// Creates a binding displayed in `PromptLegend` by default (`in_hotbar = false`, `in_legend = true`).
    pub fn new(
        id: impl Into<RowKey>,
        action_label: impl Into<SmolStr>,
        keyboard: impl Into<SmolStr>,
        gamepad: impl Into<SmolStr>,
    ) -> Self {
        Self {
            id: id.into(),
            action_label: action_label.into(),
            keyboard: keyboard.into(),
            gamepad: gamepad.into(),
            touch: None,
            gamepad_overrides: SmallVec::new(),
            custom_touch: false,
            custom_generic: false,
            in_hotbar: false,
            in_legend: true,
        }
    }

    /// Creates a binding projected into both `Hotbar` slots and `PromptLegend` by default.
    pub fn hotbar_slot(
        id: impl Into<RowKey>,
        action_label: impl Into<SmolStr>,
        keyboard: impl Into<SmolStr>,
        gamepad: impl Into<SmolStr>,
    ) -> Self {
        Self::new(id, action_label, keyboard, gamepad).with_in_hotbar(true)
    }

    /// Resolve natural-language hints when creating bindings or changing locale.
    /// Explicit touch and gamepad overrides always take precedence.
    #[must_use]
    pub fn with_prompt_labels(mut self, mut translate: impl FnMut(&str) -> SmolStr) -> Self {
        if !self.custom_touch {
            self.touch = Some(translate("fret-ui-game-prompt-tap"));
        }
        if !self.custom_generic {
            let key = match self.gamepad.as_str() {
                "LT" => "fret-ui-game-prompt-left",
                "RT" => "fret-ui-game-prompt-right",
                "Y" => "fret-ui-game-prompt-north",
                "A" => "fret-ui-game-prompt-south",
                "B" => "fret-ui-game-prompt-east",
                "X" => "fret-ui-game-prompt-west",
                _ => return self,
            };
            self.set_gamepad_glyph(GamepadGlyphStyle::Generic, translate(key));
        }
        self
    }

    /// Supplies a custom touch hint glyph instead of `"Tap"`.
    #[must_use]
    pub fn with_touch(mut self, glyph: impl Into<SmolStr>) -> Self {
        self.custom_touch = true;
        self.touch = Some(glyph.into());
        self
    }

    /// Overrides the glyph displayed for one gamepad family (useful for custom chords like `"L1+△"`).
    #[must_use]
    pub fn with_gamepad_override(
        mut self,
        style: GamepadGlyphStyle,
        glyph: impl Into<SmolStr>,
    ) -> Self {
        self.custom_generic |= style == GamepadGlyphStyle::Generic;
        self.set_gamepad_glyph(style, glyph.into());
        self
    }

    fn set_gamepad_glyph(&mut self, style: GamepadGlyphStyle, glyph: SmolStr) {
        if let Some((_, existing)) = self
            .gamepad_overrides
            .iter_mut()
            .find(|(existing_style, _)| *existing_style == style)
        {
            *existing = glyph;
        } else {
            self.gamepad_overrides.push((style, glyph));
        }
    }

    /// Controls whether this binding projects a `Hotbar` slot key hint.
    #[must_use]
    pub fn with_in_hotbar(mut self, enabled: bool) -> Self {
        self.in_hotbar = enabled;
        self
    }

    /// Controls whether this binding projects a `PromptLegend` entry.
    #[must_use]
    pub fn with_in_legend(mut self, enabled: bool) -> Self {
        self.in_legend = enabled;
        self
    }

    /// Returns the stable row key shared by the slot and legend projections.
    pub fn id(&self) -> &RowKey {
        &self.id
    }

    /// Borrows the action description shown beside the binding.
    pub fn action_label(&self) -> &str {
        self.action_label.as_str()
    }

    /// Returns the key or mouse hint for this action.
    pub fn keyboard(&self) -> &str {
        self.keyboard.as_str()
    }

    /// Returns the gamepad hint before any family-specific override.
    pub fn gamepad(&self) -> &str {
        self.gamepad.as_str()
    }

    /// Returns the optional hint for a touch interaction.
    pub fn touch(&self) -> Option<&str> {
        self.touch.as_deref()
    }

    /// Reports whether the action contributes a hotbar slot hint.
    pub fn in_hotbar(&self) -> bool {
        self.in_hotbar
    }

    /// Reports whether the action contributes a legend row.
    pub fn in_legend(&self) -> bool {
        self.in_legend
    }

    /// Resolves the displayed glyph for `device`, honoring any explicit per-family override.
    pub fn glyph_for(&self, device: SeatPromptDevice) -> &str {
        if let SeatPromptDevice::Gamepad(style) = device
            && let Some((_, glyph)) = self
                .gamepad_overrides
                .iter()
                .find(|(override_style, _)| *override_style == style)
        {
            return glyph.as_str();
        }
        device.resolve_glyph(
            self.keyboard.as_str(),
            self.gamepad.as_str(),
            self.touch.as_deref(),
        )
    }

    fn legend_gamepad_for(&self, device: SeatPromptDevice) -> &str {
        if let SeatPromptDevice::Gamepad(style) = device
            && let Some((_, glyph)) = self
                .gamepad_overrides
                .iter()
                .find(|(override_style, _)| *override_style == style)
        {
            return glyph.as_str();
        }
        self.gamepad.as_str()
    }
}

/// Projected Hotbar slot key hint for a single seat's active device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotbarSlotBinding {
    id: RowKey,
    label: SmolStr,
    binding: SmolStr,
}

impl HotbarSlotBinding {
    /// Identifies the source binding for this hotbar slot.
    pub fn id(&self) -> &RowKey {
        &self.id
    }

    /// Returns the slot's action name independently of its key hint.
    pub fn label(&self) -> &str {
        self.label.as_str()
    }

    /// Resolved key or button hint string for `HotbarSlot.binding`.
    pub fn binding(&self) -> &str {
        self.binding.as_str()
    }

    /// Builds a default idle `@fret_ui/hud_recipes::HotbarSlot` record with this resolved binding.
    pub fn to_hotbar_slot_value(&self) -> UiValue {
        UiValue::Object(Arc::new(self.base_hotbar_slot_map()))
    }

    fn base_hotbar_slot_map(&self) -> BTreeMap<SmolStr, UiValue> {
        let mut fields = BTreeMap::new();
        fields.insert(SmolStr::new_static("id"), self.id.to_value());
        fields.insert(
            SmolStr::new_static("label"),
            UiValue::from(self.label.as_str()),
        );
        fields.insert(SmolStr::new_static("disabled"), UiValue::Bool(false));
        fields.insert(SmolStr::new_static("cooldown"), UiValue::F64(0.0));
        fields.insert(
            SmolStr::new_static("binding"),
            if self.binding.is_empty() {
                UiValue::Null
            } else {
                UiValue::from(self.binding.as_str())
            },
        );
        // Extern records include every field, including nullable slot decorations.
        for name in ["cooldown_text", "count"] {
            fields.insert(SmolStr::new_static(name), UiValue::Null);
        }
        fields.insert(
            SmolStr::new_static("insufficient_resource"),
            UiValue::Bool(false),
        );
        fields
    }
}

/// Projected `PromptLegend` entry for a single seat's active device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptLegendEntry {
    id: RowKey,
    action_label: SmolStr,
    keyboard: SmolStr,
    gamepad: SmolStr,
    active_glyph: SmolStr,
}

impl PromptLegendEntry {
    /// Identifies the binding represented by this legend row.
    pub fn id(&self) -> &RowKey {
        &self.id
    }

    /// Returns the action description paired with the displayed glyph.
    pub fn action_label(&self) -> &str {
        self.action_label.as_str()
    }

    /// Returns the keyboard or mouse hint retained in the legend.
    pub fn keyboard(&self) -> &str {
        self.keyboard.as_str()
    }

    /// Returns the controller hint with any applicable family override.
    pub fn gamepad(&self) -> &str {
        self.gamepad.as_str()
    }

    /// Resolved glyph displayed for the seat's active device.
    pub fn active_glyph(&self) -> &str {
        self.active_glyph.as_str()
    }

    /// Builds a `@fret_ui/game::PromptBinding` record ready for `PromptLegend(prompts: ...)`.
    pub fn to_prompt_binding_value(&self) -> UiValue {
        let mut fields = BTreeMap::new();
        fields.insert(SmolStr::new_static("id"), self.id.to_value());
        fields.insert(
            SmolStr::new_static("action_label"),
            UiValue::from(self.action_label.as_str()),
        );
        fields.insert(
            SmolStr::new_static("keyboard"),
            UiValue::from(self.keyboard.as_str()),
        );
        fields.insert(
            SmolStr::new_static("gamepad"),
            UiValue::from(self.gamepad.as_str()),
        );
        fields.insert("active_glyph".into(), self.active_glyph.as_str().into());
        UiValue::Object(Arc::new(fields))
    }
}

/// Atomic per-seat projection supplying both `Hotbar` key hints and `PromptLegend` glyphs
/// from one shared `ActiveInputDevice` snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveDevicePrompts {
    seat: SeatId,
    active_device: ActiveInputDevice,
    prompt_device: SeatPromptDevice,
    hotbar: Vec<HotbarSlotBinding>,
    legend: Vec<PromptLegendEntry>,
}

impl ActiveDevicePrompts {
    /// Identifies the seat whose bindings were projected.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Returns the input device reported by Core for this projection.
    pub fn active_device(&self) -> ActiveInputDevice {
        self.active_device
    }

    /// Returns the resolved prompt family including gamepad style.
    pub fn prompt_device(&self) -> SeatPromptDevice {
        self.prompt_device
    }

    /// Encodes `prompt_device` as the `PromptDevice` enum `UiValue` for `PromptLegend(device: ...)`.
    pub fn prompt_legend_device_value(&self) -> UiValue {
        self.prompt_device.prompt_legend_value()
    }

    /// Projected Hotbar slot key hints in binding order.
    pub fn hotbar_bindings(&self) -> &[HotbarSlotBinding] {
        &self.hotbar
    }

    /// Looks up the active-device key/button hint for one Hotbar slot by `RowKey`.
    pub fn hotbar_binding_for(&self, id: &RowKey) -> Option<&str> {
        self.hotbar
            .iter()
            .find(|slot| &slot.id == id)
            .map(HotbarSlotBinding::binding)
    }

    /// Projected `PromptLegend` entries in binding order.
    pub fn legend_entries(&self) -> &[PromptLegendEntry] {
        &self.legend
    }

    /// Looks up one `PromptLegend` entry by `RowKey`.
    pub fn legend_entry_for(&self, id: &RowKey) -> Option<&PromptLegendEntry> {
        self.legend.iter().find(|entry| &entry.id == id)
    }

    /// Builds a `UiValue::List` of `@fret_ui/hud_recipes::HotbarSlot` records.
    pub fn hotbar_slots_value(&self) -> UiValue {
        UiValue::List(
            self.hotbar
                .iter()
                .map(HotbarSlotBinding::to_hotbar_slot_value)
                .collect(),
        )
    }

    /// Builds a `UiValue::List` of `HotbarSlot` records while allowing the host to merge live
    /// combat state (`cooldown`, `count`, `disabled`, `insufficient_resource`, etc.) per slot.
    pub fn hotbar_slots_value_with(
        &self,
        mut customize: impl FnMut(&HotbarSlotBinding, &mut BTreeMap<SmolStr, UiValue>),
    ) -> UiValue {
        UiValue::List(
            self.hotbar
                .iter()
                .map(|slot| {
                    let mut map = slot.base_hotbar_slot_map();
                    customize(slot, &mut map);
                    UiValue::Object(Arc::new(map))
                })
                .collect(),
        )
    }

    /// Builds a `UiValue::List` of `@fret_ui/game::PromptBinding` records.
    pub fn legend_prompts_value(&self) -> UiValue {
        UiValue::List(
            self.legend
                .iter()
                .map(PromptLegendEntry::to_prompt_binding_value)
                .collect(),
        )
    }

    /// Atomically publishes this seat's `PromptLegend` device, optional `Hotbar` slots, and
    /// optional `PromptLegend` bindings into `DataStore` so both controls update in one flush.
    pub fn publish_to_store(
        &self,
        store: &mut DataStore,
        device_path: PathId,
        hotbar_slots_path: Option<PathId>,
        legend_prompts_path: Option<PathId>,
    ) -> bool {
        let mut changed = store.set(device_path, self.prompt_legend_device_value());
        if let Some(path) = hotbar_slots_path {
            // A live bar owns its order, occupants and combat metadata. Seed only an uninitialized path.
            let slots = match store.get(path) {
                Some(UiValue::List(slots)) => UiValue::List(
                    slots
                        .iter()
                        .map(|slot| {
                            let UiValue::Object(fields) = slot else {
                                return slot.clone();
                            };
                            let Some(hint) = self
                                .hotbar
                                .iter()
                                .find(|hint| fields.get("id") == Some(&hint.id.to_value()))
                            else {
                                return slot.clone();
                            };
                            let mut fields = fields.as_ref().clone();
                            fields.insert(
                                "binding".into(),
                                if hint.binding.is_empty() {
                                    UiValue::Null
                                } else {
                                    hint.binding().into()
                                },
                            );
                            UiValue::Object(Arc::new(fields))
                        })
                        .collect(),
                ),
                _ => self.hotbar_slots_value(),
            };
            changed |= store.set(path, slots);
        }
        if let Some(path) = legend_prompts_path {
            changed |= store.set(path, self.legend_prompts_value());
        }
        changed
    }
}

#[derive(Debug, Clone)]
struct SeatOverride {
    stamp: SeatStamp,
    tree: fret_core::TreeId,
    style: Option<GamepadGlyphStyle>,
    custom_bindings: Option<Vec<UnifiedBinding>>,
}

/// Shared per-seat active-device binding registry projecting both `Hotbar` slot key hints
/// and `PromptLegend` entries from Core's per-seat `ActiveInputDevice`.
#[derive(Debug, Default, Clone)]
pub struct SeatBindingMap {
    bindings: Vec<UnifiedBinding>,
    seats: FxHashMap<SeatId, SeatOverride>,
}

impl SeatBindingMap {
    /// Creates an empty shared binding list with no per-seat overrides.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the default shared binding list used by all seats without custom bindings.
    pub fn set_bindings(&mut self, bindings: impl IntoIterator<Item = UnifiedBinding>) {
        self.bindings.clear();
        self.bindings.extend(bindings);
    }

    /// Appends or replaces a default shared binding by `RowKey`.
    pub fn add_binding(&mut self, binding: UnifiedBinding) {
        if let Some(existing) = self.bindings.iter_mut().find(|old| old.id == binding.id) {
            *existing = binding;
        } else {
            self.bindings.push(binding);
        }
    }

    /// Returns the default shared bindings.
    pub fn bindings(&self) -> &[UnifiedBinding] {
        &self.bindings
    }

    /// Sets custom bindings for a single seat without affecting other seats.
    pub fn set_seat_bindings(
        &mut self,
        tree: &UiTree,
        seat: SeatId,
        bindings: impl IntoIterator<Item = UnifiedBinding>,
    ) {
        let entry = self.seat_override_mut(tree, seat);
        entry.custom_bindings = Some(bindings.into_iter().collect());
    }

    /// Clears any custom bindings for `seat`, falling back to the default shared bindings.
    pub fn clear_seat_bindings(&mut self, seat: SeatId) {
        if let Some(entry) = self.seats.get_mut(&seat) {
            entry.custom_bindings = None;
        }
    }

    /// Configures a seat's gamepad glyph style (Xbox, PlayStation, Nintendo, Steam Deck, or Generic)
    /// without altering other seats or changing the seat's active input device.
    pub fn set_seat_gamepad_style(
        &mut self,
        tree: &mut UiTree,
        seat: SeatId,
        style: GamepadGlyphStyle,
    ) {
        if let Some(family) = style.to_controller_glyph_family() {
            tree.set_controller_glyph_family_for_seat(seat, family);
        }
        let entry = self.seat_override_mut(tree, seat);
        entry.style = Some(style);
    }

    /// Returns the gamepad glyph style that applies when `seat` uses a gamepad.
    pub fn seat_gamepad_style(&self, tree: &UiTree, seat: SeatId) -> GamepadGlyphStyle {
        if let Some(style) = self.configured_style(tree, seat) {
            return style;
        }
        GamepadGlyphStyle::from_controller_glyph_family(tree.controller_glyph_family_for_seat(seat))
            .unwrap_or_default()
    }

    /// Switches one seat's active input device in Core without touching any other seat.
    pub fn set_seat_device(&mut self, tree: &mut UiTree, seat: SeatId, device: ActiveInputDevice) {
        tree.record_active_input_device(seat, device);
    }

    /// Reads the seat's current `ActiveInputDevice` directly from Core.
    pub fn active_device_for_seat(&self, tree: &UiTree, seat: SeatId) -> ActiveInputDevice {
        tree.active_input_device_for_seat(seat)
    }

    /// Resolves the seat's active prompt device (including `GamepadGlyphStyle::Generic`).
    pub fn prompt_device_for_seat(&self, tree: &UiTree, seat: SeatId) -> SeatPromptDevice {
        SeatPromptDevice::for_seat_with_gamepad_style(tree, seat, self.configured_style(tree, seat))
    }

    /// Projects both Hotbar slot key hints and `PromptLegend` entries for `seat` atomically.
    pub fn project_seat(&mut self, tree: &UiTree, seat: SeatId) -> ActiveDevicePrompts {
        let mut out = ActiveDevicePrompts::default();
        self.project_seat_into(tree, seat, &mut out);
        out
    }

    /// Projects into a caller-reused [`ActiveDevicePrompts`] buffer to avoid steady-state reallocations.
    pub fn project_seat_into(
        &mut self,
        tree: &UiTree,
        seat: SeatId,
        out: &mut ActiveDevicePrompts,
    ) {
        self.prune_retired_seats(tree);
        let active_device = tree.active_input_device_for_seat(seat);
        let prompt_device = self.prompt_device_for_seat(tree, seat);
        let bindings = self
            .seats
            .get(&seat)
            .filter(|entry| entry.tree == tree.id() && tree.is_seat_stamp_live(entry.stamp))
            .and_then(|entry| entry.custom_bindings.as_deref())
            .unwrap_or(&self.bindings);

        out.seat = seat;
        out.active_device = active_device;
        out.prompt_device = prompt_device;
        out.hotbar.clear();
        out.legend.clear();

        for binding in bindings {
            let active_glyph = binding.glyph_for(prompt_device);
            if binding.in_hotbar {
                out.hotbar.push(HotbarSlotBinding {
                    id: binding.id.clone(),
                    label: binding.action_label.clone(),
                    binding: SmolStr::new(active_glyph),
                });
            }
            if binding.in_legend {
                out.legend.push(PromptLegendEntry {
                    id: binding.id.clone(),
                    action_label: binding.action_label.clone(),
                    keyboard: binding.keyboard.clone(),
                    gamepad: SmolStr::new(binding.legend_gamepad_for(prompt_device)),
                    active_glyph: SmolStr::new(active_glyph),
                });
            }
        }
    }

    /// Drops stale per-seat overrides whose `SeatStamp` has been retired by Core.
    pub fn prune_retired_seats(&mut self, tree: &UiTree) {
        self.seats
            .retain(|_, entry| entry.tree == tree.id() && tree.is_seat_stamp_live(entry.stamp));
    }

    fn configured_style(&self, tree: &UiTree, seat: SeatId) -> Option<GamepadGlyphStyle> {
        self.seats
            .get(&seat)
            .filter(|entry| entry.tree == tree.id() && tree.is_seat_stamp_live(entry.stamp))
            .and_then(|entry| entry.style)
    }

    fn seat_override_mut(&mut self, tree: &UiTree, seat: SeatId) -> &mut SeatOverride {
        let stamp = tree.seat_stamp(seat);
        let entry = self.seats.entry(seat).or_insert_with(|| SeatOverride {
            stamp,
            tree: tree.id(),
            style: None,
            custom_bindings: None,
        });
        if entry.tree != tree.id() || entry.stamp != stamp {
            *entry = SeatOverride {
                stamp,
                tree: tree.id(),
                style: None,
                custom_bindings: None,
            };
        }
        entry
    }
}

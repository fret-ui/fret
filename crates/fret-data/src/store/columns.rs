use std::{
    mem,
    sync::{Arc, OnceLock},
};

use fret_render::Color;
use zeroize::Zeroize;

use crate::value::{UiValue, ValueKind};

const VIEW_PAGE: usize = 16;
type ScalarViews = [OnceLock<UiValue>; VIEW_PAGE];

#[derive(Clone, Copy)]
enum Location {
    Null,
    Bool(u32),
    Int(u32),
    Float(u32),
    Color(u32),
    Value(u32),
    Shared(u32),
    Format(u32),
}

#[derive(Default)]
struct Column<T> {
    data: Vec<T>,
    free: Vec<u32>,
}

impl<T: Default> Column<T> {
    fn insert(&mut self, value: T) -> u32 {
        if let Some(index) = self.free.pop() {
            *self.get_mut(index) = value;
            index
        } else {
            let index = self.data.len() as u32;
            self.data.push(value);
            index
        }
    }

    fn remove(&mut self, index: u32) -> T {
        self.free.push(index);
        mem::take(self.get_mut(index))
    }

    fn get(&self, index: u32) -> &T {
        &self.data[index as usize]
    }

    fn get_mut(&mut self, index: u32) -> &mut T {
        &mut self.data[index as usize]
    }
}

#[derive(Default)]
struct Formatted {
    text: String,
    view: OnceLock<UiValue>,
}

impl Drop for Formatted {
    fn drop(&mut self) {
        let mut bytes = mem::take(&mut self.text).into_bytes();
        let cap = bytes.capacity();
        bytes.resize(cap, 0);
        bytes.as_mut_slice().zeroize();
    }
}

impl Formatted {
    fn view(&self) -> &UiValue {
        self.view
            .get_or_init(|| UiValue::Str(Arc::from(self.text.as_str())))
    }
}

pub(super) struct SavedValue {
    pub(super) value: UiValue,
    formatted: bool,
    shared: Option<Arc<UiValue>>,
}

#[derive(Default)]
pub(crate) struct ValueColumns {
    locations: Vec<Location>,
    bools: Column<bool>,
    ints: Column<i64>,
    floats: Column<f64>,
    colors: Column<Color>,
    values: Column<UiValue>,
    shared: Column<Option<Arc<UiValue>>>,
    formats: Column<Formatted>,
    // The borrowed UiValue API materializes scalar views only for pages with legacy readers.
    views: Vec<OnceLock<Box<ScalarViews>>>,
}

impl ValueColumns {
    pub(super) fn with_locale() -> Self {
        let mut values = Self::default();
        values.push(UiValue::I64(0));
        values
    }

    pub(crate) fn len(&self) -> usize {
        self.locations.len()
    }

    pub(super) fn push(&mut self, value: UiValue) {
        if self.len().is_multiple_of(VIEW_PAGE) {
            self.views.push(OnceLock::new());
        }
        let location = self.insert(value);
        self.locations.push(location);
    }

    fn insert(&mut self, value: UiValue) -> Location {
        match value {
            UiValue::Null => Location::Null,
            UiValue::Bool(value) => Location::Bool(self.bools.insert(value)),
            UiValue::I64(value) => Location::Int(self.ints.insert(value)),
            UiValue::F64(value) => Location::Float(self.floats.insert(value)),
            UiValue::Color(value) => Location::Color(self.colors.insert(value)),
            value => Location::Value(self.values.insert(value)),
        }
    }

    fn scalar(&self, location: Location) -> Option<UiValue> {
        Some(match location {
            Location::Bool(index) => UiValue::Bool(*self.bools.get(index)),
            Location::Int(index) => UiValue::I64(*self.ints.get(index)),
            Location::Float(index) => UiValue::F64(*self.floats.get(index)),
            Location::Color(index) => UiValue::Color(*self.colors.get(index)),
            Location::Null | Location::Value(_) | Location::Shared(_) | Location::Format(_) => {
                return None;
            }
        })
    }

    pub(crate) fn get(&self, index: usize) -> Option<&UiValue> {
        Some(match *self.locations.get(index)? {
            Location::Null => &UiValue::Null,
            Location::Value(slot) => self.values.get(slot),
            Location::Shared(slot) => self.shared.get(slot).as_deref()?,
            Location::Format(slot) => self.formats.get(slot).view(),
            scalar => self.views[index / VIEW_PAGE]
                .get_or_init(|| Box::new(ScalarViews::default()))[index % VIEW_PAGE]
                .get_or_init(|| self.scalar(scalar).unwrap_or_default()),
        })
    }

    pub(crate) fn owned(&self, index: usize) -> Option<UiValue> {
        self.scalar(*self.locations.get(index)?)
            .or_else(|| self.get(index).cloned())
    }

    pub(crate) fn text(&self, index: usize) -> Option<&str> {
        match self.locations[index] {
            Location::Format(slot) => Some(&self.formats.get(slot).text),
            Location::Value(slot) => self.values.get(slot).as_str(),
            Location::Shared(slot) => self.shared.get(slot).as_deref()?.as_str(),
            _ => None,
        }
    }

    pub(super) fn kind(&self, index: usize) -> ValueKind {
        match self.locations[index] {
            Location::Null => ValueKind::Null,
            Location::Bool(_) => ValueKind::Bool,
            Location::Int(_) => ValueKind::I64,
            Location::Float(_) => ValueKind::F64,
            Location::Color(_) => ValueKind::Color,
            Location::Format(_) => ValueKind::Str,
            Location::Value(slot) => crate::expr::value_kind(self.values.get(slot)),
            Location::Shared(slot) => self
                .shared
                .get(slot)
                .as_deref()
                .map_or(ValueKind::Null, crate::expr::value_kind),
        }
    }

    pub(super) fn unboxed(&self, index: usize) -> Option<UiValue> {
        self.scalar(self.locations[index])
    }

    pub(super) fn equals(
        &self,
        index: usize,
        value: &UiValue,
        compare: impl FnOnce(&UiValue, &UiValue) -> bool,
    ) -> bool {
        match (self.locations[index], value) {
            (Location::Null, UiValue::Null) => true,
            (Location::Bool(slot), UiValue::Bool(value)) => self.bools.get(slot) == value,
            (Location::Int(slot), UiValue::I64(value)) => self.ints.get(slot) == value,
            (Location::Float(slot), UiValue::F64(value)) => {
                UiValue::F64(*self.floats.get(slot)) == UiValue::F64(*value)
            }
            (Location::Color(slot), UiValue::Color(value)) => {
                UiValue::Color(*self.colors.get(slot)) == UiValue::Color(*value)
            }
            (Location::Format(slot), UiValue::Str(value)) => {
                self.formats.get(slot).text == value.as_ref()
            }
            (Location::Value(slot), value) => compare(self.values.get(slot), value),
            (Location::Shared(slot), value) => self
                .shared
                .get(slot)
                .as_deref()
                .is_some_and(|old| compare(old, value)),
            _ => false,
        }
    }

    pub(super) fn shared(&self, index: usize) -> Option<&Arc<UiValue>> {
        let Location::Shared(slot) = self.locations[index] else {
            return None;
        };
        self.shared.get(slot).as_ref()
    }

    pub(super) fn inherit(&mut self, index: usize, value: Arc<UiValue>) -> UiValue {
        self.invalidate_view(index);
        if let Location::Shared(slot) = self.locations[index] {
            return self
                .shared
                .get_mut(slot)
                .replace(value)
                .map(Arc::unwrap_or_clone)
                .unwrap_or_default();
        }
        let old = self.remove(self.locations[index]);
        self.locations[index] = Location::Shared(self.shared.insert(Some(value)));
        old
    }

    pub(super) fn dynamic_mut(&mut self, index: usize) -> Option<&mut UiValue> {
        if let Some(value) = self.shared(index) {
            self.replace(index, value.as_ref().clone());
        }
        let Location::Value(slot) = self.locations[index] else {
            return None;
        };
        Some(self.values.get_mut(slot))
    }

    fn invalidate_view(&mut self, index: usize) {
        if let Some(page) = self.views[index / VIEW_PAGE].get_mut() {
            page[index % VIEW_PAGE].take();
        }
    }

    fn remove(&mut self, location: Location) -> UiValue {
        match location {
            Location::Null => UiValue::Null,
            Location::Bool(slot) => UiValue::Bool(self.bools.remove(slot)),
            Location::Int(slot) => UiValue::I64(self.ints.remove(slot)),
            Location::Float(slot) => UiValue::F64(self.floats.remove(slot)),
            Location::Color(slot) => UiValue::Color(self.colors.remove(slot)),
            Location::Value(slot) => self.values.remove(slot),
            Location::Shared(slot) => self
                .shared
                .remove(slot)
                .map(Arc::unwrap_or_clone)
                .unwrap_or_default(),
            Location::Format(slot) => {
                let mut text = self.formats.remove(slot);
                text.view
                    .take()
                    .unwrap_or_else(|| UiValue::Str(Arc::from(text.text.as_str())))
            }
        }
    }

    pub(super) fn replace(&mut self, index: usize, value: UiValue) -> UiValue {
        self.invalidate_view(index);
        match (self.locations[index], value) {
            (Location::Bool(slot), UiValue::Bool(value)) => {
                UiValue::Bool(mem::replace(self.bools.get_mut(slot), value))
            }
            (Location::Int(slot), UiValue::I64(value)) => {
                UiValue::I64(mem::replace(self.ints.get_mut(slot), value))
            }
            (Location::Float(slot), UiValue::F64(value)) => {
                UiValue::F64(mem::replace(self.floats.get_mut(slot), value))
            }
            (Location::Color(slot), UiValue::Color(value)) => {
                UiValue::Color(mem::replace(self.colors.get_mut(slot), value))
            }
            (Location::Value(slot), value)
                if !matches!(
                    value,
                    UiValue::Null
                        | UiValue::Bool(_)
                        | UiValue::I64(_)
                        | UiValue::F64(_)
                        | UiValue::Color(_)
                ) =>
            {
                mem::replace(self.values.get_mut(slot), value)
            }
            (location, value) => {
                let old = self.remove(location);
                self.locations[index] = self.insert(value);
                old
            }
        }
    }

    pub(super) fn take_formatted_text(&mut self, index: usize) -> Option<String> {
        let Location::Format(slot) = *self.locations.get(index)? else {
            return None;
        };
        self.invalidate_view(index);
        self.locations[index] = Location::Null;
        let mut formatted = self.formats.remove(slot);
        Some(mem::take(&mut formatted.text))
    }

    pub(super) fn set_text(&mut self, index: usize, text: &str) {
        self.write_text(index, text);
    }

    fn write_text(&mut self, index: usize, text: &str) -> &mut Formatted {
        let slot = match self.locations[index] {
            Location::Format(slot) => slot,
            old => {
                self.invalidate_view(index);
                self.remove(old);
                let slot = self.formats.insert(Formatted::default());
                self.locations[index] = Location::Format(slot);
                slot
            }
        };
        let formatted = self.formats.get_mut(slot);
        formatted.view.take();
        formatted.text.clear();
        formatted.text.push_str(text);
        formatted
    }

    pub(super) fn save(&self, index: usize) -> Option<SavedValue> {
        Some(SavedValue {
            value: self.owned(index)?,
            shared: self.shared(index).cloned(),
            formatted: matches!(self.locations[index], Location::Format(_)),
        })
    }

    pub(super) fn restore(&mut self, index: usize, saved: SavedValue) {
        if let Some(value) = saved.shared {
            self.inherit(index, value);
        } else if saved.formatted
            && let Some(text) = saved.value.as_str()
        {
            let stored = self.write_text(index, text);
            stored.view = OnceLock::from(saved.value);
        } else {
            self.replace(index, saved.value);
        }
    }

    pub(super) fn truncate(&mut self, count: usize) {
        while self.len() > count
            && let Some(location) = self.locations.pop()
        {
            self.invalidate_view(self.len());
            self.remove(location);
        }
        self.views.truncate(count.div_ceil(VIEW_PAGE));
    }
}

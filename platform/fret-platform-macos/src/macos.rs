//! Main-thread only. A retained view pins the key in the instance table. The
//! table owns no raw Rust pointers and no borrow spans a message to AppKit.
use crate::{
    MacOsImeEvent, MacOsShadowState, PreeditClauseStyle,
    store::{Clause, Stamp},
};
use objc2::{
    AnyThread, MainThreadMarker,
    ffi::object_setClass,
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel},
    sel,
};
use objc2_app_kit::{
    NSEvent, NSEventModifierFlags, NSMarkedClauseSegmentAttributeName,
    NSUnderlineStyleAttributeName, NSView,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSNumber, NSPoint, NSRange, NSRect, NSSize, NSString,
};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::CString,
    fmt,
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    rc::Rc,
};

type Class = &'static AnyClass;
thread_local! {
    static VIEWS:RefCell<BTreeMap<usize,Rc<Binding>>>=const{RefCell::new(BTreeMap::new())};
    static CLASSES:RefCell<Vec<(Class,Class)>>=const{RefCell::new(Vec::new())};
}
#[derive(Default)]
struct Key {
    edited: bool,
    forward: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyOwner {
    Forwarded,
    Consumed,
}

struct Binding {
    shadow: RefCell<MacOsShadowState>,
    keys: RefCell<Vec<Key>>,
    owners: RefCell<BTreeMap<u16, KeyOwner>>,
    attached: Cell<bool>,
    wake: Box<dyn Fn()>,
}
impl Binding {
    // Return, keypad Enter and Escape belong to the physical press even if
    // publication refreshes the shadow between keyDown and keyUp.
    fn confirm(code: u16) -> bool {
        matches!(code, 36 | 76 | 53)
    }
    fn consume_down(&self, code: u16, repeat: bool, route: impl FnOnce() -> bool) -> bool {
        if !repeat {
            self.owners.borrow_mut().remove(&code);
        } else if Self::confirm(code)
            && let Some(owner) = self.owners.borrow().get(&code)
        {
            return *owner == KeyOwner::Consumed;
        }
        let consumed = route();
        // Ordinary repeats are routed dynamically, but keyUp follows the initial down.
        if !repeat {
            let owner = if consumed {
                KeyOwner::Consumed
            } else {
                KeyOwner::Forwarded
            };
            self.owners.borrow_mut().insert(code, owner);
        }
        consumed
    }
    fn end_key(&self, code: u16) -> bool {
        self.owners.borrow_mut().remove(&code) == Some(KeyOwner::Consumed)
    }
    fn enabled(&self) -> bool {
        self.attached.get() && self.shadow.borrow().stamp().is_some()
    }
    fn route_command(&self) -> bool {
        let mut keys = self.keys.borrow_mut();
        let Some(k) = keys.last_mut() else {
            return false;
        };
        if !k.edited {
            k.forward = true;
        }
        true
    }
    fn edit(&self, f: impl FnOnce(&mut MacOsShadowState) -> bool) {
        if !self.enabled() {
            return;
        }
        let changed = f(&mut self.shadow.borrow_mut());
        if changed || self.shadow.borrow().stamp().is_none() {
            if let Some(k) = self.keys.borrow_mut().last_mut() {
                k.edited = true;
                self.shadow.borrow_mut().consume_key();
            }
            (self.wake)();
        }
    }
}
fn key(view: &AnyObject) -> usize {
    ptr::from_ref(view).addr()
}
fn binding(view: &AnyObject) -> Option<Rc<Binding>> {
    VIEWS.with_borrow(|m| m.get(&key(view)).cloned())
}
fn installed(class: Class) -> Option<(Class, Class)> {
    CLASSES.with_borrow(|m| {
        std::iter::successors(Some(class), |c| c.superclass())
            .find_map(|c| m.iter().copied().find(|&(_, child)| ptr::eq(c, child)))
    })
}
fn guarded<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}
const MISSING: NSRange = NSRange::new(isize::MAX as usize, 0);
fn range(r: NSRange) -> Option<Range<usize>> {
    if r.location >= MISSING.location {
        return None;
    }
    Some(r.location..r.location.checked_add(r.length)?)
}
fn replacement(r: NSRange) -> Option<Option<Range<usize>>> {
    if r.location == MISSING.location {
        Some(None)
    } else {
        range(r).map(Some)
    }
}
fn ns(r: Range<usize>) -> NSRange {
    NSRange::new(r.start, r.len())
}
fn actual(out: *mut NSRange, value: NSRange) {
    if !out.is_null() {
        // SAFETY: The two NSTextInputClient methods supply a nullable, writable NSRange out parameter.
        unsafe { out.write(value) }
    }
}
fn text(value: &AnyObject) -> Option<String> {
    if let Some(s) = value.downcast_ref::<NSString>() {
        Some(s.to_string())
    } else {
        Some(
            value
                .downcast_ref::<NSAttributedString>()?
                .string()
                .to_string(),
        )
    }
}
fn clauses(value: &AnyObject) -> Vec<Clause> {
    let mut result = Vec::new();
    let Some(s) = value.downcast_ref::<NSAttributedString>() else {
        return result;
    };
    let mut i = 0;
    while i < s.length() {
        let mut run = MISSING;
        let mut underline = MISSING;
        // SAFETY: Both attribute keys are AppKit constants. i is inside the
        // immutable string and both writable out ranges are live for the call.
        let style = unsafe {
            s.attribute_atIndex_effectiveRange(NSMarkedClauseSegmentAttributeName, i, &mut run);
            s.attribute_atIndex_effectiveRange(NSUnderlineStyleAttributeName, i, &mut underline)
        };
        let Some(end) = range(run)
            .zip(range(underline))
            .map(|(a, b)| a.end.min(b.end))
            .filter(|&end| end > i && end <= s.length())
        else {
            break;
        };
        let weight = style
            .as_ref()
            .and_then(|n| n.downcast_ref::<NSNumber>())
            .map_or(0, NSNumber::as_i32);
        let kind = if weight & 0xf == 2 {
            PreeditClauseStyle::TargetSelected
        } else if weight != 0 {
            PreeditClauseStyle::Converted
        } else {
            PreeditClauseStyle::Raw
        };
        result.push((i..end, kind));
        i = end;
    }
    result
}
// A later KVO subclass can keep our IMPs alive after the instance detaches.
// Start at the installed parent, never at the current dynamic superclass.
macro_rules! forward_detached {
    ($view:expr, $($message:tt)*) => {
        if binding($view).is_none() && let Some((parent, _)) = installed($view.class()) {
            // SAFETY: Forward the same selector and arguments to its original implementation.
            return unsafe { msg_send![super($view, parent), $($message)*] };
        }
    };
}
unsafe extern "C-unwind" fn has_mark(view: &AnyObject, _: Sel) -> Bool {
    guarded(Bool::NO, || {
        forward_detached!(view, hasMarkedText);
        Bool::new(binding(view).is_some_and(|b| b.shadow.borrow().marked_range().is_some()))
    })
}
unsafe extern "C-unwind" fn marked(view: &AnyObject, _: Sel) -> NSRange {
    guarded(MISSING, || {
        forward_detached!(view, markedRange);
        binding(view)
            .and_then(|b| b.shadow.borrow().marked_range())
            .map_or(MISSING, ns)
    })
}
unsafe extern "C-unwind" fn selected(view: &AnyObject, _: Sel) -> NSRange {
    guarded(MISSING, || {
        forward_detached!(view, selectedRange);
        binding(view)
            .and_then(|b| b.shadow.borrow().selection())
            .map_or(MISSING, |[a, b]| ns(a.min(b)..a.max(b)))
    })
}
unsafe extern "C-unwind" fn set_mark(
    view: &AnyObject,
    _: Sel,
    value: *const AnyObject,
    selected: NSRange,
    replace: NSRange,
) {
    guarded((), || {
        forward_detached!(view, setMarkedText:value, selectedRange:selected, replacementRange:replace);
        // SAFETY: AppKit retains non-null callback arguments through this invocation.
        let Some(value) = (unsafe { value.as_ref() }) else {
            return;
        };
        if let (Some(b), Some(text), Some(r)) = (binding(view), text(value), replacement(replace)) {
            let selection = if selected.location == MISSING.location {
                let n = text.encode_utf16().count();
                n..n
            } else if let Some(r) = range(selected) {
                r
            } else {
                return;
            };
            let clauses = clauses(value);
            b.edit(|s| s.set_marked_text(text, selection, r, clauses));
        }
    })
}
unsafe extern "C-unwind" fn insert(
    view: &AnyObject,
    _: Sel,
    value: *const AnyObject,
    replace: NSRange,
) {
    guarded((), || {
        forward_detached!(view, insertText:value, replacementRange:replace);
        // SAFETY: AppKit retains non-null callback arguments through this invocation.
        let Some(value) = (unsafe { value.as_ref() }) else {
            return;
        };
        if let (Some(b), Some(text), Some(r)) = (binding(view), text(value), replacement(replace)) {
            b.edit(|s| s.insert_text(text, r));
        }
    })
}
unsafe extern "C-unwind" fn unmark(view: &AnyObject, _: Sel) {
    guarded((), || {
        forward_detached!(view, unmarkText);
        if let Some(b) = binding(view) {
            b.edit(MacOsShadowState::unmark);
        }
    })
}
unsafe extern "C-unwind" fn attributes(view: &AnyObject, _: Sel) -> *mut NSArray<NSString> {
    guarded(ptr::null_mut(), || {
        forward_detached!(view, validAttributesForMarkedText);
        // SAFETY: Both keys are immutable AppKit global NSString constants.
        let keys = unsafe {
            [
                NSMarkedClauseSegmentAttributeName,
                NSUnderlineStyleAttributeName,
            ]
        };
        Retained::autorelease_return(NSArray::from_slice(&keys))
    })
}
unsafe extern "C-unwind" fn substring(
    view: &AnyObject,
    _: Sel,
    proposed: NSRange,
    out: *mut NSRange,
) -> *mut NSAttributedString {
    guarded(ptr::null_mut(), || {
        forward_detached!(view, attributedSubstringForProposedRange:proposed, actualRange:out);
        actual(out, MISSING);
        let Some((returned, text)) =
            binding(view).and_then(|b| b.shadow.borrow().proposed_substring(range(proposed)?))
        else {
            return ptr::null_mut();
        };
        actual(out, ns(returned));
        Retained::autorelease_return(NSAttributedString::initWithString(
            NSAttributedString::alloc(),
            &NSString::from_str(&text),
        ))
    })
}
unsafe extern "C-unwind" fn rect(
    view: &AnyObject,
    _: Sel,
    proposed: NSRange,
    out: *mut NSRange,
) -> NSRect {
    guarded(NSRect::ZERO, || {
        forward_detached!(view, firstRectForCharacterRange:proposed, actualRange:out);
        actual(out, MISSING);
        let Some((r, p)) =
            binding(view).and_then(|b| b.shadow.borrow().first_rect(range(proposed)?))
        else {
            return NSRect::ZERO;
        };
        let Some(view) = view.downcast_ref::<NSView>() else {
            return Default::default();
        };
        let Some(w) = view.window() else {
            return NSRect::ZERO;
        };
        actual(out, ns(r));
        let v = NSRect::new(NSPoint::new(p.x, p.y), NSSize::new(p.width, p.height));
        w.convertRectToScreen(view.convertRect_toView(v, None))
    })
}
unsafe extern "C-unwind" fn index(view: &AnyObject, _: Sel, point: NSPoint) -> usize {
    guarded(MISSING.location, || {
        forward_detached!(view, characterIndexForPoint:point);
        let Some(view) = view.downcast_ref::<NSView>() else {
            return Default::default();
        };
        let Some(w) = view.window() else {
            return MISSING.location;
        };
        let p = view.convertPoint_fromView(w.convertPointFromScreen(point), None);
        binding(view)
            .and_then(|b| b.shadow.borrow().index_at([p.x, p.y]))
            .unwrap_or(MISSING.location)
    })
}
unsafe extern "C-unwind" fn command(view: &AnyObject, _: Sel, selector: Sel) {
    guarded((), || {
        if binding(view).is_some_and(|b| b.route_command()) {
            return;
        }
        if let Some((base, _)) = installed(view.class()) {
            // SAFETY: The recorded direct parent implements this verified NSResponder selector.
            unsafe {
                let _: () = msg_send![super(view,base),doCommandBySelector:selector];
            }
        }
    })
}
unsafe extern "C-unwind" fn key_down(view: &AnyObject, _: Sel, event: *const NSEvent) {
    guarded((), || {
        // SAFETY: AppKit keeps a non-null event live through key dispatch.
        let Some(event) = (unsafe { event.as_ref() }) else {
            return;
        };
        let Some((base, _)) = installed(view.class()) else {
            return;
        };
        if let Some(b) = binding(view)
            && b.consume_down(event.keyCode(), event.isARepeat(), || {
                if !b.enabled()
                    || event
                        .modifierFlags()
                        .intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control)
                {
                    return false;
                }
                b.keys.borrow_mut().push(Key::default());
                let handled = guarded(false, || {
                    view.downcast_ref::<NSView>()
                        .and_then(NSView::inputContext)
                        .is_some_and(|ctx| ctx.handleEvent(event))
                });
                let k = b.keys.borrow_mut().pop().unwrap_or_default();
                k.edited || (handled && !k.forward)
            })
        {
            return;
        }
        // SAFETY: Start at the recorded superclass even under KVO. No borrow spans winit dispatch.
        unsafe {
            let _: () = msg_send![super(view,base),keyDown:event];
        }
    })
}
unsafe extern "C-unwind" fn key_up(view: &AnyObject, _: Sel, event: *const NSEvent) {
    guarded((), || {
        // SAFETY: AppKit keeps a non-null event live through key dispatch.
        let Some(event) = (unsafe { event.as_ref() }) else {
            return;
        };
        if let Some(b) = binding(view) {
            let code = event.keyCode();
            if b.end_key(code) {
                return;
            }
        }
        if let Some((base, _)) = installed(view.class()) {
            // SAFETY: Matching unconsumed key release goes to the verified parent implementation.
            unsafe {
                let _: () = msg_send![super(view,base),keyUp:event];
            }
        }
    })
}

fn subclass(base: Class) -> Option<Class> {
    if let Some(c) = CLASSES.with_borrow(|m| m.iter().find(|(b, _)| ptr::eq(*b, base)).map(|x| x.1))
    {
        return Some(c);
    }
    let name = CString::new(format!("FretTextInput_{base:p}")).ok()?;
    let mut builder = ClassBuilder::new(&name, base)?;
    // SAFETY: Each IMP has the AppKit selector's argument and return ABI.
    // Check inherited encodings in release too, and never add instance storage.
    macro_rules! inferred {
        ($arg:ty) => {
            _
        };
    }
    macro_rules! method {
        ($selector:expr, $handler:ident, ($($arg:ty),*) -> $ret:ty) => {{
            let selector = $selector;
            if base.instance_method(selector).is_some() {
                base.verify_sel::<($($arg,)*), $ret>(selector).ok()?;
            }
            // SAFETY: The signature above matches this IMP, including nullable out pointers.
            unsafe {
                builder.add_method(
                    selector,
                    $handler as unsafe extern "C-unwind" fn(_, _, $(inferred!($arg)),*) -> _,
                );
            }
        }};
    }
    method!(sel!(hasMarkedText), has_mark, () -> Bool);
    method!(sel!(markedRange), marked, () -> NSRange);
    method!(sel!(selectedRange), selected, () -> NSRange);
    method!(sel!(setMarkedText:selectedRange:replacementRange:), set_mark,
        (*const AnyObject, NSRange, NSRange) -> ());
    method!(sel!(unmarkText), unmark, () -> ());
    method!(sel!(validAttributesForMarkedText), attributes, () -> *mut NSArray<NSString>);
    method!(sel!(attributedSubstringForProposedRange:actualRange:), substring,
        (NSRange, *mut NSRange) -> *mut NSAttributedString);
    method!(sel!(characterIndexForPoint:), index, (NSPoint) -> usize);
    method!(sel!(firstRectForCharacterRange:actualRange:), rect, (NSRange, *mut NSRange) -> NSRect);
    method!(sel!(insertText:replacementRange:), insert, (*const AnyObject, NSRange) -> ());
    method!(sel!(doCommandBySelector:), command, (Sel) -> ());
    method!(sel!(keyDown:), key_down, (*const NSEvent) -> ());
    method!(sel!(keyUp:), key_up, (*const NSEvent) -> ());
    let cls = builder.register();
    if cls.instance_size() != base.instance_size() {
        return None;
    }
    CLASSES.with_borrow_mut(|m| m.push((base, cls)));
    Some(cls)
}

/// Holds the AppKit view until the instance table and class have been restored.
pub struct MacOsIme {
    view: Retained<AnyObject>,
    original_class: Class,
    subclass: Class,
    binding: Rc<Binding>,
}
impl fmt::Debug for MacOsIme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacOsIme").finish_non_exhaustive()
    }
}
impl MacOsIme {
    /// Attach to a live winit view on the main thread after accessibility setup.
    /// `wake` must signal the host without dispatching events inline.
    pub fn attach(handle: WindowHandle<'_>, wake: impl Fn() + 'static) -> Option<Self> {
        let _main = MainThreadMarker::new()?;
        let RawWindowHandle::AppKit(h) = handle.as_raw() else {
            return None;
        };
        // SAFETY: The borrowed handle guarantees a live NSView on the main thread.
        // Retain before leaving the handle lifetime. Never look up contentView.
        let view = unsafe { Retained::<AnyObject>::retain(h.ns_view.as_ptr().cast()) }?;
        view.downcast_ref::<NSView>()?;
        for selector in [sel!(keyDown:), sel!(keyUp:), sel!(doCommandBySelector:)] {
            view.class().instance_method(selector)?;
        }
        if !std::iter::successors(Some(view.class()), |c| c.superclass())
            .any(|c| c.name() == c"WinitView")
        {
            return None;
        }
        Self::install(view, Box::new(wake))
    }
    fn install(view: Retained<AnyObject>, wake: Box<dyn Fn()>) -> Option<Self> {
        if binding(&view).is_some() {
            return None;
        }
        let current = view.class();
        let (original_class, subclass) = if let Some(chain) = installed(current) {
            chain
        } else {
            // SAFETY: NSObject's class method returns the reported class, which KVO can mask.
            let reported: &AnyClass = unsafe { msg_send![&*view, class] };
            if !ptr::eq(current, reported) {
                return None;
            }
            (current, subclass(current)?)
        };
        let binding = Rc::new(Binding {
            shadow: RefCell::default(),
            keys: RefCell::default(),
            owners: RefCell::default(),
            attached: Cell::new(true),
            wake,
        });
        if ptr::eq(current, original_class) {
            // SAFETY: Main-thread, uniquely registered view. Same-size direct subclass,
            // no ivars or dealloc override, and no native call between check and swap.
            let old = unsafe { object_setClass(Retained::as_ptr(&view).cast_mut(), subclass) };
            if !ptr::eq(old, original_class) {
                if !old.is_null() && ptr::eq(view.class(), subclass) {
                    // SAFETY: Restore the exact class displaced by the preceding swap on this retained object.
                    unsafe { object_setClass(Retained::as_ptr(&view).cast_mut(), old) };
                }
                return None;
            }
        }
        VIEWS.with_borrow_mut(|m| m.insert(key(&view), binding.clone()));
        Some(Self {
            view,
            original_class,
            subclass,
            binding,
        })
    }
    /// Whether the attached view has an active text publication.
    pub fn is_enabled(&self) -> bool {
        self.binding.enabled()
    }
    /// Update the shadow, then notify the input context after releasing the borrow.
    pub fn sync(&self, f: impl FnOnce(&mut MacOsShadowState)) {
        let (discard, moved) = {
            let mut shadow = self.binding.shadow.borrow_mut();
            let previous = shadow.coordinates();
            let marked = shadow.marked_range().is_some();
            f(&mut shadow);
            (
                shadow.take_discard()
                    || marked && shadow.marked_range().is_none() && !shadow.has_events(),
                previous != shadow.coordinates(),
            )
        };
        // Both calls can synchronously re-enter the text client.
        if discard {
            self.discard_marked_text();
        }
        if moved
            && let Some(context) = self
                .view
                .downcast_ref::<NSView>()
                .and_then(NSView::inputContext)
        {
            context.invalidateCharacterCoordinates();
        }
    }
    /// Clear pending edits and discard any native composition.
    pub fn disable(&self) {
        let discard = {
            let mut shadow = self.binding.shadow.borrow_mut();
            shadow.disable();
            shadow.take_discard()
        };
        if discard {
            self.discard_marked_text();
        }
    }
    fn discard_marked_text(&self) {
        if let Some(context) = self
            .view
            .downcast_ref::<NSView>()
            .and_then(NSView::inputContext)
        {
            context.discardMarkedText();
        }
    }
    /// Take the oldest queued edit with the stamp of the publication it targets.
    pub fn pop_event(&self) -> Option<(Stamp, MacOsImeEvent)> {
        self.binding.shadow.borrow_mut().pop_event()
    }
}
impl Drop for MacOsIme {
    fn drop(&mut self) {
        self.binding.owners.borrow_mut().clear();
        self.binding.attached.set(false);
        VIEWS.with_borrow_mut(|m| m.remove(&key(&self.view)));
        if ptr::eq(self.view.class(), self.subclass) {
            // SAFETY: Undo only our own equal-layout swap while the view is retained.
            // An overlying KVO subclass must keep its complete superclass chain.
            unsafe {
                object_setClass(Retained::as_ptr(&self.view).cast_mut(), self.original_class);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn instance_subclass_dispatch_and_detach() {
        // Foundation-only fixture is valid on a test worker thread. No NSView
        // methods or AppKit window creation occurs on that thread.
        objc2::rc::autoreleasepool(|_| {
            let view = Retained::into_super(objc2_foundation::NSObject::new());
            let base = view.class();
            let ime = MacOsIme::install(view.clone(), Box::new(|| {})).unwrap();
            assert!(!ptr::eq(view.class(), base));
            assert_eq!(view.class().instance_size(), base.instance_size());
            assert!(MacOsIme::install(view.clone(), Box::new(|| {})).is_none());
            ime.binding
                .shadow
                .borrow_mut()
                .publish([1; 4], "ab", [1, 1]);
            let arg = NSString::from_str("😀");
            // SAFETY: The retained fixture has the verified text-client IMPs. Both
            // input objects and the writable actualRange live through dispatch.
            unsafe {
                let _: () = msg_send![&*view,setMarkedText:&*arg, selectedRange:NSRange::new(2,0), replacementRange:MISSING];
                let mark: NSRange = msg_send![&*view, markedRange];
                assert_eq!(mark, NSRange::new(1, 2));
                let selected: NSRange = msg_send![&*view, selectedRange];
                assert_eq!(selected, NSRange::new(3, 0));
                let mut actual = MISSING;
                let answer: Option<Retained<NSAttributedString>> = msg_send![&*view,attributedSubstringForProposedRange:mark, actualRange:&raw mut actual];
                assert_eq!(actual, mark);
                assert_eq!(answer.unwrap().string().to_string(), "😀");
                let oversized = NSRange::new(1, 30);
                let tail: Option<Retained<NSAttributedString>> = msg_send![&*view,attributedSubstringForProposedRange:oversized, actualRange:&raw mut actual];
                assert_eq!(actual, NSRange::new(1, 3));
                assert_eq!(tail.unwrap().string().to_string(), "😀b");
                let _: () =
                    msg_send![&*view,insertText:ptr::null::<AnyObject>(), replacementRange:MISSING];
                let _: () = msg_send![&*view,keyDown:ptr::null::<NSEvent>()];
                let _: () = msg_send![&*view,keyUp:ptr::null::<NSEvent>()];
                let none: Option<Retained<NSAttributedString>> = msg_send![&*view,attributedSubstringForProposedRange:MISSING, actualRange:ptr::null_mut::<NSRange>()];
                assert!(none.is_none());
                let _: () = msg_send![&*view,insertText:&*arg, replacementRange:MISSING];
                let marked: bool = msg_send![&*view, hasMarkedText];
                assert!(!marked);
            }
            let b = ime.binding.clone();
            assert!(b.consume_down(13, false, || true));
            assert!(!b.consume_down(13, true, || false));
            assert!(b.owners.borrow().contains_key(&13));
            assert!(!b.consume_down(13, false, || false));
            assert!(!b.end_key(13));
            assert!(b.owners.borrow().is_empty());
            b.keys.borrow_mut().push(Key::default());
            for _ in 0..300 {
                assert!(b.route_command());
            }
            assert!(b.keys.borrow().last().unwrap().forward);
            b.keys.borrow_mut().pop();
            b.keys.borrow_mut().push(Key::default());
            b.edit(|s| s.insert_text("x".into(), None));
            ime.pop_event();
            ime.pop_event();
            assert!(matches!(
                ime.pop_event(),
                Some((
                    _,
                    MacOsImeEvent::InsertText {
                        consumed_key: true,
                        ..
                    }
                ))
            ));
            for consumed in [true, false] {
                assert_eq!(b.consume_down(13, false, || consumed), consumed);
                assert_eq!(b.consume_down(13, true, || !consumed), !consumed);
                ime.disable();
                assert_eq!(b.end_key(13), consumed);
                assert_eq!(b.consume_down(13, true, || !consumed), !consumed);
                for code in [36, 76, 53] {
                    assert_eq!(b.consume_down(code, false, || consumed), consumed);
                    ime.disable();
                    assert_eq!(b.consume_down(code, true, || unreachable!()), consumed);
                    b.shadow.borrow_mut().publish([2; 4], "ab", [1, 1]);
                    assert_eq!(b.consume_down(code, true, || unreachable!()), consumed);
                    assert_eq!(b.end_key(code), consumed);
                    assert_eq!(b.consume_down(code, true, || !consumed), !consumed);
                    assert_eq!(b.consume_down(code, false, || consumed), consumed);
                    assert_eq!(b.consume_down(code, false, || !consumed), !consumed);
                    assert_eq!(b.end_key(code), !consumed);
                }
            }
            assert!(b.owners.borrow().is_empty());
            assert!(b.consume_down(13, false, || true));
            drop(ime);
            assert!(b.owners.borrow().is_empty());

            assert!(binding(&view).is_none());
            assert!(ptr::eq(view.class(), base));
            let ime = MacOsIme::install(view.clone(), Box::new(|| {})).unwrap();
            let other = Retained::into_super(objc2_foundation::NSObject::new());
            let second = MacOsIme::install(other.clone(), Box::new(|| {})).unwrap();
            assert!(ptr::eq(view.class(), other.class()));
            assert!(!second.is_enabled());
            let overlay = ClassBuilder::new(c"FretTestObserver", view.class())
                .unwrap()
                .register();
            // SAFETY: Emulate KVO with an empty direct subclass of the retained fixture.
            unsafe { object_setClass(Retained::as_ptr(&view).cast_mut(), overlay) };
            drop(ime);
            assert!(ptr::eq(view.class(), overlay));
            assert!(binding(&view).is_none());
            let rebound = MacOsIme::install(view.clone(), Box::new(|| {})).unwrap();
            assert!(ptr::eq(view.class(), overlay));
            drop(rebound);
            drop(second);
            assert!(ptr::eq(other.class(), base));
        });
    }
}

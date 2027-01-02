//! Isolated C99 boundary for caller-owned Fret sessions.
//!
//! The C header specifies pointer lifetimes, queue handoff and allocator requirements.
//! All retained UI code above this boundary uses public safe Rust APIs.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod abi;
mod arena;
mod fast_channel;
mod input;
pub mod packet;
mod session;
mod sync;
mod telemetry;
mod virtual_rows;

use std::{
    collections::BTreeSet,
    mem::{self, MaybeUninit},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::{self, NonNull},
    slice,
};

use arena::{Allocator, Owned};
use fret_core::{
    ActiveInputDevice, InputEvent, NavDirection, PointerButton, PointerId, SeatId,
    input::PointerPhase,
};
use fret_data::schema::{UniformDescriptor, UniformSemantic, UniformType};
use fret_render::{Icon, TextureId, UiSurface};
use input::{
    ValidatedBatch, decode_key_event, decode_touch_event, gamepad_axis_from_abi,
    gamepad_button_from_abi, validate_ime_preedit,
};
use session::{AppAsset, ParsedMaterial, Session, handle_id, split_handle};

pub use abi::*;
pub use fast_channel::*;
pub use input::*;
pub use packet::*;
pub use sync::*;
pub use telemetry::*;
pub use virtual_rows::{FretVirtualIndexOfFn, FretVirtualKeyAtFn, FretVirtualWindowDesc};

const SESSION_COUNT: usize = 64;

#[repr(C)]
struct Pool {
    context: *mut Context,
    self_address: usize,
    last_generation: u32,
    context_generation: u32,
}

const _: () = assert!(mem::size_of::<Pool>() <= mem::size_of::<FretContextPool>());
const _: () = assert!(mem::align_of::<Pool>() <= mem::align_of::<FretContextPool>());

struct Context {
    allocator: Allocator,
    sessions: [Option<Slot>; SESSION_COUNT],
}

struct Slot {
    generation: u32,
    session: Owned<Session>,
}

impl Pool {
    fn issue(last: &mut u32) -> FretResult<u32> {
        *last = last.checked_add(1).ok_or(FRET_ERR_CAPACITY)?;
        Ok(*last)
    }

    fn validate_context(&self, handle: FretContextHandle) -> FretResult<()> {
        if self.context.is_null() || split_handle(handle.id)? != (self.context_generation, 0) {
            return Err(FRET_ERR_STALE_HANDLE);
        }
        Ok(())
    }
}

impl Context {
    fn index(&self, handle: FretSessionHandle) -> FretResult<usize> {
        let (generation, index) = split_handle(handle.id)?;
        if self
            .sessions
            .get(index)
            .and_then(Option::as_ref)
            .is_none_or(|slot| slot.generation != generation)
        {
            return Err(FRET_ERR_STALE_HANDLE);
        }
        Ok(index)
    }
}

unsafe fn root_pool<'a>(pool: *mut FretContextPool) -> FretResult<&'a mut Pool> {
    checked_ptr(pool)?;
    // SAFETY: FretContextPool reserves enough aligned storage for Pool and initially contains
    // all zeroes. Context and self address are written only by this crate.
    let root = unsafe { &mut *pool.cast::<Pool>() };
    if root.self_address != 0 && root.self_address != pool.addr() {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    Ok(root)
}

unsafe fn with_session<T>(
    pool: *mut FretContextPool,
    context: FretContextHandle,
    session: FretSessionHandle,
    run: impl FnOnce(&mut Session, &mut u32) -> FretResult<T>,
) -> FretResult<T> {
    // SAFETY: The caller supplies an exclusive live pool and arguments valid for this ABI call.
    let root = unsafe { root_pool(pool)? };
    root.validate_context(context)?;
    // SAFETY: A validated live context points to its uniquely owned allocation.
    let context = unsafe { &mut *root.context };
    let index = context.index(session)?;
    let slot = context.sessions[index]
        .as_mut()
        .ok_or(FRET_ERR_STALE_HANDLE)?;
    run(&mut slot.session, &mut root.last_generation)
}

fn status(run: impl FnOnce() -> FretResult<()>) -> FretStatus {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Ok(())) => FRET_OK,
        Ok(Err(error)) => error,
        Err(_) => FRET_ERR_PANIC,
    }
}

unsafe fn write_out<T>(out: *mut T, run: impl FnOnce() -> FretResult<T>) -> FretResult<()> {
    checked_ptr(out)?;
    // SAFETY: The caller provides initialized storage or a writable output slot for T.
    unsafe { out.write(run()?) };
    Ok(())
}

fn no_chain(chain: *const FretChainedStruct) -> FretResult<()> {
    if chain.is_null() {
        Ok(())
    } else {
        Err(FRET_ERR_UNSUPPORTED)
    }
}

struct SessionExtensions {
    limits: FretSessionLimits,
    environment: Option<FretSurfaceEnvironment>,
    world_space: Option<FretWorldSpaceDesc>,
}

unsafe fn parse_session_chain(chain: *const FretChainedStruct) -> FretResult<SessionExtensions> {
    let mut limits: Option<FretSessionLimits> = None;
    let mut environment: Option<FretSurfaceEnvironment> = None;
    let mut world_space: Option<FretWorldSpaceDesc> = None;
    // SAFETY: Caller promises readable, aligned chained extension descriptors.
    unsafe {
        walk_chain(chain, |node, s_type| match s_type {
            FRET_CHAIN_SESSION_LIMITS => {
                if limits.is_some() {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                limits = Some(descriptor(node.cast())?);
                Ok(())
            }
            FRET_CHAIN_SURFACE_ENVIRONMENT => {
                if environment.is_some() {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                environment = Some(descriptor(node.cast())?);
                Ok(())
            }
            FRET_CHAIN_WORLD_SPACE_3D => {
                if world_space.is_some() {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                world_space = Some(descriptor(node.cast())?);
                Ok(())
            }
            _ => Err(FRET_ERR_UNSUPPORTED),
        })?;
    }
    Ok(SessionExtensions {
        limits: limits.unwrap_or_default(),
        environment,
        world_space,
    })
}

/// Computes a quantized world-space glyph raster scale from projected display density.
#[unsafe(no_mangle)]
pub extern "C" fn fret_world_raster_scale(projected_density: f32) -> f32 {
    UiSurface::world_raster_scale(projected_density)
}

#[unsafe(no_mangle)]
pub extern "C" fn fret_abi_version() -> u32 {
    FRET_ABI_VERSION
}

/// Creates a context in caller-owned zeroed storage, or storage from a destroyed context.
///
/// # Safety
/// Provide an exclusive, stable pool, readable descriptor if nonnull, writable output, and
/// allocator callbacks that meet the lifetime and allocation contract in the C header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fret_context_create(
    pool: *mut FretContextPool,
    desc: *const FretContextDesc,
    out: *mut FretContextHandle,
) -> FretStatus {
    status(|| {
        checked_ptr(out)?;
        // SAFETY: Both borrows are supplied by the caller and do not alias.
        let root = unsafe { root_pool(pool)? };
        if !root.context.is_null() {
            return Err(FRET_ERR_BUSY);
        }
        let desc = unsafe { descriptor(desc)? };
        no_chain(desc.next_in_chain)?;
        let allocator = Allocator::new(desc.allocator)?;
        let context = Owned::new(
            Context {
                allocator,
                sessions: std::array::from_fn(|_| None),
            },
            allocator,
        )?;
        let generation = Pool::issue(&mut root.last_generation)?;
        root.self_address = pool.addr();
        root.context_generation = generation;
        root.context = context.into_slot();
        // SAFETY: out points to writable, disjoint storage.
        unsafe {
            out.write(FretContextHandle {
                id: handle_id(generation, 0),
            })
        };
        Ok(())
    })
}

/// Destroys a context and all its sessions.
///
/// # Safety
/// Every telemetry producer for the context must be quiescent. The pool is exclusively borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fret_context_destroy(
    pool: *mut FretContextPool,
    context: FretContextHandle,
) -> FretStatus {
    status(|| {
        // SAFETY: The caller exclusively borrows the pool through teardown.
        let root = unsafe { root_pool(pool)? };
        root.validate_context(context)?;
        let pointer = NonNull::new(mem::replace(&mut root.context, ptr::null_mut()))
            .ok_or(FRET_ERR_STALE_HANDLE)?;
        // SAFETY: The live slot was created by Owned with exactly this allocator.
        unsafe { drop(Owned::from_slot(pointer, pointer.as_ref().allocator)) };
        Ok(())
    })
}

/// Creates an independent retained surface with its own input and render state.
///
/// # Safety
/// Borrow the pool exclusively. Supply a readable descriptor chain and callback lifetimes
/// as described in the header, plus a writable output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fret_session_create(
    pool: *mut FretContextPool,
    context: FretContextHandle,
    desc: *const FretSessionDesc,
    out: *mut FretSessionHandle,
) -> FretStatus {
    status(|| {
        checked_ptr(out)?;
        // SAFETY: The caller owns the pool borrow and descriptor lifetime.
        let root = unsafe { root_pool(pool)? };
        root.validate_context(context)?;
        let context = unsafe { &mut *root.context };
        let desc = unsafe { descriptor(desc)? };
        let extensions = unsafe { parse_session_chain(desc.next_in_chain)? };
        let index = context
            .sessions
            .iter()
            .position(Option::is_none)
            .ok_or(FRET_ERR_CAPACITY)?;
        let allocator = context.allocator;
        let session = Owned::new(
            Session::new_with_extensions(
                allocator,
                desc,
                extensions.limits,
                extensions.environment,
                extensions.world_space,
            )?,
            allocator,
        )?;
        let generation = Pool::issue(&mut root.last_generation)?;
        context.sessions[index] = Some(Slot {
            generation,
            session,
        });
        // SAFETY: out was checked and is writable by contract.
        unsafe {
            out.write(FretSessionHandle {
                id: handle_id(generation, index),
            })
        };
        Ok(())
    })
}

/// Destroys a session and invalidates its node handles, actions and render packet.
///
/// # Safety
/// Its telemetry producer must be quiescent. The pool is exclusively borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fret_session_destroy(
    pool: *mut FretContextPool,
    context: FretContextHandle,
    session: FretSessionHandle,
) -> FretStatus {
    status(|| {
        // SAFETY: The pool's external synchronization covers this call and the slot belongs to it.
        let root = unsafe { root_pool(pool)? };
        root.validate_context(context)?;
        let context = unsafe { &mut *root.context };
        let index = context.index(session)?;
        context.sessions[index] = None;
        Ok(())
    })
}

// Each exported operation performs handle validation before reading user inputs or writing
// output. The Safety text on the expanded functions is also reflected in the C header.
macro_rules! session_call {
    ($(#[$doc:meta])* fn $name:ident($($arg:ident : $ty:ty),*) |$s:ident, $gen:ident| $body:block) => {
        $(#[$doc])*
        #[doc = "\n# Safety\nBorrow the pool exclusively. Nonempty input ranges must be readable and"]
        #[doc = "output slots writable and disjoint from the pool and input ranges. See fret.h"]
        #[doc = "for the lifetime of any returned borrow."]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            pool: *mut FretContextPool,
            context: FretContextHandle,
            session: FretSessionHandle,
            $($arg: $ty),*
        ) -> FretStatus {
            // SAFETY: The ABI caller guarantees exclusive handle resolution and pointer validity.
            status(|| unsafe { with_session(pool, context, session, |$s, $gen| $body) })
        }
    };
}

session_call! {
    /// Verifies an ABI v1 App bundle against the host schema hash and mounts its entry.
    fn fret_session_load_fretb(asset: *const FretAssetDesc) |s, _generation| {
        let FretAssetDesc { next_in_chain, bytes, entry_name, host_schema_hash, externs, actions } = descriptor(asset)?;
        if bytes.len > s.max_asset || entry_name.len > s.max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        let mut name_budget = s.max_asset;
        let mut roles_ext: Option<FretAssetInputRoles> = None;
        let mut resources_ext: Option<FretAssetResources> = None;
        walk_chain(next_in_chain, |node, s_type| match s_type {
            FRET_CHAIN_ASSET_INPUT_ROLES => {
                if roles_ext.is_some() {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                roles_ext = Some(descriptor(node.cast())?);
                Ok(())
            }
            FRET_CHAIN_ASSET_RESOURCES => {
                if resources_ext.is_some() {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                resources_ext = Some(descriptor(node.cast())?);
                Ok(())
            }
            _ => Err(FRET_ERR_UNSUPPORTED),
        })?;
        let roles = if let Some(bindings) = roles_ext {
            let size = bindings
                .count
                .checked_mul(mem::size_of::<FretInputRole>())
                .ok_or(FRET_ERR_CAPACITY)?;
            name_budget = name_budget.checked_sub(size).ok_or(FRET_ERR_CAPACITY)?;
            read_slice(bindings.roles, bindings.count)?
        } else {
            &[]
        };
        let input_roles = roles
            .iter()
            .map(|role| {
                name_budget = name_budget
                    .checked_sub(role.name.len)
                    .ok_or(FRET_ERR_CAPACITY)?;
                Ok((role.name.utf8()?, SeatId(role.seat)))
            })
            .collect::<FretResult<Vec<_>>>()?;

        let mut textures = Vec::new();
        let mut icons = Vec::new();
        let mut named_icons = Vec::new();
        let mut materials = Vec::new();
        if let Some(res) = resources_ext {
            let tex_bytes = res
                .texture_count
                .checked_mul(mem::size_of::<FretTextureBinding>())
                .ok_or(FRET_ERR_CAPACITY)?;
            name_budget = name_budget.checked_sub(tex_bytes).ok_or(FRET_ERR_CAPACITY)?;
            for item in read_slice(res.textures, res.texture_count)? {
                if item.reserved != 0 {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                textures.push((item.digest, TextureId(item.texture_id)));
            }

            let icon_bytes = res
                .icon_count
                .checked_mul(mem::size_of::<FretIconBinding>())
                .ok_or(FRET_ERR_CAPACITY)?;
            name_budget = name_budget.checked_sub(icon_bytes).ok_or(FRET_ERR_CAPACITY)?;
            for item in read_slice(res.icons, res.icon_count)? {
                name_budget = name_budget
                    .checked_sub(item.svg_bytes.len)
                    .ok_or(FRET_ERR_CAPACITY)?;
                let icon =
                    Icon::from_svg_bytes(item.svg_bytes.read()?).ok_or(FRET_ERR_INVALID_ARGUMENT)?;
                icons.push((item.digest, icon));
            }

            let named_bytes = res
                .named_icon_count
                .checked_mul(mem::size_of::<FretNamedIconBinding>())
                .ok_or(FRET_ERR_CAPACITY)?;
            name_budget = name_budget
                .checked_sub(named_bytes)
                .ok_or(FRET_ERR_CAPACITY)?;
            for item in read_slice(res.named_icons, res.named_icon_count)? {
                name_budget = name_budget
                    .checked_sub(item.name.len)
                    .and_then(|b| b.checked_sub(item.svg_bytes.len))
                    .ok_or(FRET_ERR_CAPACITY)?;
                let name = item.name.utf8()?;
                if name.is_empty() {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                let icon =
                    Icon::from_svg_bytes(item.svg_bytes.read()?).ok_or(FRET_ERR_INVALID_ARGUMENT)?;
                named_icons.push((name, icon));
            }

            let mat_bytes = res
                .material_count
                .checked_mul(mem::size_of::<FretMaterialBinding>())
                .ok_or(FRET_ERR_CAPACITY)?;
            name_budget = name_budget.checked_sub(mat_bytes).ok_or(FRET_ERR_CAPACITY)?;
            let mut seen_mat_ids = BTreeSet::new();
            let mut seen_mat_names = BTreeSet::new();
            let mut seen_mat_paths = BTreeSet::new();
            for item in read_slice(res.materials, res.material_count)? {
                if item.reserved != 0 || item.material_id == 0 {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                name_budget = name_budget
                    .checked_sub(item.name.len)
                    .and_then(|b| b.checked_sub(item.host_path.len))
                    .ok_or(FRET_ERR_CAPACITY)?;
                let name = item.name.utf8()?;
                let host_path = item.host_path.utf8()?;
                if name.is_empty()
                    || host_path.is_empty()
                    || !seen_mat_ids.insert(item.material_id)
                    || !seen_mat_names.insert(name)
                    || !seen_mat_paths.insert(host_path)
                {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                let u_bytes = item
                    .uniform_count
                    .checked_mul(mem::size_of::<FretMaterialUniform>())
                    .ok_or(FRET_ERR_CAPACITY)?;
                name_budget = name_budget.checked_sub(u_bytes).ok_or(FRET_ERR_CAPACITY)?;
                let raw_uniforms = read_slice(item.uniforms, item.uniform_count)?;
                let mut uniforms = Vec::with_capacity(raw_uniforms.len());
                for u in raw_uniforms {
                    if u.required > 1 {
                        return Err(FRET_ERR_INVALID_ARGUMENT);
                    }
                    name_budget = name_budget
                        .checked_sub(u.name.len)
                        .ok_or(FRET_ERR_CAPACITY)?;
                    let uname = u.name.utf8()?;
                    if uname.is_empty() {
                        return Err(FRET_ERR_INVALID_ARGUMENT);
                    }
                    let kind = match u.kind {
                        FRET_UNIFORM_FLOAT => UniformType::Float,
                        FRET_UNIFORM_VEC2 => UniformType::Vec2,
                        FRET_UNIFORM_VEC3 => UniformType::Vec3,
                        FRET_UNIFORM_VEC4 => UniformType::Vec4,
                        FRET_UNIFORM_U32 => UniformType::U32,
                        _ => return Err(FRET_ERR_INVALID_ARGUMENT),
                    };
                    let semantic = match u.semantic {
                        FRET_UNIFORM_SEMANTIC_NONE => None,
                        FRET_UNIFORM_SEMANTIC_LINEAR_RGBA => Some(UniformSemantic::LinearRgba),
                        _ => return Err(FRET_ERR_INVALID_ARGUMENT),
                    };
                    uniforms.push(
                        UniformDescriptor::new(uname.to_owned(), kind, u.offset)
                            .with_required(u.required != 0)
                            .with_semantic(semantic),
                    );
                }
                materials.push(ParsedMaterial {
                    name,
                    host_path,
                    material_id: item.material_id,
                    uniforms,
                });
            }
        }

        s.load(AppAsset {
            bytes: bytes.read()?,
            entry: entry_name.utf8()?,
            host_schema_hash,
            externs: &externs.read(&mut name_budget)?,
            actions: &actions.read(&mut name_budget)?,
            input_roles: &input_roles,
            textures: &textures,
            icons: &icons,
            named_icons: &named_icons,
            materials: &materials,
        })
    }
}

session_call! {
    /// Unloads the current asset, revokes its edits, and invalidates its node handles.
    fn fret_session_unload_fretb() |s, _generation| {
        s.unload()
    }
}

session_call! {
    /// Checks a font and registers its bytes with this surface's font resolver.
    fn fret_session_register_font(font: FretBytes) |s, _generation| {
        s.register_font(font.read()?)
    }
}

session_call! {
    /// Resets the session's persistent glyph/icon atlas (for device-lost or dropped-frame recovery).
    ///
    /// The next successful frame re-uploads all visible glyphs/icons and stamps `FRET_ATLAS_RESET`
    /// on `atlas_ops[0].flags`.
    fn fret_session_reset_atlas() |s, _generation| {
        s.reset_atlas();
        Ok(())
    }
}

session_call! {
    /// Advances a caller-timed retained frame and borrows its DrawList projection.
    fn fret_session_frame(desc: *const FretFrameDesc, out: *mut FretRenderPacket) |s, _generation| {
        write_out(out, || {
            let desc = descriptor(desc)?;
            no_chain(desc.next_in_chain)?;
            s.render(desc)
        })
    }
}

session_call! {
    /// Resolves an authored key to an occupant-checked node handle.
    fn fret_session_find_node(key: FretBytes, out: *mut FretNodeHandle) |s, generation| {
        write_out(out, || {
            let node = s.locate(key.utf8()?).ok_or(FRET_ERR_NOT_FOUND)?;
            s.expose(node, || Pool::issue(generation))
        })
    }
}

session_call! {
    /// Tests the latest presented geometry in surface-local logical pixels.
    fn fret_session_hit_test(x: f32, y: f32, out: *mut FretNodeHandle) |s, generation| {
        write_out(out, || {
            point(x, y)?;
            match s.hit([x, y]) {
                Some(node) => s.expose(node, || Pool::issue(generation)),
                None => Ok(FretNodeHandle::default()),
            }
        })
    }
}

session_call! {
    /// Routes the primary mouse pointer through the core and Base controllers.
    fn fret_session_pointer(phase: u32, x: f32, y: f32, dx: f32, dy: f32, consumed: *mut u32) |s, _generation| {
        write_out(consumed, || {
            point(x, y)?;
            point(dx, dy)?;
            let id = PointerId::Mouse;
            let phase = match phase {
                FRET_POINTER_MOVE => PointerPhase::Move([dx, dy]),
                FRET_POINTER_DOWN => PointerPhase::Down(PointerButton::Primary),
                FRET_POINTER_UP => PointerPhase::Up(PointerButton::Primary),
                FRET_POINTER_CANCEL => return s.input(InputEvent::PointerCancel { id }).map(u32::from),
                FRET_POINTER_LEAVE => return s.input(InputEvent::PointerLeave { id }).map(u32::from),
                _ => return Err(FRET_ERR_INVALID_ARGUMENT),
            };
            s.input(phase.at(id, [x, y])).map(u32::from)
        })
    }
}

session_call! {
    /// Routes a gamepad direction, confirm or cancel for the given seat.
    fn fret_session_navigate(direction: u32, seat: u32, consumed: *mut u32) |s, _generation| {
        write_out(consumed, || {
            let seat = SeatId(seat);
            let device = ActiveInputDevice::Gamepad;
            let direction = match direction {
                FRET_NAV_UP => NavDirection::Up,
                FRET_NAV_DOWN => NavDirection::Down,
                FRET_NAV_LEFT => NavDirection::Left,
                FRET_NAV_RIGHT => NavDirection::Right,
                FRET_NAV_CONFIRM => return s.input(InputEvent::Confirm { device, seat }).map(u32::from),
                FRET_NAV_CANCEL => return s.input(InputEvent::Cancel { device, seat }).map(u32::from),
                _ => return Err(FRET_ERR_INVALID_ARGUMENT),
            };
            s.input(InputEvent::Navigate { direction, device, seat }).map(u32::from)
        })
    }
}

session_call! {
    /// Routes committed text through the focused retained editor.
    fn fret_session_text(text: FretBytes, consumed: *mut u32) |s, _generation| {
        if text.len > s.max_asset { return Err(FRET_ERR_CAPACITY); }
        write_out(consumed, || s.input(InputEvent::TextCommit(text.utf8()?.into())).map(u32::from))
    }
}

session_call! {
    /// Routes a keyboard KeyDown or KeyUp event with optional physical key and modifiers.
    fn fret_session_key(event: *const FretKeyEvent, consumed: *mut u32) |s, _generation| {
        checked_ptr(event)?;
        let decoded = decode_key_event(descriptor(event)?, s.max_asset)?;
        write_out(consumed, || s.input(decoded).map(u32::from))
    }
}

session_call! {
    /// Routes a touch contact event (`Start`, `Move`, `End`, or `Cancel`).
    fn fret_session_touch(event: *const FretTouchEvent, consumed: *mut u32) |s, _generation| {
        checked_ptr(event)?;
        let decoded = decode_touch_event(descriptor(event)?)?;
        write_out(consumed, || s.input_decoded(decoded).map(u32::from))
    }
}

session_call! {
    /// Routes a digital gamepad button press or release for the given seat.
    fn fret_session_gamepad_button(
        seat: u32,
        button: u32,
        pressed: u32,
        repeat: u32,
        consumed: *mut u32
    ) |s, _generation| {
        if pressed > 1 || repeat > 1 || (pressed == 0 && repeat != 0) {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let button = gamepad_button_from_abi(button)?;
        write_out(consumed, || {
            s.input(InputEvent::GamepadButton {
                seat: SeatId(seat),
                button,
                pressed: pressed != 0,
                repeat: repeat != 0,
            })
            .map(u32::from)
        })
    }
}

session_call! {
    /// Routes a normalized analog gamepad axis sample for the given seat.
    fn fret_session_gamepad_axis(
        seat: u32,
        axis: u32,
        value: f32,
        consumed: *mut u32
    ) |s, _generation| {
        if !value.is_finite() {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let axis = gamepad_axis_from_abi(axis)?;
        write_out(consumed, || {
            s.input(InputEvent::GamepadAxis {
                seat: SeatId(seat),
                axis,
                value,
            })
            .map(u32::from)
        })
    }
}

session_call! {
    /// Sets the gamepad button prompt glyph family for the given seat.
    fn fret_session_set_controller_glyph_family(seat: u32, family: u32) |s, _generation| {
        s.set_controller_glyph_family(seat, family)
    }
}

session_call! {
    /// Queries the resolved input prompt glyph family for the given seat.
    fn fret_session_controller_glyph_family(seat: u32, out_family: *mut u32) |s, _generation| {
        write_out(out_family, || Ok(s.controller_glyph_family(seat)))
    }
}

session_call! {
    /// Queries the most recently active input device modality for the given seat.
    fn fret_session_active_input_device(seat: u32, out_device: *mut u32) |s, _generation| {
        write_out(out_device, || Ok(s.active_input_device(seat)))
    }
}

session_call! {
    /// Routes IME composition preedit text and optional UTF-16 selection range.
    fn fret_session_ime_preedit(
        text: FretBytes,
        has_selection: u32,
        selection_start_utf16: u32,
        selection_end_utf16: u32,
        consumed: *mut u32
    ) |s, _generation| {
        if text.len > s.max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        let preedit = text.utf8()?;
        let selection_utf16 = validate_ime_preedit(
            preedit,
            has_selection,
            selection_start_utf16,
            selection_end_utf16,
        )?;
        write_out(consumed, || {
            s.input(InputEvent::ImePreedit {
                text: preedit.into(),
                selection_utf16,
            })
            .map(u32::from)
        })
    }
}

session_call! {
    /// Queries active IME ownership, purpose, marked range, and caret/candidate rect.
    fn fret_session_ime_query(out_query: *mut FretImeQuery) |s, generation| {
        write_out(out_query, || s.ime_query(|| Pool::issue(generation)))
    }
}

session_call! {
    /// Queries the resolved mouse cursor shape (`FRET_CURSOR_*`) for the presenting surface.
    fn fret_session_cursor_icon(out_cursor: *mut u32) |s, _generation| {
        write_out(out_cursor, || Ok(s.cursor_icon()))
    }
}

session_call! {
    /// Queries whether retained UI currently requests first refusal on keyboard input.
    fn fret_session_wants_keyboard(out_wants: *mut u32) |s, _generation| {
        write_out(out_wants, || Ok(u32::from(s.wants_keyboard())))
    }
}

session_call! {
    /// Queries whether retained UI wants pointer input and its current `FRET_POINTER_VERDICT_*`.
    ///
    /// Either `out_wants` or `out_verdict` may be null when that output is not needed.
    fn fret_session_wants_pointer(out_wants: *mut u32, out_verdict: *mut u32) |s, _generation| {
        if !out_wants.is_null() {
            checked_ptr(out_wants)?;
        }
        if !out_verdict.is_null() {
            checked_ptr(out_verdict)?;
        }
        let (wants, verdict) = s.wants_pointer();
        if !out_wants.is_null() {
            // SAFETY: Checked nonnull and aligned writable output slot.
            out_wants.write(u32::from(wants));
        }
        if !out_verdict.is_null() {
            // SAFETY: Checked nonnull and aligned writable output slot.
            out_verdict.write(verdict);
        }
        Ok(())
    }
}

session_call! {
    /// Updates safe-area insets, color scheme, accessibility preferences, and display metrics.
    fn fret_session_set_environment(env: *const FretSurfaceEnvironment) |s, _generation| {
        checked_ptr(env)?;
        let env = descriptor(env)?;
        if env.chain.s_type != 0 && env.chain.s_type != FRET_CHAIN_SURFACE_ENVIRONMENT {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        no_chain(env.chain.next_in_chain)?;
        s.set_environment(env)
    }
}

session_call! {
    /// Updates the presenting surface's layout direction (`FRET_DIRECTION_LTR` or `RTL`) at runtime.
    fn fret_session_set_direction(direction: u32) |s, _generation| {
        s.set_direction(direction)
    }
}

session_call! {
    /// Updates the presenting surface's BCP-47 locale tag (`$locale.tag`) at runtime.
    fn fret_session_set_locale(locale_tag: FretBytes) |s, _generation| {
        if locale_tag.len > s.max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        s.set_locale(locale_tag.utf8()?)
    }
}

session_call! {
    /// Queries the session's next scheduling demand (`Parked`, `Continuous`, or `OneShotDeadline`).
    ///
    /// Pass `0` for `monotonic_ns` to evaluate against the session's latest frame clock.
    fn fret_session_wake_demand(monotonic_ns: u64, out_demand: *mut FretWakeDemand) |s, _generation| {
        write_out(out_demand, || Ok(s.wake_demand(monotonic_ns)))
    }
}

session_call! {
    /// Queries the dirty damage region produced by the latest rendered frame.
    fn fret_session_damage_region(out_damage: *mut FretDamageRegion) |s, _generation| {
        write_out(out_damage, || Ok(s.damage_region()))
    }
}

session_call! {
    /// Configures the session for 3D world-space panel presentation or returns it to 2D overlay.
    fn fret_session_set_world_space(desc: *const FretWorldSpaceDesc) |s, _generation| {
        checked_ptr(desc)?;
        let desc = descriptor(desc)?;
        if desc.chain.s_type != 0 && desc.chain.s_type != FRET_CHAIN_WORLD_SPACE_3D {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        no_chain(desc.chain.next_in_chain)?;
        s.set_world_space(desc)
    }
}

session_call! {
    /// Computes the column-major 4x4 panel-logical to WebGPU clip-space projection matrix.
    fn fret_session_world_clip_matrix(
        view_projection: *const f32,
        out_clip_matrix: *mut f32
    ) |s, _generation| {
        checked_ptr(view_projection)?;
        checked_ptr(out_clip_matrix)?;
        let vp: [f32; 16] = read_slice(view_projection, 16)?
            .try_into()
            .expect("16-element matrix slice");
        let clip = s.world_clip_matrix(vp)?;
        // SAFETY: `out_clip_matrix` is checked aligned and nonnull; caller supplies 16 writable floats.
        ptr::copy_nonoverlapping(clip.as_ptr(), out_clip_matrix, 16);
        Ok(())
    }
}

session_call! {
    /// Intersects a 3D world-space ray against the panel and hit-tests retained UI geometry.
    fn fret_session_world_ray_hit_test(
        ray: *const FretRay3,
        out_hit: *mut FretWorldHit
    ) |s, generation| {
        checked_ptr(ray)?;
        write_out(out_hit, || {
            s.world_ray_hit_test(descriptor(ray)?, || Pool::issue(generation))
        })
    }
}

session_call! {
    /// Projects a 3D world-space ray pointer event onto the panel and dispatches it to retained UI.
    ///
    /// `out_hit` is optional (may be null when intersection details are not needed).
    fn fret_session_world_ray_pointer(
        event: *const FretWorldRayEvent,
        out_hit: *mut FretWorldHit,
        out_consumed: *mut u32
    ) |s, generation| {
        checked_ptr(event)?;
        checked_ptr(out_consumed)?;
        if !out_hit.is_null() {
            checked_ptr(out_hit)?;
        }
        let (hit, consumed) = s.world_ray_pointer(
            descriptor(event)?,
            !out_hit.is_null(),
            || Pool::issue(generation),
        )?;
        if !out_hit.is_null() {
            // SAFETY: Checked nonnull and aligned writable output slot.
            out_hit.write(hit);
        }
        // SAFETY: Checked nonnull and aligned writable output slot.
        out_consumed.write(u32::from(consumed));
        Ok(())
    }
}

session_call! {
    /// Atomically pre-validates and dispatches an ordered batch of host input events.
    ///
    /// On pre-validation failure (invalid arguments, malformed UTF-8 or tape ranges, capacity
    /// limits, unsupported chains, or `FRET_ERR_BUSY` while suspended), zero events are
    /// dispatched and neither `out_result` nor `out_consumed_flags` is modified.
    ///
    /// On dispatch-time publication failure (such as `FRET_ERR_REJECTED` or
    /// `FRET_ERR_OUT_OF_MEMORY`), `out_result` is still written with the exact prefix already
    /// dispatched (`processed`, `consumed`) and `out_consumed_flags[..processed]` is initialized
    /// when non-null so the host can recover and resume from `events[processed..]`.
    ///
    /// Pass null for `out_consumed_flags` when per-event consumption flags are not needed.
    /// Otherwise `out_consumed_flags` must provide at least `batch->count` writable bytes
    /// (which need not be pre-initialized).
    fn fret_session_dispatch_input_batch(
        batch: *const FretInputBatch,
        out_result: *mut FretInputBatchResult,
        out_consumed_flags: *mut u8
    ) |s, _generation| {
        checked_ptr(out_result)?;
        // SAFETY: The caller keeps the batch descriptor, event slice, and text tape readable
        // for the duration of this call, and `out_consumed_flags` writable when nonnull.
        let validated = ValidatedBatch::validate(batch, s.max_asset)?;
        if s.is_suspended() {
            return Err(FRET_ERR_BUSY);
        }
        let flags = if out_consumed_flags.is_null() || validated.events.is_empty() {
            None
        } else {
            checked_ptr(out_consumed_flags)?;
            // SAFETY: Casting to `MaybeUninit<u8>` allows callers to pass uninitialized writable
            // output storage of at least `validated.events.len()` bytes disjoint from inputs/pool.
            Some(slice::from_raw_parts_mut(
                out_consumed_flags.cast::<MaybeUninit<u8>>(),
                validated.events.len(),
            ))
        };
        match s.dispatch_input_batch(&validated, flags) {
            Ok(result) => {
                // SAFETY: `out_result` was checked aligned and nonnull.
                out_result.write(result);
                Ok(())
            }
            Err((status, partial)) => {
                // SAFETY: `out_result` was checked aligned and nonnull; report exact dispatched prefix.
                out_result.write(partial);
                Err(status)
            }
        }
    }
}

session_call! {
    /// Moves logical focus to the live occupant of a node handle.
    fn fret_session_focus(node: FretNodeHandle) |s, _generation| {
        s.focus(node)
    }
}

session_call! {
    /// Cancels active edit leases and suspends input until the host explicitly resumes.
    fn fret_session_cancel_all(reason: u32) |s, _generation| {
        s.cancel(reason)
    }
}

session_call! {
    /// Re-enables input after cancellation and platform preemption.
    fn fret_session_resume() |s, _generation| {
        s.resume()
    }
}

session_call! {
    /// Queues a public text announcement for console or offline TTS.
    fn fret_session_announce(text: FretBytes, priority: u32) |s, _generation| {
        if text.len > s.max_asset { return Err(FRET_ERR_CAPACITY); }
        s.announce(text.utf8()?, priority)
    }
}

session_call! {
    /// Drains public focus and announcement text in borrowed form.
    fn fret_session_pull_a11y(out: *mut FretA11yAlerts) |s, _generation| {
        write_out(out, || s.a11y())
    }
}

session_call! {
    /// Borrows the session's queue for its designated real-time producer.
    fn fret_session_telemetry(out: *mut *const FretTelemetryIngress) |s, _generation| {
        write_out(out, || Ok(s.ingress.as_ptr().cast_const()))
    }
}

session_call! {
    /// Gives a telemetry lane ownership of one retained node's logical translation.
    fn fret_session_bind_telemetry(lane: u32, node: FretNodeHandle) |s, _generation| {
        s.bind_telemetry(lane, node)
    }
}

session_call! {
    /// Consumes the latest telemetry sample without entering layout or painting.
    fn fret_session_tick_telemetry(changed_mask: *mut u32) |s, _generation| {
        write_out(changed_mask, || Ok(s.tick_telemetry()))
    }
}

session_call! {
    /// Configures or borrows the session's generalized real-time fast channel.
    fn fret_session_fast_channel(
        desc: *const FretFastChannelDesc,
        out: *mut *const FretFastChannelIngress
    ) |s, _generation| {
        write_out(out, || {
            // SAFETY: Null selects defaults; nonnull descriptors must be readable.
            let desc = descriptor(desc)?;
            s.open_fast_channel(desc)
        })
    }
}

session_call! {
    /// Binds a configured fast-channel lane to a zero-layout presentation target on a live node.
    fn fret_session_fast_channel_bind(desc: *const FretFastChannelBindDesc) |s, _generation| {
        checked_ptr(desc)?;
        // SAFETY: `desc` was checked nonnull and aligned.
        let desc = descriptor(desc)?;
        s.bind_fast_channel(desc)
    }
}

session_call! {
    /// Releases a fast-channel lane's binding without invalidating the ingress borrow.
    fn fret_session_fast_channel_unbind(lane: u32) |s, _generation| {
        s.unbind_fast_channel(lane)
    }
}

session_call! {
    /// Consumes dirty fast-channel lanes without entering layout or full-tree paint rebuilds.
    ///
    /// Either output pointer may be null when that value is not needed.
    fn fret_session_fast_channel_tick(
        out_changed_mask: *mut u64,
        out_changed_count: *mut u32
    ) |s, _generation| {
        if !out_changed_mask.is_null() {
            checked_ptr(out_changed_mask)?;
        }
        if !out_changed_count.is_null() {
            checked_ptr(out_changed_count)?;
        }
        let (mask, count) = s.tick_fast_channel();
        if !out_changed_mask.is_null() {
            // SAFETY: Checked nonnull and aligned writable output slot.
            out_changed_mask.write(mask);
        }
        if !out_changed_count.is_null() {
            // SAFETY: Checked nonnull and aligned writable output slot.
            out_changed_count.write(count);
        }
        Ok(())
    }
}

session_call! {
    /// Borrows a bounded window of virtual rows directly from the host provider.
    fn fret_session_pull_virtual_rows(first: u64, count: u32, out: *mut FretVirtualRows) |s, _generation| {
        write_out(out, || s.pull_rows(first, count))
    }
}

session_call! {
    /// Stages a bounded provider window for a retained virtual adapter.
    fn fret_session_set_virtual_window(desc: *const FretVirtualWindowDesc) |s, _generation| {
        s.set_virtual_window(descriptor(desc)?)
    }
}

session_call! {
    /// Interns a path or stable UTF-8 string for use in later patch tapes.
    fn fret_session_intern(text: FretBytes, out: *mut FretSymbolId) |s, _generation| {
        write_out(out, || {
            if text.len > s.max_asset { return Err(FRET_ERR_CAPACITY); }
            s.symbols.insert(text.utf8()?)
        })
    }
}

session_call! {
    /// Applies validated little-endian TLV host writes, with one result per record.
    fn fret_session_apply_patch(tape: FretBytes) |s, _generation| {
        if tape.len > s.max_asset { return Err(FRET_ERR_CAPACITY); }
        s.patch(tape.read()?)
    }
}

session_call! {
    /// Borrows newly delivered actions and drains their frame tape.
    fn fret_session_take_actions(out: *mut FretActionFrame) |s, _generation| {
        write_out(out, || Ok(s.actions.take()))
    }
}

session_call! {
    /// Acknowledges a controller commit using host readback or a public rejection message.
    fn fret_session_settle_edit(transaction: u64, accepted: u32, message: FretBytes) |s, _generation| {
        if accepted > 1 { return Err(FRET_ERR_INVALID_ARGUMENT); }
        if message.len > s.max_asset { return Err(FRET_ERR_CAPACITY); }
        s.settle(transaction, accepted != 0, message.utf8()?)
    }
}

session_call! {
    /// Acknowledges one opaque receipt using host readback or a public rejection message.
    fn fret_session_settle_receipt(receipt_id: u64, accepted: u32, message: FretBytes) |s, _generation| {
        if accepted > 1 { return Err(FRET_ERR_INVALID_ARGUMENT); }
        if message.len > s.max_asset { return Err(FRET_ERR_CAPACITY); }
        s.settle_receipt(receipt_id, accepted != 0, message.utf8()?)
    }
}

fn point(x: f32, y: f32) -> FretResult<()> {
    if x.is_finite() && y.is_finite() {
        Ok(())
    } else {
        Err(FRET_ERR_INVALID_ARGUMENT)
    }
}

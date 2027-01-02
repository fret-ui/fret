//! C99 data types. Values crossing the ABI are integers and C-layout structs.

use std::{ffi::c_void, mem, slice};

pub type FretStatus = u32;
pub type FretResult<T> = Result<T, FretStatus>;

pub const FRET_OK: FretStatus = 0;
pub const FRET_ERR_INVALID_ARGUMENT: FretStatus = 1;
pub const FRET_ERR_STALE_HANDLE: FretStatus = 2;
pub const FRET_ERR_CAPACITY: FretStatus = 3;
pub const FRET_ERR_OUT_OF_MEMORY: FretStatus = 4;
pub const FRET_ERR_ASSET: FretStatus = 5;
pub const FRET_ERR_UNSUPPORTED: FretStatus = 6;
pub const FRET_ERR_BUSY: FretStatus = 7;
pub const FRET_ERR_REJECTED: FretStatus = 8;
pub const FRET_ERR_PANIC: FretStatus = 9;
pub const FRET_ERR_NOT_FOUND: FretStatus = 10;

pub const FRET_ABI_VERSION: u32 = 1;
pub const FRET_CHAIN_SESSION_LIMITS: u32 = 1;
pub const FRET_CHAIN_ASSET_INPUT_ROLES: u32 = 2;
pub const FRET_CHAIN_SURFACE_ENVIRONMENT: u32 = 3;
pub const FRET_CHAIN_ASSET_RESOURCES: u32 = 4;
pub const FRET_CHAIN_WORLD_SPACE_3D: u32 = 5;
pub const FRET_DIRECTION_LTR: u32 = 0;
pub const FRET_DIRECTION_RTL: u32 = 1;
pub const FRET_CANCEL_CONTROLLER_DISCONNECTED: u32 = 1;
pub const FRET_CANCEL_OS_OVERLAY: u32 = 2;
pub const FRET_CANCEL_HOST: u32 = 3;
pub const FRET_POINTER_MOVE: u32 = 0;
pub const FRET_POINTER_DOWN: u32 = 1;
pub const FRET_POINTER_UP: u32 = 2;
pub const FRET_POINTER_CANCEL: u32 = 3;
pub const FRET_POINTER_LEAVE: u32 = 4;
pub const FRET_NAV_UP: u32 = 1;
pub const FRET_NAV_DOWN: u32 = 2;
pub const FRET_NAV_LEFT: u32 = 3;
pub const FRET_NAV_RIGHT: u32 = 4;
pub const FRET_NAV_CONFIRM: u32 = 5;
pub const FRET_NAV_CANCEL: u32 = 6;

pub const FRET_COLOR_SCHEME_UNSPECIFIED: u32 = 0;
pub const FRET_COLOR_SCHEME_LIGHT: u32 = 1;
pub const FRET_COLOR_SCHEME_DARK: u32 = 2;

pub const FRET_REDUCED_MOTION_UNSPECIFIED: u32 = 0;
pub const FRET_REDUCED_MOTION_NO_PREFERENCE: u32 = 1;
pub const FRET_REDUCED_MOTION_REDUCE: u32 = 2;

pub const FRET_UNIFORM_FLOAT: u32 = 0;
pub const FRET_UNIFORM_VEC2: u32 = 1;
pub const FRET_UNIFORM_VEC3: u32 = 2;
pub const FRET_UNIFORM_VEC4: u32 = 3;
pub const FRET_UNIFORM_U32: u32 = 4;

pub const FRET_UNIFORM_SEMANTIC_NONE: u32 = 0;
pub const FRET_UNIFORM_SEMANTIC_LINEAR_RGBA: u32 = 1;

pub const FRET_CURSOR_DEFAULT: u32 = 0;
pub const FRET_CURSOR_NONE: u32 = 1;
pub const FRET_CURSOR_POINTER: u32 = 2;
pub const FRET_CURSOR_TEXT: u32 = 3;
pub const FRET_CURSOR_CROSSHAIR: u32 = 4;
pub const FRET_CURSOR_GRAB: u32 = 5;
pub const FRET_CURSOR_GRABBING: u32 = 6;
pub const FRET_CURSOR_EW_RESIZE: u32 = 7;
pub const FRET_CURSOR_NS_RESIZE: u32 = 8;
pub const FRET_CURSOR_NESW_RESIZE: u32 = 9;
pub const FRET_CURSOR_NWSE_RESIZE: u32 = 10;
pub const FRET_CURSOR_COL_RESIZE: u32 = 11;
pub const FRET_CURSOR_ROW_RESIZE: u32 = 12;
pub const FRET_CURSOR_MOVE: u32 = 13;
pub const FRET_CURSOR_NW_RESIZE: u32 = 14;
pub const FRET_CURSOR_NE_RESIZE: u32 = 15;
pub const FRET_CURSOR_SW_RESIZE: u32 = 16;
pub const FRET_CURSOR_SE_RESIZE: u32 = 17;
pub const FRET_CURSOR_N_RESIZE: u32 = 18;
pub const FRET_CURSOR_S_RESIZE: u32 = 19;
pub const FRET_CURSOR_E_RESIZE: u32 = 20;
pub const FRET_CURSOR_W_RESIZE: u32 = 21;
pub const FRET_CURSOR_NOT_ALLOWED: u32 = 22;
pub const FRET_CURSOR_WAIT: u32 = 23;
pub const FRET_CURSOR_PROGRESS: u32 = 24;
pub const FRET_CURSOR_HELP: u32 = 25;
pub const FRET_CURSOR_CELL: u32 = 26;
pub const FRET_CURSOR_ALIAS: u32 = 27;
pub const FRET_CURSOR_COPY: u32 = 28;
pub const FRET_CURSOR_NO_DROP: u32 = 29;
pub const FRET_CURSOR_CONTEXT_MENU: u32 = 30;
pub const FRET_CURSOR_ALL_SCROLL: u32 = 31;
pub const FRET_CURSOR_ZOOM_IN: u32 = 32;
pub const FRET_CURSOR_ZOOM_OUT: u32 = 33;

pub const FRET_POINTER_VERDICT_PASS_THROUGH: u32 = 0;
pub const FRET_POINTER_VERDICT_HOVER_PASSIVE: u32 = 1;
pub const FRET_POINTER_VERDICT_CAPTURED_INTERACTIVE: u32 = 2;

pub const FRET_IME_PURPOSE_NORMAL: u32 = 0;
pub const FRET_IME_PURPOSE_PASSWORD: u32 = 1;
pub const FRET_IME_PURPOSE_NUMBER: u32 = 2;
pub const FRET_IME_PURPOSE_DECIMAL: u32 = 3;
pub const FRET_IME_PURPOSE_EMAIL: u32 = 4;
pub const FRET_IME_PURPOSE_URL: u32 = 5;
pub const FRET_IME_PURPOSE_PHONE: u32 = 6;
pub const FRET_IME_PURPOSE_SEARCH: u32 = 7;

pub const FRET_WAKE_PARKED: u32 = 0;
pub const FRET_WAKE_CONTINUOUS: u32 = 1;
pub const FRET_WAKE_ONE_SHOT_DEADLINE: u32 = 2;

pub const FRET_DAMAGE_MAX_RECTS: usize = 3;

pub const FRET_WORLD_CULL_NONE: u32 = 0;
pub const FRET_WORLD_CULL_FRONT: u32 = 1;
pub const FRET_WORLD_CULL_BACK: u32 = 2;

pub const FRET_GLYPH_FAMILY_KBM: u32 = 0;
pub const FRET_GLYPH_FAMILY_XBOX: u32 = 1;
pub const FRET_GLYPH_FAMILY_PLAYSTATION: u32 = 2;
pub const FRET_GLYPH_FAMILY_NINTENDO: u32 = 3;
pub const FRET_GLYPH_FAMILY_STEAM_DECK: u32 = 4;
pub const FRET_GLYPH_FAMILY_TOUCH: u32 = 5;

macro_rules! handle {
    ($name:ident, $storage:ty) => {
        #[repr(C)]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct $name {
            pub id: $storage,
        }
    };
}

handle!(FretContextHandle, u64);
handle!(FretSessionHandle, u64);
handle!(FretNodeHandle, u64);
handle!(FretSymbolId, u32);

/// Host-owned zeroed storage. It must remain at a stable address once first used.
#[repr(C)]
#[derive(Default)]
pub struct FretContextPool {
    storage: [usize; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretBytes {
    pub data: *const u8,
    pub len: usize,
}

impl FretBytes {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            data: if bytes.is_empty() {
                std::ptr::null()
            } else {
                bytes.as_ptr()
            },
            len: bytes.len(),
        }
    }

    /// # Safety
    /// Any nonempty range must be readable throughout the returned borrow.
    pub unsafe fn read<'a>(self) -> FretResult<&'a [u8]> {
        // SAFETY: The caller provides the lifetime and readable allocation.
        unsafe { read_slice(self.data, self.len) }
    }

    pub(crate) unsafe fn utf8<'a>(self) -> FretResult<&'a str> {
        // SAFETY: The enclosing ABI call owns the borrow duration.
        std::str::from_utf8(unsafe { self.read()? }).map_err(|_| FRET_ERR_INVALID_ARGUMENT)
    }
}

pub(crate) fn checked_ptr<T>(ptr: *const T) -> FretResult<()> {
    if ptr.is_null() || !ptr.is_aligned() {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    Ok(())
}

pub(crate) unsafe fn read_slice<'a, T>(ptr: *const T, count: usize) -> FretResult<&'a [T]> {
    if count == 0 {
        return Ok(&[]);
    }
    checked_ptr(ptr)?;
    count
        .checked_mul(mem::size_of::<T>())
        .filter(|&size| size <= isize::MAX as usize)
        .ok_or(FRET_ERR_INVALID_ARGUMENT)?;
    // SAFETY: The caller guarantees initialization, lifetime and a single readable allocation.
    Ok(unsafe { slice::from_raw_parts(ptr, count) })
}

pub(crate) unsafe fn descriptor<T: Copy + Default>(ptr: *const T) -> FretResult<T> {
    if ptr.is_null() {
        return Ok(T::default());
    }
    checked_ptr(ptr)?;
    // SAFETY: The caller guarantees a readable descriptor of the advertised type.
    Ok(unsafe { ptr.read() })
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretChainedStruct {
    pub s_type: u32,
    pub next_in_chain: *const FretChainedStruct,
}

pub type FretAllocFn = unsafe extern "C" fn(*mut c_void, usize, usize) -> *mut c_void;
pub type FretReallocFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, usize, usize, usize) -> *mut c_void;
pub type FretFreeFn = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, usize);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretAllocator {
    pub alloc_fn: Option<FretAllocFn>,
    pub realloc_fn: Option<FretReallocFn>,
    pub free_fn: Option<FretFreeFn>,
    pub user_data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretContextDesc {
    pub next_in_chain: *const FretChainedStruct,
    pub allocator: FretAllocator,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretSessionDesc {
    pub next_in_chain: *const FretChainedStruct,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub action_capacity: u32,
    pub action_str_capacity: u32,
    pub direction: u32,
    pub rows: FretVirtualSource,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretSessionLimits {
    pub chain: FretChainedStruct,
    pub max_asset_bytes: u32,
    pub max_virtual_rows: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretFrameDesc {
    pub next_in_chain: *const FretChainedStruct,
    pub monotonic_ns: u64,
    pub delta_seconds: f32,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
}

/// Borrowed array of UTF-8 host binding names.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretNameList {
    pub names: *const FretBytes,
    pub count: usize,
}

impl FretNameList {
    pub(crate) unsafe fn read<'a>(self, budget: &mut usize) -> FretResult<Vec<&'a str>> {
        let descriptors = self
            .count
            .checked_mul(mem::size_of::<FretBytes>())
            .ok_or(FRET_ERR_CAPACITY)?;
        *budget = budget.checked_sub(descriptors).ok_or(FRET_ERR_CAPACITY)?;
        // SAFETY: The caller provides the descriptor array and borrows its names for the load.
        unsafe { read_slice(self.names, self.count)? }
            .iter()
            .map(|name| {
                *budget = budget.checked_sub(name.len).ok_or(FRET_ERR_CAPACITY)?;
                // SAFETY: The name span stays readable for the load call.
                let name = unsafe { name.utf8()? };
                if name.is_empty() {
                    return Err(FRET_ERR_INVALID_ARGUMENT);
                }
                Ok(name)
            })
            .collect()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretAssetDesc {
    pub next_in_chain: *const FretChainedStruct,
    pub bytes: FretBytes,
    pub entry_name: FretBytes,
    pub host_schema_hash: [u8; 16],
    pub externs: FretNameList,
    pub actions: FretNameList,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretVirtualRow {
    pub key: u64,
    pub label: FretBytes,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretVirtualRows {
    pub rows: *const FretVirtualRow,
    pub count: u32,
    pub reserved: u32,
}

pub type FretPullRowsFn =
    unsafe extern "C" fn(*mut c_void, u64, u32, *mut FretVirtualRows) -> FretStatus;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretVirtualSource {
    pub pull_fn: Option<FretPullRowsFn>,
    pub user_data: *mut c_void,
    pub count: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretA11yAlert {
    pub kind: u32,
    pub reserved: u32,
    pub text: FretBytes,
}

pub const FRET_A11Y_FOCUS: u32 = 1;
pub const FRET_A11Y_POLITE: u32 = 2;
pub const FRET_A11Y_ASSERTIVE: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretA11yAlerts {
    pub alerts: *const FretA11yAlert,
    pub count: usize,
}

/// A named input role bound to a host-assigned seat.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretInputRole {
    pub name: FretBytes,
    pub seat: u32,
}

/// Optional `FretAssetDesc` extension for named input roles.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretAssetInputRoles {
    pub chain: FretChainedStruct,
    pub roles: *const FretInputRole,
    pub count: usize,
}

/// Safe-area insets in logical pixels (`left`, `right`, `top`, `bottom`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretSafeArea {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

/// Surface environment preferences and display metrics.
///
/// May be passed directly to `fret_session_set_environment` or chained onto
/// `FretSessionDesc.next_in_chain` with `chain.s_type = FRET_CHAIN_SURFACE_ENVIRONMENT`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretSurfaceEnvironment {
    pub chain: FretChainedStruct,
    pub safe_area: FretSafeArea,
    pub dpi: f32,
    pub font_scale: f32,
    pub hud_scale: f32,
    pub keyboard_inset_bottom: f32,
    pub hdr_headroom: f32,
    pub sdr_white_scale: f32,
    pub color_scheme: u32,
    pub reduced_motion: u32,
    pub high_contrast: u32,
    pub reduced_transparency: u32,
    pub pointer_coarse: u32,
    pub reserved: u32,
}

/// Host texture binding keyed by 16-byte asset digest.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FretTextureBinding {
    pub digest: [u8; 16],
    pub texture_id: u32,
    pub reserved: u32,
}

/// Host vector icon binding keyed by 16-byte asset digest.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretIconBinding {
    pub digest: [u8; 16],
    pub svg_bytes: FretBytes,
}

/// Host named vector icon fallback for `icon://name` paths.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretNamedIconBinding {
    pub name: FretBytes,
    pub svg_bytes: FretBytes,
}

/// One reflected uniform field inside a custom material layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretMaterialUniform {
    pub name: FretBytes,
    pub kind: u32,
    pub offset: u32,
    pub semantic: u32,
    pub required: u32,
}

/// Host custom material binding for mount-time `@material` resolution.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretMaterialBinding {
    pub name: FretBytes,
    pub host_path: FretBytes,
    pub material_id: u32,
    pub reserved: u32,
    pub uniforms: *const FretMaterialUniform,
    pub uniform_count: usize,
}

/// Optional `FretAssetDesc` extension binding textures, icons, and custom materials at mount time.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretAssetResources {
    pub chain: FretChainedStruct,
    pub textures: *const FretTextureBinding,
    pub texture_count: usize,
    pub icons: *const FretIconBinding,
    pub icon_count: usize,
    pub named_icons: *const FretNamedIconBinding,
    pub named_icon_count: usize,
    pub materials: *const FretMaterialBinding,
    pub material_count: usize,
}

/// Active IME state and caret/candidate area in surface-local logical pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretImeQuery {
    pub active: u32,
    pub purpose: u32,
    pub clipped: u32,
    pub has_marked_range: u32,
    pub marked_start_utf16: u32,
    pub marked_end_utf16: u32,
    pub cursor_rect: [f32; 4],
    pub node: FretNodeHandle,
}

/// Scheduling demand returned by `fret_session_wake_demand`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FretWakeDemand {
    pub kind: u32,
    pub reserved: u32,
    pub deadline_ns: u64,
}

/// Logical-pixel rectangle used for damage reporting.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Bounded union of disjoint dirty rectangles from the latest rendered frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretDamageRegion {
    pub is_full: u32,
    pub rect_count: u32,
    pub rects: [FretRect; FRET_DAMAGE_MAX_RECTS],
}

/// Configures a session as a 3D world-space panel (`enabled == 1`) or screen overlay (`0`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretWorldSpaceDesc {
    pub chain: FretChainedStruct,
    pub enabled: u32,
    pub cull_face: u32,
    pub pixels_per_unit: f32,
    pub raster_scale: f32,
    pub model_matrix: [f32; 16],
}

/// World-space 3D ray for diegetic panel hit testing and pointer routing.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretRay3 {
    pub origin: [f32; 3],
    pub dir: [f32; 3],
}

/// Result of intersecting a 3D ray with a world-space panel.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretWorldHit {
    pub hit: u32,
    pub front_facing: u32,
    pub x: f32,
    pub y: f32,
    pub distance: f32,
    pub reserved: u32,
    pub node: FretNodeHandle,
}

/// 3D ray pointer event routed onto a world-space UI surface.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretWorldRayEvent {
    pub ray: FretRay3,
    pub ray_id: u32,
    pub phase: u32,
    pub button: u32,
    pub modifiers: u32,
    pub dx: f32,
    pub dy: f32,
    pub max_distance: f32,
    pub reserved: u32,
}

/// Walks a C extension chain safely, rejecting cycles and excessive lengths.
///
/// # Safety
/// Every non-null `FretChainedStruct` reachable from `chain` must be aligned and readable.
pub(crate) unsafe fn walk_chain(
    mut chain: *const FretChainedStruct,
    mut visit: impl FnMut(*const FretChainedStruct, u32) -> FretResult<()>,
) -> FretResult<()> {
    const MAX_CHAIN_LENGTH: usize = 32;
    let mut visited = [0usize; MAX_CHAIN_LENGTH];
    let mut len = 0usize;
    while !chain.is_null() {
        if len >= MAX_CHAIN_LENGTH {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        let addr = chain.addr();
        if visited[..len].contains(&addr) {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        visited[len] = addr;
        len += 1;
        // SAFETY: Caller guarantees every reachable node in the chain is aligned and readable.
        let header = unsafe { descriptor(chain)? };
        visit(chain, header.s_type)?;
        chain = header.next_in_chain;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_binding_name_lists_share_a_byte_limit() {
        let names = [FretBytes::of(b"host.name")];
        let list = FretNameList {
            names: names.as_ptr(),
            count: names.len(),
        };
        let charge = mem::size_of::<FretBytes>() + names[0].len;
        for (limit, expected) in [
            (2 * charge - 1, Err(FRET_ERR_CAPACITY)),
            (2 * charge, Ok(vec!["host.name"])),
        ] {
            let mut budget = limit;
            // SAFETY: The test keeps the list and its static name live for both reads.
            unsafe {
                assert_eq!(list.read(&mut budget), Ok(vec!["host.name"]));
                assert_eq!(list.read(&mut budget), expected);
            }
        }
    }
}
